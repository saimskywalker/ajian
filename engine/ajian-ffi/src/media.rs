//! Which physical drive a folder is on, asked of macOS.
//!
//! A restore must not write to the drive it reads. Comparing device numbers
//! is not enough: an APFS container is a disk of its own (`/dev/disk5`) that
//! lives in a partition of the real one (`/dev/disk4s2`). The system's
//! registry of devices knows what lies on what, so the folder's volume and
//! the drive are followed up to every medium below them, and share a drive
//! when they share one of those.
//!
//! Only the registry is read: no device is opened and nothing prompts.
//!
//! The `unsafe` here is one `statfs` and calls into IOKit's C interface,
//! wrapped so that every object is released once.
#![allow(unsafe_code)]

use std::collections::BTreeSet;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::io;
use std::mem;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use crate::Result;

type Object = u32;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOBSDNameMatching(port: u32, options: u32, name: *const c_char) -> *mut c_void;
    fn IOServiceGetMatchingService(port: u32, matching: *const c_void) -> Object;
    fn IORegistryEntryCreateIterator(
        entry: Object,
        plane: *const c_char,
        options: u32,
        iterator: *mut Object,
    ) -> c_int;
    fn IOIteratorNext(iterator: Object) -> Object;
    fn IOIteratorIsValid(iterator: Object) -> c_int;
    fn IOObjectConformsTo(object: Object, class: *const c_char) -> c_int;
    fn IORegistryEntryGetRegistryEntryID(entry: Object, id: *mut u64) -> c_int;
    fn IOObjectRelease(object: Object) -> c_int;
}

/// `kIORegistryIterateRecursively | kIORegistryIterateParents`.
const ALL_PARENTS: u32 = 3;

/// More registry entries than any chain of media has.
const MAX_ENTRIES: usize = 4096;

/// An IOKit object this process holds one reference to.
struct Held(Object);

impl Held {
    /// `None` for the null object, which IOKit returns for "nothing".
    fn new(object: Object) -> Option<Self> {
        (object != 0).then_some(Self(object))
    }

    /// The object's number in the registry, when it is a medium: a disk, a
    /// partition or a volume. Two media share a USB hub without sharing a
    /// drive, so nothing else counts.
    fn medium(&self) -> Option<u64> {
        // SAFETY: the object is held, and the class name is a C string.
        if unsafe { IOObjectConformsTo(self.0, c"IOMedia".as_ptr()) } == 0 {
            return None;
        }
        let mut id = 0u64;
        // SAFETY: the object is held; one `uint64_t` is written to `id`.
        let status = unsafe { IORegistryEntryGetRegistryEntryID(self.0, &raw mut id) };
        (status == 0).then_some(id)
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        // SAFETY: this value holds one reference and gives it up once.
        let _ = unsafe { IOObjectRelease(self.0) };
    }
}

/// The disk or volume named `name`, such as `disk5s1`.
fn find(name: &str) -> Option<Held> {
    let name = CString::new(name).ok()?;
    // SAFETY: `name` is a C string; port 0 is the default one.
    let matching = unsafe { IOBSDNameMatching(0, 0, name.as_ptr()) };
    if matching.is_null() {
        return None;
    }
    // SAFETY: `matching` is the dictionary made above; this call takes over
    // the reference to it, so it is not released here.
    Held::new(unsafe { IOServiceGetMatchingService(0, matching) })
}

/// The registry numbers of the medium `name` and of every medium it lies
/// on; `None` when the system does not know it or changed meanwhile.
fn media_below(name: &str) -> Option<BTreeSet<u64>> {
    let entry = find(name)?;
    let mut media: BTreeSet<u64> = entry.medium().into_iter().collect();
    let mut iterator = 0;
    // SAFETY: `entry` is held, the plane is a C string, and one object is
    // written to `iterator`.
    let status = unsafe {
        IORegistryEntryCreateIterator(
            entry.0,
            c"IOService".as_ptr(),
            ALL_PARENTS,
            &raw mut iterator,
        )
    };
    if status != 0 {
        return None;
    }
    let iterator = Held::new(iterator)?;
    for _ in 0..MAX_ENTRIES {
        // SAFETY: the iterator is held. The object it returns is ours.
        let Some(parent) = Held::new(unsafe { IOIteratorNext(iterator.0) }) else {
            // SAFETY: the iterator is held. It stops early, and says so
            // here, when the registry changed under it.
            let whole = unsafe { IOIteratorIsValid(iterator.0) } != 0;
            return (whole && !media.is_empty()).then_some(media);
        };
        media.extend(parent.medium());
    }
    None
}

/// The disk's name in what a volume was mounted from: `disk4s1` for
/// `/dev/disk4s1`, and for the form of newer drivers,
/// `msdos://disk4s1/NAME`. `None` for a network share and the like.
fn disk_in(mounted_from: &str) -> Option<&str> {
    let rest = match mounted_from.strip_prefix("/dev/") {
        Some(rest) => rest,
        None => mounted_from.split_once("://")?.1,
    };
    let name = rest.split('/').next()?;
    let name = name.strip_prefix('r').unwrap_or(name);
    let numbers = name.strip_prefix("disk")?;
    numbers
        .split('s')
        .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        .then_some(name)
}

/// What the volume that holds `path` was mounted from, and whether it is on
/// this computer.
fn mounted_from(path: &Path) -> io::Result<(String, bool)> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: `statfs` is a plain C struct for which all zeros is valid.
    let mut info: libc::statfs = unsafe { mem::zeroed() };
    // SAFETY: `path` is a C string and `info` a `statfs` to be filled.
    if unsafe { libc::statfs(path.as_ptr(), &raw mut info) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the kernel ends the name with a zero inside the array, and
    // `info` outlives the borrow.
    let from = unsafe { CStr::from_ptr(info.f_mntfromname.as_ptr()) };
    let local = info.f_flags & u32::try_from(libc::MNT_LOCAL).unwrap_or(0) != 0;
    Ok((from.to_string_lossy().into_owned(), local))
}

/// Whether the media `a` and `b` lie on the same drive.
fn share_a_drive(a: &str, b: &str) -> Option<bool> {
    let a = media_below(a)?;
    Some(!a.is_disjoint(&media_below(b)?))
}

/// Whether `folder`, which exists, is on the drive named `disk` (such as
/// `disk4`): on any of its partitions, or in a container inside one. An
/// error when the system does not say; then nothing may be written.
pub(crate) fn folder_is_on(disk: &str, folder: &Path) -> Result<bool> {
    let unknown = || format!("cannot tell which drive {} is on", folder.display());
    let (from, local) = mounted_from(folder).map_err(|e| format!("{}: {e}", unknown()))?;
    match disk_in(&from) {
        Some(volume) => share_a_drive(disk, volume).ok_or_else(unknown),
        // A network share is on no drive of this computer.
        None if !local => Ok(false),
        None => Err(unknown()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_disk_is_read_from_every_form_of_a_mount() {
        for (from, disk) in [
            ("/dev/disk4", Some("disk4")),
            ("/dev/disk3s1s1", Some("disk3s1s1")),
            ("msdos://disk4s1/NO%20NAME", Some("disk4s1")),
            ("exfat://rdisk12s2/", Some("disk12s2")),
            ("//user@server/disk4", None),
            ("server:/disk4", None),
            ("devfs", None),
            ("/dev/disk", None),
            ("/dev/disk4s", None),
            ("/dev/diskette", None),
            ("https://server/disk4", None),
            ("", None),
        ] {
            assert_eq!(disk_in(from), disk, "{from}");
        }
    }

    #[test]
    fn an_unknown_disk_is_never_called_another_drive() {
        assert!(media_below("disk9999").is_none());
        assert!(folder_is_on("disk9999", Path::new("/")).is_err());
        assert!(folder_is_on("disk9999", Path::new("/no/such/folder")).is_err());
    }

    /// `AJIAN_TEST_MEDIA` lists media of attached disk images as
    /// `a,b,same` or `a,b,other`, separated by spaces.
    #[test]
    fn media_of_attached_images_are_told_apart() {
        let Ok(cases) = std::env::var("AJIAN_TEST_MEDIA") else {
            eprintln!("skipped: needs AJIAN_TEST_MEDIA");
            return;
        };
        let mut checked = 0;
        for case in cases.split_whitespace() {
            let parts: Vec<&str> = case.split(',').collect();
            let [a, b, expected] = parts[..] else {
                panic!("not a case: {case}");
            };
            assert_eq!(share_a_drive(a, b), Some(expected == "same"), "{case}");
            checked += 1;
        }
        eprintln!("{checked} pairs of media checked");
    }
}
