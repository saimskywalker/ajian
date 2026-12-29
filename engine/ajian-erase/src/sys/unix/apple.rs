//! macOS.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::os::fd::AsFd;

use rustix::fs::OFlags;
use rustix::io::Errno;

use crate::report::{Obstacle, Remains};

pub(super) const TREES: &[&str] = &[
    "/System",
    "/Library",
    "/Applications",
    "/Network",
    "/bin",
    "/sbin",
    "/usr",
    "/opt",
    "/cores",
    "/dev",
    "/private/etc",
    "/private/var",
];
/// Places for users' own files, some of them inside the folders above.
pub(super) const OPEN: &[&str] = &[
    "/Volumes",
    "/private/tmp",
    "/private/var/tmp",
    "/private/var/folders",
];
pub(super) const HOMES: &[&str] = &["/Users"];
pub(super) const IN_HOME: &[&str] = &["Library"];

/// `O_SEARCH` from <sys/fcntl.h>: pass through a folder without reading it.
pub(super) const PASS_THROUGH: OFlags = OFlags::from_bits_retain(0x4000_0000);

// From <sys/stat.h>.
const UF_IMMUTABLE: u32 = 0x0000_0002;
const UF_APPEND: u32 = 0x0000_0004;
const UF_COMPRESSED: u32 = 0x0000_0020;
const SF_IMMUTABLE: u32 = 0x0002_0000;
const SF_APPEND: u32 = 0x0004_0000;
const SF_RESTRICTED: u32 = 0x0008_0000;
const SF_NOUNLINK: u32 = 0x0010_0000;
const SF_DATALESS: u32 = 0x4000_0000;

/// What rules out erasing, and whether the contents are stored compressed.
pub(super) fn flags(stat: &rustix::fs::Stat) -> (Option<Obstacle>, bool) {
    let has = |flags: u32| stat.st_flags & flags != 0;
    let blocked = if has(SF_RESTRICTED) {
        Some(Obstacle::SystemFolder)
    } else if has(UF_IMMUTABLE | UF_APPEND | SF_IMMUTABLE | SF_APPEND | SF_NOUNLINK) {
        Some(Obstacle::Locked)
    } else if has(SF_DATALESS) {
        Some(Obstacle::CloudOnly)
    } else {
        None
    };
    (blocked, has(UF_COMPRESSED))
}

/// macOS has no bind mounts; the volume number is enough.
pub(super) fn mount_id(_at: impl AsFd, _name: &OsStr) -> Option<u64> {
    Some(0)
}

/// `fsync` on macOS leaves the data in the drive's cache; `F_FULLFSYNC`
/// makes the drive write it. Not every filesystem supports it.
pub(super) fn flush(fd: impl AsFd) -> io::Result<bool> {
    match rustix::fs::fcntl_fullfsync(&fd) {
        Ok(()) => Ok(true),
        Err(Errno::NOTSUP | Errno::INVAL | Errno::NOTTY | Errno::OPNOTSUPP) => {
            rustix::fs::fsync(&fd)?;
            Ok(false)
        }
        Err(error) => Err(error.into()),
    }
}

pub(super) fn volume_doubts(fd: impl AsFd) -> BTreeSet<Remains> {
    // Telling a hard disk from flash needs IOKit; until then, no claim.
    let mut doubts = BTreeSet::from([Remains::DriveMayKeepOldBlocks]);
    let name: Vec<u8> = rustix::fs::fstatfs(fd)
        .map(|fs| fs.f_fstypename.map(|c| c.to_ne_bytes()).concat())
        .unwrap_or_default();
    let name = name.split(|byte| *byte == 0).next().unwrap_or_default();
    match name {
        b"hfs" | b"msdos" | b"exfat" => {}
        b"apfs" => {
            doubts.insert(Remains::CopyOnWrite);
        }
        b"ntfs" => {
            doubts.insert(Remains::Snapshots);
        }
        b"smbfs" | b"nfs" | b"afpfs" | b"webdav" => {
            doubts.insert(Remains::NetworkDrive);
        }
        _ => {
            doubts.insert(Remains::UnknownFilesystem);
        }
    }
    doubts
}

/// Extended attributes hold data of their own, such as the address a file
/// was downloaded from, or a resource fork.
pub(crate) fn file_doubts(file: &File) -> BTreeSet<Remains> {
    let mut names = vec![0u8; 64 << 10];
    let extra = match rustix::fs::flistxattr(file, &mut names) {
        Ok(len) => names
            .get(..len)
            .unwrap_or_default()
            .split(|byte| *byte == 0)
            // The system's own marker, on nearly every file.
            .any(|name| !name.is_empty() && name != b"com.apple.provenance"),
        // `PERM`: a `._name` file, which is itself the attributes of `name` on
        // volumes that cannot store them, and has none of its own.
        Err(Errno::NOTSUP | Errno::OPNOTSUPP | Errno::PERM) => false,
        Err(_) => true,
    };
    extra.then_some(Remains::ExtraData).into_iter().collect()
}
