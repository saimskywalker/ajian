//! macOS and Linux.
//!
//! Everything below a chosen folder is reached through its open parent
//! (`openat` and friends) and never through a path, so replacing a folder by
//! a link while an erase runs leads nowhere.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::ops::Range;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use rustix::fs::{Access, AtFlags, FileType, Mode, OFlags, SeekFrom};
use rustix::io::Errno;

use super::{Id, Kind, Stat};
use crate::guard::Reach;
use crate::report::{Obstacle, Remains};

#[cfg(target_vendor = "apple")]
#[path = "unix/apple.rs"]
mod os;
#[cfg(not(target_vendor = "apple"))]
#[path = "unix/linux.rs"]
mod os;

pub(crate) use os::file_doubts;

/// An open folder.
#[derive(Debug)]
pub(crate) struct Dir {
    fd: OwnedFd,
}

impl Dir {
    /// Opens a folder; fails when the last part of `path` is a link.
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        Self::open_at(rustix::fs::CWD, path.as_os_str())
    }

    pub(crate) fn open_dir(&self, name: &OsStr) -> io::Result<Self> {
        Self::open_at(&self.fd, name)
    }

    fn open_at(at: impl AsFd, name: &OsStr) -> io::Result<Self> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        Ok(Self {
            fd: rustix::fs::openat(at, name, flags, Mode::empty())?,
        })
    }

    pub(crate) fn stat(&self) -> io::Result<Stat> {
        stat_fd(&self.fd)
    }

    /// Describes `name` itself, also when it is a link.
    pub(crate) fn look(&self, name: &OsStr) -> io::Result<Stat> {
        look_at(&self.fd, name)
    }

    /// The names in the folder, in a fixed order. macOS keeps extra data in
    /// `._name` files on some volumes and deletes them along with `name`, so
    /// those come first.
    pub(crate) fn names(&self) -> io::Result<Vec<OsString>> {
        let mut names = Vec::new();
        for entry in rustix::fs::Dir::read_from(&self.fd)? {
            let entry = entry?;
            let name = entry.file_name().to_bytes();
            if name != b"." && name != b".." {
                names.push(OsStr::from_bytes(name).to_owned());
            }
        }
        names.sort_by_key(|name| (!name.as_bytes().starts_with(b"._"), name.clone()));
        Ok(names)
    }

    /// Whether entries can be renamed and deleted here.
    pub(crate) fn may_change(&self) -> bool {
        let access = Access::WRITE_OK | Access::EXEC_OK;
        rustix::fs::accessat(&self.fd, ".", access, AtFlags::empty()).is_ok()
    }

    /// Whether the file may be written. A file without any write permission
    /// counts as read-only, even for an administrator.
    pub(crate) fn may_write(&self, name: &OsStr) -> bool {
        rustix::fs::statat(&self.fd, name, AtFlags::SYMLINK_NOFOLLOW)
            .is_ok_and(|stat| Mode::from_raw_mode(stat.st_mode).bits() & 0o222 != 0)
            && rustix::fs::accessat(&self.fd, name, Access::WRITE_OK, AtFlags::empty()).is_ok()
    }

    /// Opens a file for writing. Does not follow a link, and does not wait
    /// if the name has become a pipe.
    pub(crate) fn open_file(&self, name: &OsStr) -> io::Result<File> {
        let flags =
            OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
        let fd = rustix::fs::openat(&self.fd, name, flags, Mode::empty())?;
        Ok(File::from(fd))
    }

    /// Renames `name` to `new_name` and deletes it. These calls go by name,
    /// so the renamed entry is checked before it is deleted: if it is not
    /// `expected`, it gets its name back.
    pub(crate) fn discard(
        &self,
        name: &OsStr,
        held: Option<File>,
        expected: &Stat,
        new_name: &str,
    ) -> Result<(), Obstacle> {
        if self.look(name)?.id != expected.id {
            return Err(Obstacle::Changed);
        }
        let new_name = OsStr::new(new_name);
        rustix::fs::renameat(&self.fd, name, &self.fd, new_name).map_err(io::Error::from)?;
        // FAT volumes on a Mac number a file by its first block or its place
        // in the folder, so an emptied or renamed file has a new number. The
        // open file knows it; without one, the number must be the same.
        let outcome = match &held {
            Some(file) => stat_of(file).map_err(Obstacle::from),
            None => Ok(expected.clone()),
        }
        .and_then(|renamed| self.remove_renamed(new_name, &renamed));
        if outcome.is_err() && self.look(name).is_err() {
            // Best effort: the error in hand is the one that matters.
            let _ = rustix::fs::renameat(&self.fd, new_name, &self.fd, name);
        }
        drop(held);
        outcome
    }

    fn remove_renamed(&self, name: &OsStr, expected: &Stat) -> Result<(), Obstacle> {
        if self.look(name)?.id != expected.id {
            return Err(Obstacle::Changed);
        }
        let flags = match expected.kind {
            Kind::Folder => AtFlags::REMOVEDIR,
            _ => AtFlags::empty(),
        };
        rustix::fs::unlinkat(&self.fd, name, flags).map_err(io::Error::from)?;
        Ok(())
    }

    /// Flushes the folder. False when the system cannot confirm it.
    pub(crate) fn sync(&self) -> io::Result<bool> {
        os::flush(&self.fd)
    }

    /// What the filesystem and the drive under this folder may keep.
    pub(crate) fn volume_doubts(&self) -> BTreeSet<Remains> {
        os::volume_doubts(&self.fd)
    }
}

/// Describes `path` itself, without following a link in its last part.
pub(crate) fn look(path: &Path) -> io::Result<Stat> {
    look_at(rustix::fs::CWD, path.as_os_str())
}

fn look_at(at: impl AsFd, name: &OsStr) -> io::Result<Stat> {
    let stat = rustix::fs::statat(&at, name, AtFlags::SYMLINK_NOFOLLOW)?;
    Ok(describe(&stat, os::mount_id(&at, name)))
}

fn stat_fd(fd: impl AsFd) -> io::Result<Stat> {
    let stat = rustix::fs::fstat(&fd)?;
    Ok(describe(&stat, os::mount_id(&fd, OsStr::new(""))))
}

/// Describes an open file.
pub(crate) fn stat_of(file: &File) -> io::Result<Stat> {
    stat_fd(file)
}

// The types of these fields differ between systems; none of the casts loses
// anything, since sizes and counts are never negative.
#[allow(
    clippy::unnecessary_cast,
    clippy::cast_possible_truncation,
    trivial_numeric_casts
)]
fn describe(stat: &rustix::fs::Stat, mount: u64) -> Stat {
    let (blocked, compressed) = os::flags(stat);
    Stat {
        id: Id {
            volume: stat.st_dev as u64,
            file: u128::from(stat.st_ino as u64),
        },
        mount,
        kind: match FileType::from_raw_mode(stat.st_mode) {
            FileType::RegularFile => Kind::File,
            FileType::Directory => Kind::Folder,
            FileType::Symlink => Kind::Link,
            _ => Kind::Special,
        },
        size: stat.st_size as u64,
        modified: (stat.st_mtime as i64, stat.st_mtime_nsec as i64),
        links: stat.st_nlink as u64,
        allocated: (stat.st_blocks as u64).saturating_mul(512),
        compressed,
        blocked,
        system: false,
    }
}

/// Flushes a file to the drive. False when only the plain `fsync` worked and
/// the drive may still hold it in its own cache.
pub(crate) fn sync(file: &File) -> io::Result<bool> {
    os::flush(file)
}

/// Where a file with holes has contents. `None` when the filesystem does not
/// say.
pub(crate) fn data_ranges(file: &File, size: u64) -> Option<Vec<Range<u64>>> {
    let mut ranges = Vec::new();
    let mut at = 0;
    while at < size {
        let start = match rustix::fs::seek(file, SeekFrom::Data(at)) {
            Ok(start) => start,
            // Only a hole is left.
            Err(Errno::NXIO) => break,
            Err(_) => return None,
        };
        let end = rustix::fs::seek(file, SeekFrom::Hole(start))
            .ok()?
            .min(size);
        if end <= start {
            break;
        }
        ranges.push(start..end);
        at = end;
    }
    Some(ranges)
}

/// The folders that may not be erased on this system.
pub(crate) fn protected(home: &Path) -> Vec<(PathBuf, Reach)> {
    let tree = |path: &&str| (PathBuf::from(path), Reach::Tree(Obstacle::SystemFolder));
    let itself = |path: &&str| (PathBuf::from(path), Reach::Itself(Obstacle::SystemFolder));
    let homes = |path: &&str| (PathBuf::from(path), Reach::Homes);
    let mut rules: Vec<_> = os::TREES.iter().map(tree).collect();
    rules.extend(os::ITSELF.iter().map(itself));
    rules.extend(os::HOMES.iter().map(homes));
    rules.extend(
        os::IN_HOME
            .iter()
            .map(|name| (home.join(name), Reach::Itself(Obstacle::SystemFolder))),
    );
    rules
}

/// Only Windows keeps its own files loose at the top of a volume.
pub(crate) fn is_system_entry(_parent: &Path, _seen: &Stat) -> bool {
    false
}
