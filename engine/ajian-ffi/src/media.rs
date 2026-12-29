//! Which physical drive a folder is on, asked of macOS.
//!
//! A restore must not write to the drive it reads. Comparing device numbers
//! is not enough: an APFS container is a disk of its own (`/dev/disk5`) that
//! lives in a partition of the real one (`/dev/disk4s2`). The system's
//! registry of devices knows what lies on what, so the folder's volume and
//! the drive are followed up to every medium below them, and share a drive
//! when they share one of those.
//!
//! The registry does not say where the file behind a mounted disk image is,
//! and that file may well be on the drive being read. So a destination only
//! counts as another drive when its chain ends in real hardware; a disk
//! image, a RAM disk or anything else is "unknown", which refuses. A network
//! share counts only when its server is known to be another computer.
//!
//! Only the registry is read: no device is opened and nothing prompts.
//!
//! The `unsafe` here is `statfs`, `gethostname` and calls into IOKit and
//! CoreFoundation, wrapped so that every object is released once.
#![allow(unsafe_code)]

use std::collections::BTreeSet;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::io;
use std::mem;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use crate::Result;
use crate::device::UNKNOWN_DRIVE;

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
    fn IORegistryEntryCreateCFProperty(
        entry: Object,
        key: CfRef,
        allocator: CfRef,
        options: u32,
    ) -> CfRef;
}

/// A reference to a CoreFoundation object.
type CfRef = *const c_void;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(object: CfRef);
    fn CFGetTypeID(object: CfRef) -> usize;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFDictionaryGetValue(dictionary: CfRef, key: CfRef) -> CfRef;
    fn CFStringCreateWithCString(allocator: CfRef, text: *const c_char, encoding: u32) -> CfRef;
    fn CFStringGetCString(string: CfRef, buffer: *mut c_char, len: isize, encoding: u32) -> u8;
    fn CFNumberGetValue(number: CfRef, kind: isize, value: *mut c_void) -> u8;
}

/// `kCFStringEncodingUTF8`.
const UTF8: u32 = 0x0800_0100;

/// `kCFNumberSInt64Type`.
const SINT64: isize = 4;

/// A CoreFoundation object this process holds one reference to.
struct Cf(CfRef);

impl Cf {
    fn new(object: CfRef) -> Option<Self> {
        // Not `then_some`: that makes the value first, and dropping it
        // would release the null object.
        (!object.is_null()).then(|| Self(object))
    }

    fn string(text: &CStr) -> Option<Self> {
        // SAFETY: `text` is a C string; the null allocator is the default.
        Self::new(unsafe { CFStringCreateWithCString(std::ptr::null(), text.as_ptr(), UTF8) })
    }

    /// The text under `key`, when this is a dictionary that has one.
    fn text(&self, key: &CStr) -> Option<String> {
        let key = Self::string(key)?;
        // SAFETY: both objects are held, and the type is checked before the
        // object is used as a dictionary. The value belongs to the
        // dictionary, which outlives its use here; its type is checked too.
        // At most the length of `buffer` is written, with a zero at the end.
        unsafe {
            if CFGetTypeID(self.0) != CFDictionaryGetTypeID() {
                return None;
            }
            let value = CFDictionaryGetValue(self.0, key.0);
            if value.is_null() || CFGetTypeID(value) != CFStringGetTypeID() {
                return None;
            }
            let mut buffer: [c_char; 128] = [0; 128];
            if CFStringGetCString(value, buffer.as_mut_ptr(), 128, UTF8) == 0 {
                return None;
            }
            Some(
                CStr::from_ptr(buffer.as_ptr())
                    .to_string_lossy()
                    .into_owned(),
            )
        }
    }

    /// The number this is, if it is one.
    fn number(&self) -> Option<i64> {
        let mut value = 0i64;
        // SAFETY: the object is held and its type checked; one `SInt64` is
        // written to `value`.
        let got = unsafe {
            CFGetTypeID(self.0) == CFNumberGetTypeID()
                && CFNumberGetValue(self.0, SINT64, (&raw mut value).cast()) != 0
        };
        got.then_some(value)
    }
}

impl Drop for Cf {
    fn drop(&mut self) {
        // SAFETY: this value holds one reference and gives it up once.
        unsafe { CFRelease(self.0) };
    }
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
        (object != 0).then(|| Self(object))
    }

    /// The object's number in the registry, when it is a medium: a disk, a
    /// partition or a volume. Two media share a USB hub without sharing a
    /// drive, so nothing else counts. An error when the registry does not
    /// answer.
    fn medium(&self) -> std::result::Result<Option<u64>, Unknown> {
        // SAFETY: the object is held, and the class name is a C string.
        if unsafe { IOObjectConformsTo(self.0, c"IOMedia".as_ptr()) } == 0 {
            return Ok(None);
        }
        let mut id = 0u64;
        // SAFETY: the object is held; one `uint64_t` is written to `id`.
        let status = unsafe { IORegistryEntryGetRegistryEntryID(self.0, &raw mut id) };
        if status == 0 {
            Ok(Some(id))
        } else {
            Err(Unknown)
        }
    }

    fn property(&self, key: &CStr) -> Option<Cf> {
        let key = Cf::string(key)?;
        // SAFETY: both objects are held; the object returned is ours.
        Cf::new(unsafe { IORegistryEntryCreateCFProperty(self.0, key.0, std::ptr::null(), 0) })
    }

    /// How this entry is attached to the computer, for the entry of a
    /// storage device; `None` for every other entry.
    fn attachment(&self) -> Option<Attachment> {
        let protocol = self.property(c"Protocol Characteristics")?;
        Some(attachment(
            protocol.text(c"Physical Interconnect").as_deref(),
            protocol.text(c"Physical Interconnect Location").as_deref(),
        ))
    }
}

/// The registry did not answer, or changed meanwhile.
#[derive(Debug)]
struct Unknown;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Attachment {
    /// Hardware, in the computer or plugged into it.
    Real,
    /// A disk image, a RAM disk, or something not known.
    Other,
}

/// Judges a storage device by what its driver says about it.
fn attachment(interconnect: Option<&str>, location: Option<&str>) -> Attachment {
    let hardware = matches!(
        location,
        Some("Internal" | "External" | "Internal/External")
    );
    if hardware && interconnect.is_some_and(|name| name != "Virtual Interface") {
        Attachment::Real
    } else {
        Attachment::Other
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

/// A medium and everything it lies on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Chain {
    /// The registry numbers of the medium and of every medium below it. The
    /// system never uses a number twice, unlike a name such as `disk4`.
    media: BTreeSet<u64>,
    /// Whether it ends in hardware only.
    real: bool,
}

/// The medium `name` and what it lies on; `None` when the system does not
/// know it, does not answer or changed meanwhile.
fn chain_of(name: &str) -> Option<Chain> {
    chain(&find(name)?)
}

fn chain(entry: &Held) -> Option<Chain> {
    let mut media: BTreeSet<u64> = entry.medium().ok()?.into_iter().collect();
    let mut attached: Vec<Attachment> = entry.attachment().into_iter().collect();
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
            let real =
                !attached.is_empty() && attached.iter().all(|kind| *kind == Attachment::Real);
            return (whole && !media.is_empty()).then_some(Chain { media, real });
        };
        media.extend(parent.medium().ok()?);
        attached.extend(parent.attachment());
    }
    None
}

/// Which medium a device node is now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Identity {
    /// The medium's number in the registry.
    pub(crate) id: u64,
    /// The device number of its nodes.
    device: (i64, i64),
    pub(crate) chain: Chain,
}

/// The disk named `name`, such as `disk4`, as the system knows it now.
pub(crate) fn identify(name: &str) -> Option<Identity> {
    let entry = find(name)?;
    let number = |key| entry.property(key)?.number();
    Some(Identity {
        id: entry.medium().ok()??,
        device: (number(c"BSD Major")?, number(c"BSD Minor")?),
        chain: chain(&entry)?,
    })
}

impl Identity {
    /// Whether a node with the device number `rdev` is of this medium.
    pub(crate) fn has_node(&self, rdev: libc::dev_t) -> bool {
        self.device == (i64::from(libc::major(rdev)), i64::from(libc::minor(rdev)))
    }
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

/// A mounted volume.
struct Mount {
    /// What it was mounted from.
    from: String,
    /// The name of its filesystem, such as `apfs` or `smbfs`.
    filesystem: String,
    /// Whether it is on this computer.
    local: bool,
}

/// The volume that holds `path`.
fn mount_of(path: &Path) -> io::Result<Mount> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: `statfs` is a plain C struct for which all zeros is valid.
    let mut info: libc::statfs = unsafe { mem::zeroed() };
    // SAFETY: `path` is a C string and `info` a `statfs` to be filled.
    if unsafe { libc::statfs(path.as_ptr(), &raw mut info) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the kernel ends both names with a zero inside their arrays,
    // and `info` outlives the borrows.
    let (from, filesystem) = unsafe {
        (
            CStr::from_ptr(info.f_mntfromname.as_ptr()),
            CStr::from_ptr(info.f_fstypename.as_ptr()),
        )
    };
    Ok(Mount {
        from: from.to_string_lossy().into_owned(),
        filesystem: filesystem.to_string_lossy().into_owned(),
        local: info.f_flags & u32::try_from(libc::MNT_LOCAL).unwrap_or(0) != 0,
    })
}

/// The server in what a network share was mounted from; `None` for a
/// filesystem that is not known to be one of another computer.
fn server_of(filesystem: &str, from: &str) -> Option<String> {
    let place = match filesystem {
        "smbfs" | "afpfs" => from.split_once("//")?.1.split('/').next()?,
        "webdav" | "ftp" => from.split_once("://")?.1.split('/').next()?,
        "nfs" => from.split_once(":/")?.0,
        _ => return None,
    };
    let host = place.rsplit_once('@').map_or(place, |(_, host)| host);
    let host = match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next()?,
        // More than one colon is a bare IPv6 address, not a port.
        None if host.matches(':').count() == 1 => host.split(':').next()?,
        None => host,
    };
    let host = plain(host);
    (!host.is_empty()).then_some(host)
}

/// `text` with its `%20` and the like decoded.
fn plain(text: &str) -> String {
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&first, tail)) = rest.split_first() {
        let code = (first == b'%')
            .then(|| tail.get(..2))
            .flatten()
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .and_then(|digits| u8::from_str_radix(digits, 16).ok());
        match code {
            Some(byte) => {
                out.push(byte);
                rest = tail.get(2..).unwrap_or_default();
            }
            None => {
                out.push(first);
                rest = tail;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Letters and digits only: how a computer's name looks in every form.
fn bare(name: &str) -> String {
    name.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Whether `server` is another computer than this one, whose name is `own`.
/// `false` as well when that is not known. `resolve` gives the addresses of
/// a server, `is_here` says whether one is this computer's.
fn is_elsewhere(
    server: &str,
    own: Option<&str>,
    resolve: &dyn Fn(&str) -> Vec<SocketAddr>,
    is_here: &dyn Fn(SocketAddr) -> bool,
) -> bool {
    let Some(own) = own.and_then(|own| own.split('.').next()).map(bare) else {
        return false;
    };
    // Finder mounts a server it found by itself under its service's name,
    // which has no address of its own to look up.
    let service = server
        .split_once("._smb._tcp")
        .or_else(|| server.split_once("._afpovertcp._tcp"));
    if let Some((name, _)) = service {
        let name = bare(name);
        return !name.is_empty() && name != own;
    }
    let is_address = server.parse::<IpAddr>().is_ok() || server.contains(':');
    if !is_address && server.split('.').next().map(bare) == Some(own) {
        return false;
    }
    let addresses = resolve(server);
    !addresses.is_empty()
        && addresses.iter().all(|address| {
            let ip = address.ip().to_canonical();
            !ip.is_loopback() && !ip.is_unspecified() && !is_here(*address)
        })
}

fn resolve(server: &str) -> Vec<SocketAddr> {
    (server, 0u16)
        .to_socket_addrs()
        .map(Iterator::collect)
        .unwrap_or_default()
}

/// Whether `address` is one of this computer's: only then can a socket have
/// it. Nothing is sent.
fn is_here(address: SocketAddr) -> bool {
    UdpSocket::bind(address).is_ok()
}

/// The name of this computer.
fn own_name() -> Option<String> {
    let mut buffer = [0u8; 256];
    // SAFETY: at most the length given is written to `buffer`; the last byte
    // stays zero, so there is an end whatever the system writes.
    let status = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), 255) };
    let name = CStr::from_bytes_until_nul(&buffer).ok()?.to_str().ok()?;
    (status == 0 && !name.is_empty()).then(|| name.to_owned())
}

/// Whether the media `source` and `destination` lie on the same drive;
/// `None` when that cannot be said, because the destination does not end in
/// hardware.
fn same_drive(source: &Chain, destination: &Chain) -> Option<bool> {
    if !source.media.is_disjoint(&destination.media) {
        return Some(true);
    }
    destination.real.then_some(false)
}

/// Whether `folder`, which exists, is on the drive `source`: on any of its
/// partitions, or in a container inside one. An error when that cannot be
/// said; then nothing may be written.
pub(crate) fn folder_is_on(source: &Chain, folder: &Path) -> Result<bool> {
    let mount = mount_of(folder).map_err(|e| format!("{UNKNOWN_DRIVE}: {e}"))?;
    let same = match disk_in(&mount.from) {
        Some(volume) => chain_of(volume).and_then(|chain| same_drive(source, &chain)),
        None if !mount.local => server_of(&mount.filesystem, &mount.from)
            .is_some_and(|server| is_elsewhere(&server, own_name().as_deref(), &resolve, &is_here))
            .then_some(false),
        None => None,
    };
    same.ok_or_else(|| format!("{UNKNOWN_DRIVE}: {}", folder.display()))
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
        assert!(chain_of("disk9999").is_none());
        assert!(identify("disk9999").is_none());
        let source = chain_with(&[1], true);
        assert!(folder_is_on(&source, Path::new("/no/such/folder")).is_err());
        // A folder of the system itself, which is on no medium.
        assert!(folder_is_on(&source, Path::new("/dev")).is_err());
    }

    /// The registry as it is on any Mac: reads the system's own volume, on
    /// which every kind of entry is met. Nothing is opened.
    #[test]
    fn the_system_volume_is_followed_to_its_drive() {
        let mount = mount_of(Path::new("/")).unwrap();
        let volume = chain_of(disk_in(&mount.from).unwrap()).unwrap();
        assert!(volume.media.len() > 1, "{volume:?}");
        assert_eq!(same_drive(&volume, &volume), Some(true));
        assert_eq!(folder_is_on(&volume, Path::new("/")), Ok(true));
        let disk = identify("disk0").unwrap();
        assert!(disk.chain.media.contains(&disk.id));
    }

    fn chain_with(media: &[u64], real: bool) -> Chain {
        Chain {
            media: media.iter().copied().collect(),
            real,
        }
    }

    #[test]
    fn only_hardware_counts_as_another_drive() {
        let source = chain_with(&[10], true);
        // A partition of it, and a container in one.
        assert_eq!(
            same_drive(&source, &chain_with(&[12, 10], true)),
            Some(true)
        );
        assert_eq!(
            same_drive(&source, &chain_with(&[12, 10], false)),
            Some(true)
        );
        // Another stick.
        assert_eq!(
            same_drive(&source, &chain_with(&[20, 21], true)),
            Some(false)
        );
        // A mounted disk image: its file may be on the source.
        assert_eq!(same_drive(&source, &chain_with(&[30, 31], false)), None);
    }

    #[test]
    fn hardware_is_told_from_images_by_what_the_driver_says() {
        for (interconnect, location, expected) in [
            (Some("Apple Fabric"), Some("Internal"), Attachment::Real),
            (Some("USB"), Some("External"), Attachment::Real),
            (Some("Secure Digital"), Some("Internal"), Attachment::Real),
            (Some("Virtual Interface"), Some("File"), Attachment::Other),
            (Some("Virtual Interface"), Some("RAM"), Attachment::Other),
            (
                Some("Virtual Interface"),
                Some("Internal"),
                Attachment::Other,
            ),
            (Some("USB"), None, Attachment::Other),
            (None, Some("External"), Attachment::Other),
            (None, None, Attachment::Other),
        ] {
            assert_eq!(attachment(interconnect, location), expected);
        }
    }

    #[test]
    fn the_server_is_read_from_every_form_of_a_share() {
        for (filesystem, from, server) in [
            ("smbfs", "//rini@nas.local/foto", Some("nas.local")),
            ("smbfs", "//GUEST:@10.0.0.5:445/foto", Some("10.0.0.5")),
            (
                "smbfs",
                "//rini@My%20NAS._smb._tcp.local/foto",
                Some("My NAS._smb._tcp.local"),
            ),
            ("smbfs", "//rini@[fe80::1]/foto", Some("fe80::1")),
            ("nfs", "server:/export", Some("server")),
            ("nfs", "[2001:db8::2]:/export", Some("2001:db8::2")),
            ("webdav", "http://localhost:42427/vault/", Some("localhost")),
            (
                "webdav",
                "https://dav.example.org/x",
                Some("dav.example.org"),
            ),
            // Not known to be another computer's.
            ("macfuse", "cryptomator@macfuse0", None),
            ("autofs", "map auto_home", None),
            ("smbfs", "nonsense", None),
            ("smbfs", "///foto", None),
        ] {
            assert_eq!(server_of(filesystem, from).as_deref(), server, "{from}");
        }
    }

    #[test]
    fn a_share_of_this_computer_is_not_elsewhere() {
        let here: IpAddr = "192.168.1.7".parse().unwrap();
        let elsewhere = |server: &str| {
            is_elsewhere(
                server,
                Some("Rinis-Mac.local"),
                &|server| {
                    let address = match server {
                        "nas.local" => "192.168.1.9",
                        "alias.lan" => "192.168.1.7",
                        "localhost" => "127.0.0.1",
                        "gone.lan" => return Vec::new(),
                        other => other,
                    };
                    vec![SocketAddr::new(address.parse().unwrap(), 0)]
                },
                &|address| address.ip() == here,
            )
        };
        for server in [
            "nas.local",
            "10.0.0.5",
            "2001:db8::2",
            "NAS._smb._tcp.local",
        ] {
            assert!(elsewhere(server), "{server}");
        }
        for server in [
            "localhost",
            "127.0.0.1",
            "::1",
            "::ffff:127.0.0.1",
            "0.0.0.0",
            "192.168.1.7",
            "alias.lan",
            "rinis-mac.local",
            "RINIS-MAC",
            "Rini's Mac._smb._tcp.local",
            "gone.lan",
        ] {
            assert!(!elsewhere(server), "{server}");
        }
        assert!(!is_elsewhere("nas", None, &|_| Vec::new(), &|_| false));
    }

    #[test]
    fn this_computers_own_addresses_are_known() {
        assert!(is_here("127.0.0.1:0".parse().unwrap()));
        // Reserved for documents; no computer has it.
        assert!(!is_here("192.0.2.1:0".parse().unwrap()));
        assert!(own_name().is_some());
    }

    /// `AJIAN_TEST_MEDIA` lists media of attached disk images, separated by
    /// spaces, as `a,b,same`, `a,b,other` or `a,b,unknown`: `a` is the
    /// source, `b` the destination.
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
            let expected = match expected {
                "same" => Some(true),
                "other" => Some(false),
                "unknown" => None,
                _ => panic!("not a case: {case}"),
            };
            let (a, b) = (chain_of(a).unwrap(), chain_of(b).unwrap());
            assert_eq!(same_drive(&a, &b), expected, "{case}: {a:?} {b:?}");
            checked += 1;
        }
        eprintln!("{checked} pairs of media checked");
    }
}
