//! Windows.
//!
//! Files and folders are opened as themselves, never through a link, and
//! renamed and deleted by handle. An open [`Dir`] does not share the right to
//! delete, so nobody can rename or replace a folder while it is worked in,
//! and the paths below it stay true.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::ops::Range;
use std::os::windows::fs::{FileTypeExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_COMPRESSED, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_OFFLINE,
    FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SYSTEM, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE,
};

use super::{Id, Kind, Stat};
use crate::guard::Reach;
use crate::report::{Obstacle, Remains};

mod ffi;

const AS_ITSELF: u32 = FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS;

/// An open folder. The handle keeps it in place; see the module's note.
#[derive(Debug)]
pub(crate) struct Dir {
    path: PathBuf,
    handle: File,
}

impl Dir {
    /// Opens a folder; fails when the last part of `path` is a link.
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        let handle = OpenOptions::new()
            .access_mode(GENERIC_READ)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(AS_ITSELF)
            .open(path)?;
        if describe(&handle, path)?.kind != Kind::Folder {
            return Err(io::Error::from(io::ErrorKind::NotADirectory));
        }
        Ok(Self {
            path: path.to_path_buf(),
            handle,
        })
    }

    pub(crate) fn open_dir(&self, name: &OsStr) -> io::Result<Self> {
        Self::open(&self.path.join(name))
    }

    pub(crate) fn stat(&self) -> io::Result<Stat> {
        describe(&self.handle, &self.path)
    }

    /// Describes `name` itself, also when it is a link.
    pub(crate) fn look(&self, name: &OsStr) -> io::Result<Stat> {
        look(&self.path.join(name))
    }

    /// The names in the folder, in a fixed order.
    pub(crate) fn names(&self) -> io::Result<Vec<OsString>> {
        let mut names = fs::read_dir(&self.path)?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<io::Result<Vec<_>>>()?;
        names.sort();
        Ok(names)
    }

    /// Windows has no cheap way to ask; a refusal shows up in the result.
    pub(crate) fn may_change(&self) -> bool {
        true
    }

    /// The read-only attribute is seen by [`look`] already.
    pub(crate) fn may_write(&self, _name: &OsStr) -> bool {
        true
    }

    /// Opens a file for writing and deleting, for this program alone. Fails
    /// when another program has it open.
    pub(crate) fn open_file(&self, name: &OsStr) -> io::Result<File> {
        OpenOptions::new()
            .access_mode(GENERIC_READ | GENERIC_WRITE | DELETE)
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(self.path.join(name))
    }

    /// Renames `name` to `new_name` and deletes it, both by handle: `held`
    /// when the caller has it open, else one opened and checked here.
    pub(crate) fn discard(
        &self,
        name: &OsStr,
        held: Option<File>,
        expected: &Stat,
        new_name: &str,
    ) -> Result<(), Obstacle> {
        let path = self.path.join(name);
        let handle = match held {
            Some(file) => file,
            None => OpenOptions::new()
                .access_mode(DELETE | FILE_READ_ATTRIBUTES)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(AS_ITSELF)
                .open(&path)?,
        };
        if describe(&handle, &path)?.id != expected.id {
            return Err(Obstacle::Changed);
        }
        ffi::rename(&handle, &self.path.join(new_name))?;
        if let Err(error) = ffi::delete(&handle) {
            // Best effort: the error in hand is the one that matters.
            let _ = ffi::rename(&handle, &path);
            return Err(error.into());
        }
        Ok(())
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

/// Describes `path` itself, without following a link in its last part.
pub(crate) fn look(path: &Path) -> io::Result<Stat> {
    let handle = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(AS_ITSELF)
        .open(path)?;
    describe(&handle, path)
}

/// Describes an open file. It cannot be a volume mount point, so the path is
/// not needed.
pub(crate) fn stat_of(file: &File) -> io::Result<Stat> {
    describe(file, Path::new(""))
}

fn describe(handle: &File, path: &Path) -> io::Result<Stat> {
    let info = ffi::info(handle)?;
    let has = |attributes: u32| info.attributes & attributes != 0;
    let file_type = handle.metadata()?.file_type();
    let kind = if has(FILE_ATTRIBUTE_REPARSE_POINT) {
        if file_type.is_symlink() || file_type.is_symlink_dir() || file_type.is_symlink_file() {
            // A junction and a mounted volume differ only in the target.
            let to_volume = fs::read_link(path)
                .is_ok_and(|target| target.to_string_lossy().contains("Volume{"));
            if to_volume { Kind::Mount } else { Kind::Link }
        } else {
            // Deduplicated, archived, or kept by a cloud service.
            Kind::Special
        }
    } else if has(FILE_ATTRIBUTE_DIRECTORY) {
        Kind::Folder
    } else {
        Kind::File
    };
    let cloud_only = has(FILE_ATTRIBUTE_OFFLINE
        | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
        | FILE_ATTRIBUTE_RECALL_ON_OPEN);
    let blocked = if cloud_only {
        Some(Obstacle::CloudOnly)
    } else if kind == Kind::File && has(FILE_ATTRIBUTE_READONLY) {
        // On folders the attribute means something else.
        Some(Obstacle::ReadOnly)
    } else {
        None
    };
    Ok(Stat {
        id: info.id,
        mount: 0,
        kind,
        size: info.size,
        modified: (info.modified, 0),
        links: info.links,
        allocated: info.allocated,
        compressed: has(FILE_ATTRIBUTE_COMPRESSED),
        blocked,
        system: has(FILE_ATTRIBUTE_SYSTEM),
    })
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
    if let Some(moved) = home.parent().filter(|path| path.parent().is_some()) {
        rules.push((moved.to_path_buf(), Reach::Homes));
    }
    rules
}

/// The page file, the boot files, `System Volume Information` and the
/// Recycle Bin sit at the top of a volume and carry the system attribute.
pub(crate) fn is_system_entry(parent: &Path, seen: &Stat) -> bool {
    parent.parent().is_none() && seen.system
}
