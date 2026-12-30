//! What Windows says about drives: which questions are asked, and how the
//! answers are read. Plain code, so that it is tested on every system.

/// The most digits a drive number has.
pub const MAX_DIGITS: usize = 4;

/// What every name of a whole drive starts with.
const PREFIX: &str = r"\\.\PhysicalDrive";

/// The name of the whole drive with the number `disk`.
#[must_use]
pub fn path_of(disk: u32) -> String {
    format!("{PREFIX}{disk}")
}

/// The number in the name of a whole drive, `\\.\PhysicalDriveN`; `None` for
/// any other path.
#[must_use]
pub fn number_in(path: &str) -> Option<u32> {
    let digits = path.strip_prefix(PREFIX)?;
    let plain = (1..=MAX_DIGITS).contains(&digits.len())
        && digits.bytes().all(|byte| byte.is_ascii_digit())
        && (digits.len() == 1 || !digits.starts_with('0'));
    if plain { digits.parse().ok() } else { None }
}

/// The questions a drive or volume is asked. Nothing else is ever sent to
/// one, and none of these changes anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Query {
    /// Which number the drive has: `IOCTL_STORAGE_GET_DEVICE_NUMBER`.
    Number,
    /// Its size and that of its sectors: `IOCTL_DISK_GET_DRIVE_GEOMETRY_EX`.
    Geometry,
    /// Its names and how it is connected: `IOCTL_STORAGE_QUERY_PROPERTY`.
    Description,
    /// Whether it has to move a head: the same, for another property.
    SeekPenalty,
    /// How often its card was changed: `IOCTL_STORAGE_CHECK_VERIFY2`.
    MediaCount,
    /// Which drives a volume lies on:
    /// `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS`.
    Extents,
}

impl Query {
    /// The control code.
    #[must_use]
    pub const fn code(self) -> u32 {
        match self {
            Self::Number => 0x002D_1080,
            Self::Geometry => 0x0007_00A0,
            Self::Description | Self::SeekPenalty => 0x002D_1400,
            Self::MediaCount => 0x002D_0800,
            Self::Extents => 0x0056_0000,
        }
    }

    /// What goes in with it: a `STORAGE_PROPERTY_QUERY`, or nothing.
    #[must_use]
    pub const fn input(self) -> &'static [u8] {
        match self {
            // StorageDeviceProperty and StorageDeviceSeekPenaltyProperty,
            // both as a PropertyStandardQuery.
            Self::Description => &[0; 12],
            Self::SeekPenalty => &[7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            Self::Number | Self::Geometry | Self::MediaCount | Self::Extents => &[],
        }
    }

    /// How much room the answer gets at first.
    #[must_use]
    pub const fn room(self) -> usize {
        match self {
            Self::MediaCount => 4,
            Self::Number | Self::SeekPenalty => 12,
            Self::Geometry => 256,
            Self::Description | Self::Extents => 1024,
        }
    }
}

fn u32_at(answer: &[u8], at: usize) -> Option<u32> {
    let bytes = answer.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

fn u64_at(answer: &[u8], at: usize) -> Option<u64> {
    let bytes = answer.get(at..at.checked_add(8)?)?;
    Some(u64::from_le_bytes(bytes.try_into().ok()?))
}

/// The drive's number in the answer to [`Query::Number`]; `None` when what
/// answered is not a drive.
#[must_use]
pub fn number(answer: &[u8]) -> Option<u32> {
    const FILE_DEVICE_DISK: u32 = 7;
    if u32_at(answer, 0)? != FILE_DEVICE_DISK {
        return None;
    }
    u32_at(answer, 4)
}

/// The size of a sector and of the drive, both in bytes, in the answer to
/// [`Query::Geometry`].
#[must_use]
pub fn geometry(answer: &[u8]) -> Option<(u32, u64)> {
    let (sector, size) = (u32_at(answer, 20)?, u64_at(answer, 24)?);
    (sector > 0 && size > 0).then_some((sector, size))
}

/// The count in the answer to [`Query::MediaCount`].
#[must_use]
pub fn media_count(answer: &[u8]) -> Option<u32> {
    u32_at(answer, 0)
}

/// The answer to [`Query::SeekPenalty`]: `true` for a spinning disk.
#[must_use]
pub fn seek_penalty(answer: &[u8]) -> Option<bool> {
    answer.get(8).map(|flag| *flag != 0)
}

/// The numbers of the drives in the answer to [`Query::Extents`], each once.
/// `None` when the answer does not hold as many as it says.
#[must_use]
pub fn extents(answer: &[u8]) -> Option<Vec<u32>> {
    let count = usize::try_from(u32_at(answer, 0)?).ok()?;
    let mut disks = Vec::new();
    for index in 0..count {
        // Behind the count and its padding, 24 bytes for each part.
        let disk = u32_at(answer, index.checked_mul(24)?.checked_add(8)?)?;
        if !disks.contains(&disk) {
            disks.push(disk);
        }
    }
    Some(disks)
}

/// `ERROR_MEDIA_CHANGED`.
pub const MEDIA_CHANGED: i32 = 1110;

/// Whether the error `code` of a read can mean a bad place on the drive. Some
/// readers say the same of a card that was pulled out, so this alone proves
/// nothing. What a drive says that sleeps, hangs or is busy is not here, such
/// as ERROR_NOT_READY (21) and ERROR_SEM_TIMEOUT (121).
#[must_use]
pub const fn is_bad_sector(code: i32) -> bool {
    // ERROR_CRC, ERROR_SECTOR_NOT_FOUND, ERROR_DEVICE_HARDWARE_ERROR,
    // ERROR_IO_DEVICE.
    matches!(code, 23 | 27 | 483 | 1117)
}

/// Whether the Windows error `code` says that the device behind a handle is
/// no longer the one that was opened: it does not exist any more, or its
/// card was changed or taken out.
#[must_use]
pub const fn is_disconnect(code: i32) -> bool {
    matches!(
        code,
        // ERROR_DEV_NOT_EXIST, ERROR_NO_SUCH_DEVICE,
        // ERROR_MEDIA_CHANGED, ERROR_NO_MEDIA_IN_DRIVE,
        // ERROR_DEVICE_NOT_CONNECTED, ERROR_DEVICE_REMOVED.
        55 | 433 | MEDIA_CHANGED | 1112 | 1167 | 1617
    )
}

/// How a drive is connected, as far as it matters here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bus {
    /// USB or `FireWire`: always outside the computer's own disks.
    External,
    /// An SD or MMC slot, which can also hold the computer's own memory.
    Card,
    /// Another connection to real hardware.
    Internal,
    /// A disk image, a pool of drives, a disk in the network, or unknown.
    Unclear,
}

impl Bus {
    fn from_number(number: u32) -> Self {
        // STORAGE_BUS_TYPE
        match number {
            4 | 7 => Self::External,
            12 | 13 => Self::Card,
            // SCSI, ATAPI, ATA, SSA, Fibre Channel, RAID, SAS, SATA, NVMe,
            // storage class memory, UFS.
            1..=3 | 5 | 6 | 8 | 10 | 11 | 17..=19 => Self::Internal,
            // Among them iSCSI, virtual, file backed and storage spaces.
            _ => Self::Unclear,
        }
    }
}

/// What a drive says about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Description {
    /// The maker's names, such as `SanDisk Ultra`. Empty when it has none.
    pub name: String,
    /// How it is connected.
    pub bus: Bus,
    /// Whether its card or disk can be taken out.
    pub removable: bool,
}

impl Description {
    /// Reads the answer to [`Query::Description`], a
    /// `STORAGE_DEVICE_DESCRIPTOR`. The names come from the drive, so they
    /// are only taken as far as they are printable.
    #[must_use]
    pub fn read(answer: &[u8]) -> Option<Self> {
        let text = |at: usize| {
            let start = usize::try_from(u32_at(answer, at)?).ok()?;
            // Zero says that there is none.
            let bytes = answer.get(start..).filter(|_| start > 0)?;
            let text: String = bytes
                .iter()
                .take_while(|byte| **byte != 0)
                .take(64)
                .filter(|byte| **byte == b' ' || byte.is_ascii_graphic())
                .map(|byte| char::from(*byte))
                .collect();
            Some(text.trim().to_owned())
        };
        let names = [text(12), text(16)];
        let names: Vec<String> = names
            .into_iter()
            .flatten()
            .filter(|name| !name.is_empty())
            .collect();
        Some(Self {
            name: names.join(" "),
            bus: Bus::from_number(u32_at(answer, 28)?),
            removable: *answer.get(10)? != 0,
        })
    }

    /// Whether this is a drive the app offers and the broker opens: one that
    /// is plugged in from outside. The memory soldered into small computers
    /// is an SD or MMC device too, but cannot be taken out.
    #[must_use]
    pub fn is_external(&self) -> bool {
        match self.bus {
            Bus::External => true,
            Bus::Card => self.removable,
            Bus::Internal | Bus::Unclear => false,
        }
    }
}

/// Whether a volume on the drives `volume` shares one with the drive
/// `source`. `None` when that cannot be said: `bus_of` does not know one of
/// them, or it is no real hardware, and what lies below it is not known.
#[must_use]
pub fn shares_drive(
    source: u32,
    volume: &[u32],
    bus_of: &dyn Fn(u32) -> Option<Bus>,
) -> Option<bool> {
    if volume.contains(&source) {
        return Some(true);
    }
    let known = |disk: &u32| bus_of(*disk).is_some_and(|bus| bus != Bus::Unclear);
    (!volume.is_empty() && volume.iter().all(known)).then_some(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `STORAGE_DEVICE_DESCRIPTOR` as Windows lays it out.
    fn descriptor(bus: u32, removable: bool, vendor: &str, product: &str) -> Vec<u8> {
        let mut out = vec![0u8; 36];
        out[10] = u8::from(removable);
        out[28..32].copy_from_slice(&bus.to_le_bytes());
        for (at, text) in [(12, vendor), (16, product)] {
            if !text.is_empty() {
                let start = u32::try_from(out.len()).unwrap();
                out[at..at + 4].copy_from_slice(&start.to_le_bytes());
                out.extend(text.as_bytes());
                out.push(0);
            }
        }
        out
    }

    /// A code that means both would write zeros for a drive that has gone.
    #[test]
    fn bad_sectors_are_told_from_drives_that_are_not_there() {
        for code in [23, 27, 483, 1117] {
            assert!(is_bad_sector(code) && !is_disconnect(code), "{code}");
        }
        // Not ready, busy, timed out, aborted, access denied, wrong disk,
        // failing for no reason given, and everything that says it has gone.
        for code in [
            21, 170, 121, 1460, 995, 5, 34, 31, 1, 6, 87, 2, 3, 55, 433, 1110, 1112, 1167, 1617,
        ] {
            assert!(!is_bad_sector(code), "{code}");
        }
    }

    #[test]
    fn only_whole_drives_have_a_number() {
        assert_eq!(number_in(r"\\.\PhysicalDrive0"), Some(0));
        assert_eq!(number_in(&path_of(12)), Some(12));
        for bad in [
            r"\\.\PhysicalDrive",
            r"\\.\PhysicalDrive12345",
            r"\\.\PhysicalDrive01",
            r"\\.\PhysicalDrive1\Partition1",
            r"\\.\PhysicalDrive1 ",
            r"\\.\PhysicalDrive-1",
            r"\\.\physicaldrive1",
            r"\\?\PhysicalDrive1",
            r"\\server\PhysicalDrive1",
            r"\\.\C:",
            r"C:\Windows\System32\config\SAM",
            "PhysicalDrive1",
            "",
        ] {
            assert_eq!(number_in(bad), None, "{bad}");
        }
    }

    #[test]
    fn no_question_needs_the_right_to_write() {
        for query in [
            Query::Number,
            Query::Geometry,
            Query::Description,
            Query::SeekPenalty,
            Query::MediaCount,
            Query::Extents,
        ] {
            // CTL_CODE keeps the rights a caller needs in bits 14 and 15:
            // zero is "any handle will do".
            assert_eq!(query.code() >> 14 & 3, 0, "{query:?}");
            assert!(query.room() >= 4);
        }
    }

    #[test]
    fn the_answers_are_read_as_windows_lays_them_out() {
        let words = |words: &[u32]| -> Vec<u8> {
            words.iter().flat_map(|word| word.to_le_bytes()).collect()
        };
        assert_eq!(number(&words(&[7, 3, 0])), Some(3));
        // A CD drive with the number 3.
        assert_eq!(number(&words(&[2, 3, 0])), None);
        assert_eq!(number(&words(&[7])), None);
        // Cylinders, media type, tracks, sectors, bytes per sector, size.
        let disk = words(&[1, 0, 12, 255, 63, 4096, 0x1000, 2]);
        assert_eq!(geometry(&disk), Some((4096, 0x2_0000_1000)));
        assert_eq!(geometry(&words(&[0; 8])), None);
        assert_eq!(geometry(&disk[..30]), None);
        assert_eq!(media_count(&words(&[9])), Some(9));
        assert_eq!(media_count(&[1, 2]), None);
        assert_eq!(seek_penalty(&words(&[12, 12, 1])), Some(true));
        assert_eq!(seek_penalty(&words(&[12, 12, 0])), Some(false));
        assert_eq!(seek_penalty(&words(&[12, 12])), None);
    }

    #[test]
    fn a_volume_across_drives_names_each_once() {
        let mut answer = vec![0u8; 8 + 3 * 24];
        answer[0] = 3;
        for (index, disk) in [2u8, 5, 2].into_iter().enumerate() {
            answer[8 + index * 24] = disk;
        }
        assert_eq!(extents(&answer), Some(vec![2, 5]));
        // Fewer than it says, and a count that would run past any end.
        assert_eq!(extents(&answer[..40]), None);
        assert_eq!(extents(&[0xFF; 32]), None);
        assert_eq!(extents(&[]), None);
    }

    #[test]
    fn a_description_is_read_and_its_names_are_cleaned() {
        let read = |bus, removable, vendor: &str, product: &str| {
            Description::read(&descriptor(bus, removable, vendor, product)).unwrap()
        };
        let stick = read(7, true, "SanDisk ", " Ultra\u{7} USB 3.0  ");
        assert_eq!(stick.name, "SanDisk Ultra USB 3.0");
        assert!(stick.is_external());
        assert_eq!(read(7, false, "", "").name, "");

        // A place for the name behind the end of the answer.
        let mut odd = descriptor(7, true, "", "X");
        odd[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(Description::read(&odd).unwrap().name, "");
        assert_eq!(Description::read(&odd[..20]), None);
        // No end, and far too long.
        let long = read(7, true, &"y".repeat(500), "");
        assert_eq!(long.name.len(), 64);
    }

    #[test]
    fn only_drives_from_outside_are_external() {
        let external = |bus, removable| {
            Description::read(&descriptor(bus, removable, "", ""))
                .unwrap()
                .is_external()
        };
        assert!(external(7, false) && external(7, true) && external(4, false));
        assert!(external(12, true) && external(13, true));
        // Memory soldered in, SATA, NVMe, disk images, storage spaces, iSCSI
        // and whatever comes next.
        for (bus, removable) in [
            (12, false),
            (13, false),
            (11, true),
            (17, false),
            (14, true),
            (15, true),
            (16, false),
            (9, false),
            (0, true),
            (99, true),
        ] {
            assert!(!external(bus, removable), "{bus}");
        }
    }

    #[test]
    fn a_destination_counts_as_elsewhere_only_when_every_drive_is_known() {
        let bus_of = |disk| match disk {
            0 => Some(Bus::Internal),
            1 | 2 => Some(Bus::External),
            3 => Some(Bus::Unclear),
            _ => None,
        };
        let shares = |volume: &[u32]| shares_drive(1, volume, &bus_of);
        assert_eq!(shares(&[1]), Some(true));
        // One of several drives is enough, also next to an unknown one.
        assert_eq!(shares(&[0, 1]), Some(true));
        assert_eq!(shares(&[9, 1]), Some(true));
        assert_eq!(shares(&[0]), Some(false));
        assert_eq!(shares(&[0, 2]), Some(false));
        assert_eq!(shares(&[3]), None);
        assert_eq!(shares(&[0, 3]), None);
        assert_eq!(shares(&[9]), None);
        assert_eq!(shares(&[]), None);
    }
}
