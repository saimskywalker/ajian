//! Windows.
//!
//! Files and folders are opened as themselves, never through a link in the
//! last part of the path, and renamed and deleted by handle.
//!
//! An open folder does not share the right to delete, so it cannot be moved
//! away. That is not enough: an empty folder can be turned into a junction
//! where it is, and a path through it then leads elsewhere. So everything
//! that is opened by path is asked for the path it really has
//! (`GetFinalPathNameByHandleW`), and refused when that is not the open
//! folder's path plus the name. Once something in a folder is open, the
//! folder is not empty and stays what it is.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::ops::Range;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};

use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_COMPRESSED, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_OFFLINE,
    FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SYSTEM, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE,
};
use windows_sys::Win32::System::SystemServices::{
    IO_REPARSE_TAG_CLOUD, IO_REPARSE_TAG_CLOUD_MASK, IO_REPARSE_TAG_MOUNT_POINT,
    IO_REPARSE_TAG_SYMLINK,
};

use super::{Id, Kind, NotDiscarded, Stat};
use crate::guard::Reach;
use crate::report::{Obstacle, Remains};

mod ffi;

const AS_ITSELF: u32 = FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS;

/// An open folder and the path it really has. See the module's note.
#[derive(Debug)]
pub(crate) struct Dir {
    path: PathBuf,
    handle: File,
}

impl Dir {
    /// Opens a folder by its full path, refusing a link in any part. Also
    /// returns what is really on the way: this folder first, the root last.
    pub(crate) fn open(path: &Path) -> Result<(Self, Vec<Id>), Obstacle> {
        let dir = Self::open_exact(path.to_path_buf())?;
        // While this folder is held open, none above it can be renamed,
        // deleted or turned into a junction.
        let mut chain = vec![dir.stat()?.id];
        for above in path.ancestors().skip(1) {
            let handle = as_itself(FILE_READ_ATTRIBUTES).open(above)?;
            check_path(&handle, above)?;
            chain.push(describe(&handle, above)?.id);
        }
        check_path(&dir.handle, path)?;
        Ok((dir, chain))
    }

    pub(crate) fn open_dir(&self, name: &OsStr) -> Result<Self, Obstacle> {
        Self::open_exact(self.path.join(name))
    }

    fn open_exact(path: PathBuf) -> Result<Self, Obstacle> {
        let handle = as_itself(GENERIC_READ)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(&path)?;
        check_path(&handle, &path)?;
        if describe(&handle, &path)?.kind != Kind::Folder {
            return Err(Obstacle::Changed);
        }
        Ok(Self { path, handle })
    }

    pub(crate) fn stat(&self) -> io::Result<Stat> {
        describe(&self.handle, &self.path)
    }

    /// Describes `name` itself, also when it is a link.
    pub(crate) fn look(&self, name: &OsStr) -> Result<Stat, Obstacle> {
        let path = self.path.join(name);
        let handle = as_itself(FILE_READ_ATTRIBUTES).open(&path)?;
        check_path(&handle, &path)?;
        Ok(describe(&handle, &path)?)
    }

    /// The names in the folder, in a fixed order; [`Obstacle::TooMany`] when
    /// there are more than `limit`.
    ///
    /// Windows lists by path. Should the folder be a junction for just that
    /// moment, the names are wrong, but only names: each is then looked up
    /// and opened with its real path checked.
    pub(crate) fn names(&self, limit: usize) -> Result<Vec<OsString>, Obstacle> {
        let mut names = Vec::new();
        for entry in fs::read_dir(&self.path)? {
            if names.len() >= limit {
                return Err(Obstacle::TooMany);
            }
            names.push(entry?.file_name());
        }
        if self.stat()?.kind != Kind::Folder {
            return Err(Obstacle::Changed);
        }
        names.sort();
        Ok(names)
    }

    /// Windows has no cheap way to ask; a refusal shows up in the result.
    pub(crate) fn may_change(&self) -> bool {
        true
    }

    /// The read-only attribute is seen by [`Dir::look`] already.
    pub(crate) fn may_write(&self, _name: &OsStr) -> bool {
        true
    }

    /// Opens a file for deleting, and for writing when asked, for this program
    /// alone. Fails when another program has it open.
    pub(crate) fn open_file(&self, name: &OsStr, write: bool) -> Result<File, Obstacle> {
        let path = self.path.join(name);
        let access = GENERIC_READ | DELETE | if write { GENERIC_WRITE } else { 0 };
        let file = as_itself(access).share_mode(0).open(&path)?;
        check_path(&file, &path)?;
        Ok(file)
    }

    /// Renames `name` to `new_name` and deletes it, both by handle: `held`
    /// when the caller has it open, else one opened and checked here. The
    /// open handle keeps this folder what it is, so the new path is in it.
    pub(crate) fn discard(
        &self,
        name: &OsStr,
        held: Option<File>,
        expected: &Stat,
        new_name: &str,
    ) -> Result<(), NotDiscarded> {
        let path = self.path.join(name);
        let handle = match held {
            Some(file) => file,
            None => as_itself(DELETE | FILE_READ_ATTRIBUTES)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .open(&path)?,
        };
        check_path(&handle, &path)?;
        if describe(&handle, &path)?.id != expected.id {
            return Err(Obstacle::Changed.into());
        }
        ffi::rename(&handle, &self.path.join(new_name))?;
        ffi::delete(&handle, expected.kind == Kind::Folder).map_err(|error| NotDiscarded {
            why: error.into(),
            // This rename never replaces anything.
            left_as: ffi::rename(&handle, &path)
                .is_err()
                .then(|| new_name.to_owned()),
        })
    }

    /// Windows does not flush a folder for a program without administrator
    /// rights.
    pub(crate) fn sync(&self) -> io::Result<bool> {
        Ok(false)
    }

    /// What the filesystem and the drive under this folder may keep.
    pub(crate) fn volume_doubts(&self) -> BTreeSet<Remains> {
        // Whether the drive is a hard disk is not asked yet, so no claim.
        let mut doubts = BTreeSet::from([Remains::DriveMayKeepOldBlocks]);
        match ffi::filesystem(&self.handle).as_deref() {
            Ok("FAT" | "FAT32" | "exFAT") => {}
            // Shadow copies can only be listed by an administrator.
            Ok("NTFS") => {
                doubts.insert(Remains::Snapshots);
            }
            Ok("ReFS") => {
                doubts.extend([Remains::CopyOnWrite, Remains::Snapshots]);
            }
            _ => {
                doubts.insert(Remains::UnknownFilesystem);
            }
        }
        if self.path.to_string_lossy().starts_with(r"\\?\UNC\") {
            doubts.insert(Remains::NetworkDrive);
        }
        doubts
    }
}

/// Options that open a file or folder and never what a link points to.
fn as_itself(access: u32) -> OpenOptions {
    let mut options = OpenOptions::new();
    options
        .access_mode(access)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(AS_ITSELF);
    options
}

/// Whether the open file or folder really is at `path`, and not somewhere
/// that a junction on the way led to.
fn check_path(handle: &File, path: &Path) -> Result<(), Obstacle> {
    if same_path(&ffi::final_path(handle)?, path) {
        Ok(())
    } else {
        Err(Obstacle::Changed)
    }
}

/// Windows writes the top of a network share with or without a `\` at the
/// end. No other path has one.
fn same_path(one: &Path, other: &Path) -> bool {
    let plain = |path: &Path| {
        let path = path.as_os_str().as_encoded_bytes();
        path.strip_suffix(br"\").unwrap_or(path).to_vec()
    };
    plain(one) == plain(other)
}

/// Splits a chosen path into its real folder and its real name, so that short
/// names and other spellings come out the same. If the path ends in a link,
/// it is the link's own name; the plan must see that.
pub(crate) fn resolve(path: &Path) -> Result<(PathBuf, OsString), Obstacle> {
    let path = std::path::absolute(path)?;
    // `file.txt:name` is a stream inside a file.
    let names_stream = path.components().any(|part| match part {
        Component::Normal(name) => name.to_string_lossy().contains(':'),
        _ => false,
    });
    if names_stream {
        return Err(Obstacle::NotAFile);
    }
    let handle = as_itself(FILE_READ_ATTRIBUTES).open(path)?;
    let real = ffi::final_path(&handle)?;
    match (real.parent(), real.file_name()) {
        (Some(parent), Some(name)) => Ok((parent.to_owned(), name.to_owned())),
        _ => Err(Obstacle::FilesystemRoot),
    }
}

/// Describes `path` itself, without following a link in its last part.
pub(crate) fn look(path: &Path) -> io::Result<Stat> {
    describe(&as_itself(FILE_READ_ATTRIBUTES).open(path)?, path)
}

/// Describes an open file. If it is a link after all, that is no longer the
/// file from the plan, and which kind of link does not matter.
pub(crate) fn stat_of(file: &File) -> io::Result<Stat> {
    describe(file, Path::new(""))
}

fn describe(handle: &File, path: &Path) -> io::Result<Stat> {
    let info = ffi::info(handle)?;
    // Without a number there is nothing to recognise a file by. Only the root
    // of a FAT volume has none, and that is never erased.
    let is_root = path.has_root() && path.parent().is_none();
    if info.id.file == 0 && !is_root {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let has = |attributes: u32| info.attributes & attributes != 0;
    let ordinary = if has(FILE_ATTRIBUTE_DIRECTORY) {
        Kind::Folder
    } else {
        Kind::File
    };
    let tag = has(FILE_ATTRIBUTE_REPARSE_POINT).then_some(info.reparse_tag);
    let synced = tag.is_some_and(is_cloud_tag);
    let kind = match tag {
        None => ordinary,
        Some(IO_REPARSE_TAG_SYMLINK | IO_REPARSE_TAG_MOUNT_POINT) => {
            // A junction and a mounted volume differ only in the target.
            match fs::read_link(path) {
                Ok(target) if target.to_string_lossy().contains("Volume{") => Kind::Mount,
                Ok(_) => Kind::Link,
                Err(_) => Kind::Special,
            }
        }
        Some(_) if synced => ordinary,
        // Deduplicated, archived, or something unknown.
        Some(_) => Kind::Special,
    };
    let cloud_only = has(FILE_ATTRIBUTE_OFFLINE
        | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
        | FILE_ATTRIBUTE_RECALL_ON_OPEN);
    let blocked = if cloud_only {
        Some(Obstacle::CloudOnly)
    } else if kind == Kind::File && has(FILE_ATTRIBUTE_READONLY) {
        // On folders the attribute only marks a special look.
        Some(Obstacle::ReadOnly)
    } else {
        None
    };
    Ok(Stat {
        id: info.id,
        // Other volumes are links here, so one volume is one mount.
        mount: Some(0),
        kind,
        size: info.size,
        modified: (info.modified, 0),
        changed: (info.changed, 0),
        links: info.links,
        allocated: info.allocated,
        compressed: has(FILE_ATTRIBUTE_COMPRESSED),
        synced,
        blocked,
        system: has(FILE_ATTRIBUTE_SYSTEM),
    })
}

/// OneDrive and services like it mark every file and folder they look after,
/// also those that are stored here in full; the attributes for "not here" tell
/// the others apart. The tags differ only in the bits of the mask.
fn is_cloud_tag(tag: u32) -> bool {
    tag & !IO_REPARSE_TAG_CLOUD_MASK == IO_REPARSE_TAG_CLOUD
}

/// Flushes a file to the drive.
pub(crate) fn sync(file: &File) -> io::Result<bool> {
    file.sync_all().map(|()| true)
}

/// Not asked on Windows: on NTFS, zeros in a sparse file free its blocks
/// rather than overwrite them.
pub(crate) fn data_ranges(_file: &File, _size: u64) -> Option<Vec<Range<u64>>> {
    None
}

pub(crate) fn file_doubts(file: &File) -> BTreeSet<Remains> {
    let extra = ffi::has_named_streams(file).unwrap_or(true);
    extra.then_some(Remains::ExtraData).into_iter().collect()
}

/// The folders that may not be erased on this system.
pub(crate) fn protected(home: &Path) -> Vec<(PathBuf, Reach)> {
    let mut rules = Vec::new();
    let trees = [
        ("SystemRoot", r"C:\Windows"),
        ("ProgramFiles", r"C:\Program Files"),
        ("ProgramFiles(x86)", r"C:\Program Files (x86)"),
        ("ProgramW6432", r"C:\Program Files"),
        ("ProgramData", r"C:\ProgramData"),
    ];
    for (variable, usual) in trees {
        let path = std::env::var_os(variable).map_or_else(|| PathBuf::from(usual), PathBuf::from);
        rules.push((path, Reach::Tree(Obstacle::SystemFolder)));
    }
    for name in [
        "AppData",
        r"AppData\Local",
        r"AppData\LocalLow",
        r"AppData\Roaming",
    ] {
        rules.push((home.join(name), Reach::Itself(Obstacle::SystemFolder)));
    }
    let mut users = std::env::var_os("SystemDrive").unwrap_or_else(|| "C:".into());
    users.push(r"\Users");
    rules.push((PathBuf::from(users), Reach::Homes));
    rules
}

/// The page file, the boot files, `System Volume Information` and the
/// Recycle Bin sit at the top of a volume and carry the system attribute.
pub(crate) fn is_system_entry(parent: &Path, seen: &Stat) -> bool {
    parent.parent().is_none() && seen.system
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::TempDir;

    /// The state after an open folder was turned into a junction where it is:
    /// the handle is the junction itself, and paths through it lead away.
    #[test]
    fn an_open_folder_that_became_a_junction_leads_nowhere() {
        let dir = TempDir::empty();
        fs::create_dir_all(dir.at("victim/sub")).unwrap();
        fs::write(dir.at("victim/a.txt"), b"keep").unwrap();
        let plain = |path: PathBuf| {
            path.to_string_lossy()
                .trim_start_matches(r"\\?\")
                .to_owned()
        };
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(plain(dir.at("d")))
            .arg(plain(dir.at("victim")))
            .status();
        assert!(made.unwrap().success());

        // Opening a path that ends in a junction or runs through one.
        for path in ["d", r"d\sub"] {
            assert_eq!(Dir::open(&dir.at(path)).unwrap_err(), Obstacle::Changed);
        }

        let path = dir.at("d");
        let handle = as_itself(GENERIC_READ).open(&path).unwrap();
        let open = Dir { path, handle };
        // The path does work, so this is what the checks are up against.
        assert_eq!(fs::read(dir.at(r"d\a.txt")).unwrap(), b"keep");
        let file = OsStr::new("a.txt");
        let changed = Some(Obstacle::Changed);
        assert_eq!(open.look(file).err(), changed);
        assert_eq!(open.open_file(file, true).err(), changed);
        assert_eq!(open.open_dir(OsStr::new("sub")).err(), changed);
        assert_eq!(open.names(10).err(), changed);
        let seen = look(&dir.at(r"victim\a.txt")).unwrap();
        let failure = open.discard(file, None, &seen, "new").unwrap_err();
        assert_eq!((Some(failure.why), failure.left_as), (changed, None));
        assert_eq!(fs::read(dir.at(r"victim\a.txt")).unwrap(), b"keep");
        fs::remove_dir(dir.at("d")).unwrap();
    }

    #[test]
    fn only_cloud_tags_count_as_ordinary() {
        for tag in [0x9000_001A, 0x9000_101A, 0x9000_601A, 0x9000_F01A] {
            assert!(is_cloud_tag(tag), "{tag:#x}");
        }
        // Junction, link, deduplicated, WSL link, unknown.
        for tag in [
            IO_REPARSE_TAG_MOUNT_POINT,
            IO_REPARSE_TAG_SYMLINK,
            0x8000_0013,
            0xA000_001D,
            0x9000_001B,
            0,
        ] {
            assert!(!is_cloud_tag(tag), "{tag:#x}");
        }
    }

    #[test]
    fn a_separator_at_the_end_makes_no_other_path() {
        let same = |one: &str, other: &str| same_path(Path::new(one), Path::new(other));
        assert!(same(r"\\?\UNC\host\C$", r"\\?\UNC\host\C$\"));
        assert!(same(r"\\?\C:\", r"\\?\C:\"));
        assert!(!same(r"\\?\C:\a", r"\\?\C:\b"));
        assert!(!same(r"\\?\C:\a", r"\\?\C:\a\b"));
    }

    #[test]
    fn a_name_that_is_taken_is_not_given_back() {
        let dir = TempDir::empty();
        fs::write(dir.at("renamed"), b"old").unwrap();
        fs::write(dir.at("name"), b"new").unwrap();
        let handle = as_itself(DELETE).open(dir.at("renamed")).unwrap();
        assert!(ffi::rename(&handle, &dir.at("name")).is_err());
        drop(handle);
        assert_eq!(fs::read(dir.at("name")).unwrap(), b"new");
        assert_eq!(fs::read(dir.at("renamed")).unwrap(), b"old");
    }
}
