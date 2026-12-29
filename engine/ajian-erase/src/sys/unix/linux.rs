//! Linux.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::path::Path;

use rustix::fs::{AtFlags, IFlags, Mode, OFlags, StatxFlags};
use rustix::io::Errno;

use crate::report::{Obstacle, Remains};

pub(super) const TREES: &[&str] = &[
    "/bin", "/sbin", "/lib", "/lib32", "/lib64", "/libx32", "/usr", "/etc", "/boot", "/efi",
    "/dev", "/proc", "/sys", "/run", "/var", "/opt", "/snap", "/nix", "/gnu", "/ostree",
    "/sysroot",
];
/// Places for users' own files, some of them inside the folders above.
pub(super) const OPEN: &[&str] = &[
    "/root",
    "/mnt",
    "/media",
    "/srv",
    "/tmp",
    "/run/media",
    "/var/tmp",
    "/var/mnt",
    "/var/media",
];
pub(super) const HOMES: &[&str] = &["/home", "/var/home"];
pub(super) const IN_HOME: &[&str] = &[".config", ".local", ".local/share"];

/// Pass through a folder without reading it.
pub(super) const PASS_THROUGH: OFlags = OFlags::PATH;

/// Attributes like "immutable" can only be read from an open file; opening
/// such a file for writing fails, which is reported then.
pub(super) fn flags(_stat: &rustix::fs::Stat) -> (Option<Obstacle>, bool) {
    (None, false)
}

/// Tells a bind mount from an ordinary folder. `statx` says so since Linux
/// 5.8; before that, `/proc` tells it about an open file. `None` when neither
/// works.
pub(super) fn mount_id(at: impl AsFd, name: &OsStr) -> Option<u64> {
    let flags = AtFlags::SYMLINK_NOFOLLOW | AtFlags::EMPTY_PATH;
    rustix::fs::statx(&at, name, flags, StatxFlags::MNT_ID)
        .ok()
        .filter(|stat| stat.stx_mask & StatxFlags::MNT_ID.bits() != 0)
        .map(|stat| stat.stx_mnt_id)
        .or_else(|| mount_id_from_proc(at, name))
}

fn mount_id_from_proc(at: impl AsFd, name: &OsStr) -> Option<u64> {
    let read = |fd: BorrowedFd<'_>| {
        let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", fd.as_raw_fd()));
        mount_id_in(&info.ok()?)
    };
    if name.is_empty() {
        return read(at.as_fd());
    }
    // `PATH` opens nothing for reading or writing, whatever `name` is.
    let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = rustix::fs::openat(at, name, flags, Mode::empty()).ok()?;
    read(fd.as_fd())
}

fn mount_id_in(fdinfo: &str) -> Option<u64> {
    fdinfo
        .lines()
        .find_map(|line| line.strip_prefix("mnt_id:"))?
        .trim()
        .parse()
        .ok()
}

pub(super) fn flush(fd: impl AsFd) -> io::Result<bool> {
    match rustix::fs::fsync(fd) {
        Ok(()) => Ok(true),
        // Some filesystems cannot flush a folder.
        Err(Errno::INVAL | Errno::OPNOTSUPP) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn volume_doubts(fd: impl AsFd) -> BTreeSet<Remains> {
    let mut doubts = filesystem_doubts(&fd);
    let on_hard_disk = rustix::fs::fstat(&fd).is_ok_and(|stat| on_hard_disk(stat.st_dev));
    if !on_hard_disk {
        doubts.insert(Remains::DriveMayKeepOldBlocks);
    }
    doubts
}

fn filesystem_doubts(fd: impl AsFd) -> BTreeSet<Remains> {
    // Magic numbers from <linux/magic.h>. They are 32 bits wide; the field's
    // type differs between processors.
    #[allow(clippy::unnecessary_cast, clippy::cast_sign_loss)]
    let magic = rustix::fs::fstatfs(fd).map_or(0, |fs| fs.f_type as u64 & 0xFFFF_FFFF);
    let doubt = match magic {
        // FAT, exFAT.
        0x4d44 | 0x2011_BAB0 => None,
        // ext2, ext3, ext4.
        0xEF53 => journals_contents().then_some(Remains::Journal),
        // NTFS (ntfs3).
        0x7366_746E => Some(Remains::Snapshots),
        // XFS.
        0x5846_5342 => Some(Remains::SharedBlocks),
        // Btrfs, ZFS, bcachefs, F2FS.
        0x9123_683E | 0x2FC1_2FC1 | 0xCA45_1A4E | 0xF2F5_2010 => Some(Remains::CopyOnWrite),
        // NFS, CIFS, SMB2.
        0x6969 | 0xFF53_4D42 | 0xFE53_4D42 => Some(Remains::NetworkDrive),
        _ => Some(Remains::UnknownFilesystem),
    };
    doubt.into_iter().collect()
}

/// Whether any mounted ext volume writes contents to its journal. Not
/// worked out per volume: the option is rare, and doubt is the safe answer.
fn journals_contents() -> bool {
    fs::read_to_string("/proc/self/mountinfo")
        .map_or(true, |mounts| mounts.contains("data=journal"))
}

fn on_hard_disk(device: u64) -> bool {
    let (major, minor) = (rustix::fs::major(device), rustix::fs::minor(device));
    let Ok(place) = fs::canonicalize(format!("/sys/dev/block/{major}:{minor}")) else {
        return false;
    };
    // A partition has no queue of its own; its disk is the folder above.
    let Some(disk) = [Some(place.as_path()), place.parent()]
        .into_iter()
        .flatten()
        .find(|disk| disk.join("queue").is_dir())
    else {
        return false;
    };
    // An empty answer fails every check below.
    let read = |name: &str| fs::read_to_string(disk.join(name)).unwrap_or_default();
    let facts = DiskFacts {
        place: &place,
        rotational: &read("queue/rotational"),
        zoned: &read("queue/zoned"),
        discard: &read("queue/discard_max_hw_bytes"),
        characteristics: &fs::read(disk.join("device/vpd_pgb1")).unwrap_or_default(),
    };
    let virtual_machine = fs::read_to_string("/proc/cpuinfo").map_or(true, |cpu| {
        cpu.contains("hypervisor") || !cpu.contains("flags")
    });
    !virtual_machine && facts.is_plain_hard_disk()
}

/// What the kernel says about a disk. What it does not say is empty.
struct DiskFacts<'a> {
    place: &'a Path,
    rotational: &'a str,
    zoned: &'a str,
    discard: &'a str,
    /// The drive's own "block device characteristics" (SCSI VPD page B1).
    characteristics: &'a [u8],
}

impl DiskFacts<'_> {
    /// Whether this is a hard disk that, by all it says, writes in place.
    ///
    /// The kernel's "rotational" flag alone is not enough: USB sticks, virtual
    /// and mapped disks, and flash that reports nothing have it too. The disk
    /// has to be on a SATA port and name its speed. Most shingled disks, which
    /// write elsewhere first, give themselves away by zones or by supporting
    /// discard, but not all, and the flash cache of a hybrid disk is not
    /// visible here at all. Any missing answer is a no.
    fn is_plain_hard_disk(&self) -> bool {
        let on_port = |start: &str| {
            self.place.components().any(|part| {
                part.as_os_str()
                    .to_str()
                    .and_then(|name| name.strip_prefix(start))
                    .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
            })
        };
        // Bytes 4 and 5: turns per minute, where 0 is "not reported" and 1 is
        // flash. Byte 8, bits 4 and 5: the kind of zones.
        let Some([_, 0xB1, _, _, high, low, _, _, zones]) = self.characteristics.get(..9) else {
            return false;
        };
        let turns = u16::from_be_bytes([*high, *low]);
        on_port("ata")
            && !on_port("usb")
            && self.rotational.trim() == "1"
            && self.zoned.trim() == "none"
            && self.discard.trim() == "0"
            && (0x0401..0xFFFF).contains(&turns)
            && zones & 0b0011_0000 == 0
    }
}

pub(crate) fn file_doubts(file: &File) -> BTreeSet<Remains> {
    let mut doubts = BTreeSet::new();
    if let Ok(flags) = rustix::fs::ioctl_getflags(file) {
        if flags.contains(IFlags::COMPRESSED) {
            doubts.insert(Remains::Compressed);
        }
        if flags.contains(IFlags::JOURNALING) {
            doubts.insert(Remains::Journal);
        }
    }
    let mut names = vec![0u8; 64 << 10];
    let extra = match rustix::fs::flistxattr(file, &mut names) {
        Ok(len) => names
            .get(..len)
            .unwrap_or_default()
            .split(|byte| *byte == 0)
            .any(|name| name.starts_with(b"user.")),
        Err(Errno::OPNOTSUPP) => false,
        Err(_) => true,
    };
    if extra {
        doubts.insert(Remains::ExtraData);
    }
    doubts
}

#[cfg(test)]
mod tests {
    use super::*;

    const SATA: &str =
        "/sys/devices/pci0000:00/0000:00:17.0/ata3/host2/target2:0:0/2:0:0:0/block/sda/sda1";
    const USB: &str = "/sys/devices/pci0000:00/0000:00:14.0/usb2/2-1/2-1:1.0/host6/target6:0:0/6:0:0:0/block/sdb/sdb1";

    /// 7200 turns per minute, no zones.
    const PLAIN: &[u8] = &[0, 0xB1, 0, 60, 0x1C, 0x20, 0, 2, 0, 0];

    #[test]
    fn only_a_plain_disk_on_a_sata_port_counts_as_a_hard_disk() {
        let with = |change: &dyn Fn(&mut DiskFacts<'static>)| {
            let mut facts = DiskFacts {
                place: Path::new(SATA),
                rotational: "1\n",
                zoned: "none\n",
                discard: "0\n",
                characteristics: PLAIN,
            };
            change(&mut facts);
            facts.is_plain_hard_disk()
        };
        assert!(with(&|_| {}));
        assert!(!with(&|f| f.place = Path::new(USB)));
        assert!(!with(
            &|f| f.place = Path::new("/sys/devices/virtual/block/dm-0")
        ));
        assert!(!with(&|f| f.rotational = "0\n"));
        assert!(!with(&|f| f.rotational = ""));
        // Shingled disks.
        assert!(!with(&|f| f.zoned = "host-aware\n"));
        assert!(!with(&|f| f.zoned = ""));
        assert!(!with(&|f| f.discard = "2147450880\n"));
        assert!(!with(&|f| f.discard = ""));
        assert!(!with(
            &|f| f.characteristics = &[0, 0xB1, 0, 60, 0x1C, 0x20, 0, 2, 0x20, 0]
        ));
        // Flash; no speed; no answer; half an answer; another page.
        assert!(!with(
            &|f| f.characteristics = &[0, 0xB1, 0, 60, 0, 1, 0, 0, 0, 0]
        ));
        assert!(!with(
            &|f| f.characteristics = &[0, 0xB1, 0, 60, 0, 0, 0, 0, 0, 0]
        ));
        assert!(!with(&|f| f.characteristics = &[]));
        assert!(!with(&|f| f.characteristics = &[0, 0xB1, 0, 60, 0x1C, 0x20]));
        assert!(!with(
            &|f| f.characteristics = &[0, 0xB0, 0, 60, 0x1C, 0x20, 0, 2, 0, 0]
        ));
    }

    #[test]
    fn the_mount_is_also_known_without_statx() {
        assert_eq!(mount_id_in("pos:\t0\nflags:\t02\nmnt_id:\t28\n"), Some(28));
        assert_eq!(mount_id_in("pos:\t0\nflags:\t02\n"), None);
        assert_eq!(mount_id_in("mnt_id:\tx\n"), None);

        let from_proc = |path: &str| mount_id_from_proc(rustix::fs::CWD, OsStr::new(path));
        assert!(from_proc("/").is_some());
        assert_ne!(from_proc("/"), from_proc("/proc"));
        assert_eq!(from_proc("/no such thing"), None);
        let root = File::open("/").unwrap();
        assert_eq!(mount_id_from_proc(&root, OsStr::new("")), from_proc("/"));
        // Both ways agree.
        let either = mount_id(rustix::fs::CWD, OsStr::new("/proc"));
        assert_eq!(either, from_proc("/proc"));
    }
}
