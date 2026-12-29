//! Linux.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io;
use std::os::fd::AsFd;
use std::path::Path;

use rustix::fs::{AtFlags, IFlags, StatxFlags};
use rustix::io::Errno;

use crate::report::{Obstacle, Remains};

pub(super) const TREES: &[&str] = &[
    "/bin", "/sbin", "/lib", "/lib32", "/lib64", "/libx32", "/usr", "/etc", "/boot", "/efi",
    "/dev", "/proc", "/sys", "/run", "/var", "/opt", "/snap", "/nix", "/gnu", "/ostree",
    "/sysroot",
];
pub(super) const ITSELF: &[&str] = &[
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

/// Attributes like "immutable" can only be read from an open file; opening
/// such a file for writing fails, which is reported then.
pub(super) fn flags(_stat: &rustix::fs::Stat) -> (Option<Obstacle>, bool) {
    (None, false)
}

/// Tells a bind mount from an ordinary folder. Zero on kernels before 5.8.
pub(super) fn mount_id(at: impl AsFd, name: &OsStr) -> u64 {
    let flags = AtFlags::SYMLINK_NOFOLLOW | AtFlags::EMPTY_PATH;
    rustix::fs::statx(at, name, flags, StatxFlags::MNT_ID).map_or(0, |stat| {
        if stat.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
            0
        } else {
            stat.stx_mnt_id
        }
    })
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
    let rotational = [Some(place.as_path()), place.parent()]
        .into_iter()
        .flatten()
        .find_map(|disk| fs::read_to_string(disk.join("queue/rotational")).ok());
    let virtual_machine = fs::read_to_string("/proc/cpuinfo").map_or(true, |cpu| {
        cpu.contains("hypervisor") || !cpu.contains("flags")
    });
    is_hard_disk(&place, rotational.as_deref(), virtual_machine)
}

/// The kernel's "rotational" flag alone is not enough: USB sticks, virtual
/// disks and mapped devices set it too. Only a disk on a SATA port of a real
/// computer counts.
fn is_hard_disk(place: &Path, rotational: Option<&str>, virtual_machine: bool) -> bool {
    let on_port = |start: &str| {
        place.components().any(|part| {
            part.as_os_str()
                .to_str()
                .and_then(|name| name.strip_prefix(start))
                .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
        })
    };
    rotational.map(str::trim) == Some("1") && !virtual_machine && on_port("ata") && !on_port("usb")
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

    #[test]
    fn only_a_disk_on_a_sata_port_counts_as_a_hard_disk() {
        let sata = Path::new(
            "/sys/devices/pci0000:00/0000:00:17.0/ata3/host2/target2:0:0/2:0:0:0/block/sda/sda1",
        );
        let usb = Path::new(
            "/sys/devices/pci0000:00/0000:00:14.0/usb2/2-1/2-1:1.0/host6/target6:0:0/6:0:0:0/block/sdb/sdb1",
        );
        let mapped = Path::new("/sys/devices/virtual/block/dm-0");
        assert!(is_hard_disk(sata, Some("1\n"), false));
        assert!(!is_hard_disk(sata, Some("0\n"), false));
        assert!(!is_hard_disk(sata, None, false));
        assert!(!is_hard_disk(sata, Some("1\n"), true));
        assert!(!is_hard_disk(usb, Some("1\n"), false));
        assert!(!is_hard_disk(mapped, Some("1\n"), false));
    }
}
