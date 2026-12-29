//! MBR and GPT disks built in memory.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use ajian_io::{MemSource, ReadAt};
use ajian_part::{Error, Partition, PartitionKind, mbr_with_large_sectors, partitions};

const BASIC_DATA: [u8; 16] = [
    0xA2, 0xA0, 0xD0, 0xEB, 0xE5, 0xB9, 0x33, 0x44, 0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7,
];
const EFI_SYSTEM: [u8; 16] = [
    0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B,
];
const LINUX: [u8; 16] = [
    0xAF, 0x3D, 0xC6, 0x0F, 0x83, 0x84, 0x72, 0x47, 0x8E, 0x79, 0x3D, 0x69, 0xD8, 0x47, 0x7D, 0xE4,
];

/// An MBR entry: type, first sector, sector count.
type Slot = (u8, u32, u32);

/// Writes a partition table sector with `slots` at sector `lba`.
fn put_table(disk: &mut [u8], lba: usize, slots: &[Slot]) {
    let sector = &mut disk[lba * 512..(lba + 1) * 512];
    for (i, (kind, start, sectors)) in slots.iter().enumerate() {
        let entry = &mut sector[446 + i * 16..462 + i * 16];
        entry[0] = if i == 0 { 0x80 } else { 0 };
        entry[4] = *kind;
        entry[8..12].copy_from_slice(&start.to_le_bytes());
        entry[12..16].copy_from_slice(&sectors.to_le_bytes());
    }
    sector[510] = 0x55;
    sector[511] = 0xAA;
}

fn list(disk: &[u8]) -> Vec<Partition> {
    let source = MemSource::new(disk.to_vec());
    let found = partitions(&source).unwrap();
    assert_inside(&found, source.size());
    found
}

fn assert_inside(found: &[Partition], size: u64) {
    for part in found {
        assert!(part.len > 0, "{part:?}");
        assert!(part.offset + part.len <= size, "{part:?} leaves the source");
    }
}

fn part(offset: u64, len: u64, kind: PartitionKind) -> Partition {
    Partition {
        offset,
        len,
        kind,
        name: None,
    }
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 * (crc & 1));
        }
    }
    !crc
}

/// A GPT entry: type, first and last sector, name.
type GptSlot<'a> = ([u8; 16], u64, u64, &'a str);

const GPT_ENTRIES: usize = 128;
const GPT_ENTRY_SIZE: usize = 128;

/// Where the pieces of a GPT are on a disk of `sectors` sectors.
struct GptLayout {
    sector: usize,
    array_sectors: usize,
    last: usize,
}

impl GptLayout {
    fn new(disk: &[u8], sector: usize) -> Self {
        Self {
            sector,
            array_sectors: (GPT_ENTRIES * GPT_ENTRY_SIZE).div_ceil(sector),
            last: disk.len() / sector - 1,
        }
    }

    fn primary_array(&self) -> usize {
        2 * self.sector
    }

    fn backup_array(&self) -> usize {
        (self.last - self.array_sectors) * self.sector
    }

    fn backup_header(&self) -> usize {
        self.last * self.sector
    }
}

/// Writes one header for the entry array at sector `array_lba`.
fn put_gpt_header(disk: &mut [u8], sector: usize, lba: usize, other: usize, array_lba: usize) {
    let array_at = array_lba * sector;
    let array_crc = crc32(&disk[array_at..array_at + GPT_ENTRIES * GPT_ENTRY_SIZE]);
    let header = &mut disk[lba * sector..lba * sector + 92];
    header.fill(0);
    header[..8].copy_from_slice(b"EFI PART");
    header[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
    header[12..16].copy_from_slice(&92u32.to_le_bytes());
    header[24..32].copy_from_slice(&(lba as u64).to_le_bytes());
    header[32..40].copy_from_slice(&(other as u64).to_le_bytes());
    header[72..80].copy_from_slice(&(array_lba as u64).to_le_bytes());
    header[80..84].copy_from_slice(&(GPT_ENTRIES as u32).to_le_bytes());
    header[84..88].copy_from_slice(&(GPT_ENTRY_SIZE as u32).to_le_bytes());
    header[88..92].copy_from_slice(&array_crc.to_le_bytes());
    let crc = crc32(header);
    header[16..20].copy_from_slice(&crc.to_le_bytes());
}

/// Recomputes both headers after a test changed a field or an array.
fn seal_gpt(disk: &mut [u8], sector: usize) {
    let layout = GptLayout::new(disk, sector);
    put_gpt_header(disk, sector, 1, layout.last, 2);
    put_gpt_header(
        disk,
        sector,
        layout.last,
        1,
        layout.last - layout.array_sectors,
    );
}

/// A disk with a protective MBR and a GPT, primary and backup.
fn gpt_disk(sectors: usize, sector: usize, slots: &[GptSlot]) -> Vec<u8> {
    let mut disk = vec![0u8; sectors * sector];
    put_table(&mut disk, 0, &[(0xEE, 1, sectors as u32 - 1)]);
    let layout = GptLayout::new(&disk, sector);
    let mut array = vec![0u8; GPT_ENTRIES * GPT_ENTRY_SIZE];
    for (i, (kind, first, last, name)) in slots.iter().enumerate() {
        let entry = &mut array[i * GPT_ENTRY_SIZE..(i + 1) * GPT_ENTRY_SIZE];
        entry[..16].copy_from_slice(kind);
        entry[16] = i as u8 + 1;
        entry[32..40].copy_from_slice(&first.to_le_bytes());
        entry[40..48].copy_from_slice(&last.to_le_bytes());
        for (j, unit) in name.encode_utf16().enumerate() {
            entry[56 + j * 2..58 + j * 2].copy_from_slice(&unit.to_le_bytes());
        }
    }
    for at in [layout.primary_array(), layout.backup_array()] {
        disk[at..at + array.len()].copy_from_slice(&array);
    }
    seal_gpt(&mut disk, sector);
    disk
}

fn sample_gpt(sector: usize) -> (Vec<u8>, Vec<Partition>) {
    let disk = gpt_disk(
        4096,
        sector,
        &[
            (EFI_SYSTEM, 64, 163, "EFI system partition"),
            (BASIC_DATA, 200, 1999, "Kartu \u{1F4F7} foto"),
            (LINUX, 2000, 2999, ""),
            // 36 units: the name field is full and has no terminator.
            (
                BASIC_DATA,
                3000,
                3000,
                "123456789012345678901234567890123456",
            ),
        ],
    );
    let s = sector as u64;
    let named = |offset, len, kind, name: &str| Partition {
        offset,
        len,
        kind,
        name: (!name.is_empty()).then(|| name.to_owned()),
    };
    let expected = vec![
        named(
            64 * s,
            100 * s,
            PartitionKind::EfiSystem,
            "EFI system partition",
        ),
        named(
            200 * s,
            1800 * s,
            PartitionKind::BasicData,
            "Kartu \u{1F4F7} foto",
        ),
        named(2000 * s, 1000 * s, PartitionKind::Unknown, ""),
        named(
            3000 * s,
            s,
            PartitionKind::BasicData,
            "123456789012345678901234567890123456",
        ),
    ];
    (disk, expected)
}

#[test]
fn primary_mbr_partitions_are_listed_in_table_order() {
    let mut disk = vec![0u8; 10_000 * 512];
    put_table(
        &mut disk,
        0,
        &[
            (0x0C, 2048, 1000),
            (0x07, 4000, 2000),
            (0x83, 6000, 500),
            (0xEF, 7000, 100),
        ],
    );
    assert_eq!(
        list(&disk),
        [
            part(2048 * 512, 1000 * 512, PartitionKind::Fat),
            part(4000 * 512, 2000 * 512, PartitionKind::BasicData),
            part(6000 * 512, 500 * 512, PartitionKind::Unknown),
            part(7000 * 512, 100 * 512, PartitionKind::EfiSystem),
        ]
    );
}

#[test]
fn an_mbr_can_be_read_in_sectors_of_4096_bytes() {
    let mut disk = vec![0u8; 2000 * 4096];
    put_table(&mut disk, 0, &[(0x07, 256, 700), (0x05, 1000, 900)]);
    // The link lies at sector 1000 of 4096 bytes.
    put_table(&mut disk, 8000, &[(0x0B, 63, 500)]);
    let source = MemSource::new(disk.clone());
    assert_eq!(
        mbr_with_large_sectors(&source).unwrap(),
        [
            part(256 * 4096, 700 * 4096, PartitionKind::BasicData),
            part(1063 * 4096, 500 * 4096, PartitionKind::Fat),
        ]
    );
    // Not for a GPT, whose own header settles the sector size.
    let (gpt, _) = sample_gpt(4096);
    assert_eq!(mbr_with_large_sectors(&MemSource::new(gpt)).unwrap(), []);
}

#[test]
fn a_boot_sector_that_lost_its_jump_is_still_no_table() {
    for name in [b"EXFAT   ", b"NTFS    "] {
        let mut disk = vec![0u8; 100 * 512];
        put_table(&mut disk, 0, &[(0x07, 10, 50)]);
        disk[3..11].copy_from_slice(name);
        assert_eq!(list(&disk), []);
    }
}

#[test]
fn reserved_partitions_are_told_from_unknown_ones() {
    const RESERVED: [u8; 16] = [
        0x16, 0xE3, 0xC9, 0xE3, 0x5C, 0x0B, 0xB8, 0x4D, 0x81, 0x7D, 0xF9, 0x2D, 0xF0, 0x02, 0x15,
        0xAE,
    ];
    let slots = [
        (RESERVED, 64, 163, ""),
        (*b"Hah!IdontNeedEFI", 200, 299, ""),
        (LINUX, 300, 399, ""),
    ];
    let kinds: Vec<_> = list(&gpt_disk(4096, 512, &slots))
        .iter()
        .map(|p| p.kind)
        .collect();
    let (reserved, unknown) = (PartitionKind::Reserved, PartitionKind::Unknown);
    assert_eq!(kinds, [reserved, reserved, unknown]);
}

#[test]
fn logical_partitions_are_followed_through_the_extended_one() {
    let mut disk = vec![0u8; 20_000 * 512];
    put_table(&mut disk, 0, &[(0x06, 63, 1000), (0x0F, 2000, 15_000)]);
    // Three links. Logical starts count from the link, the next link from
    // the start of the extended partition.
    put_table(&mut disk, 2000, &[(0x0B, 63, 900), (0x05, 1000, 1000)]);
    put_table(&mut disk, 3000, &[(0x07, 1, 500), (0x05, 5000, 1000)]);
    put_table(&mut disk, 7000, &[(0x83, 10, 700)]);
    assert_eq!(
        list(&disk),
        [
            part(63 * 512, 1000 * 512, PartitionKind::Fat),
            part(2063 * 512, 900 * 512, PartitionKind::Fat),
            part(3001 * 512, 500 * 512, PartitionKind::BasicData),
            part(7010 * 512, 700 * 512, PartitionKind::Unknown),
        ]
    );
}

#[test]
fn a_looping_or_broken_logical_chain_ends() {
    let mut disk = vec![0u8; 20_000 * 512];
    put_table(&mut disk, 0, &[(0x05, 2000, 15_000)]);
    put_table(&mut disk, 2000, &[(0x0B, 63, 100), (0x05, 1000, 1000)]);
    // The second link points back to the first.
    put_table(&mut disk, 3000, &[(0x0B, 63, 100), (0x05, 0, 1000)]);
    assert_eq!(list(&disk).len(), 2);
    put_table(&mut disk, 3000, &[(0x0B, 63, 100), (0x05, 1000, 1000)]);
    assert_eq!(list(&disk).len(), 2, "a link that points to itself");

    // A chain longer than any real disk has is cut off.
    let mut disk = vec![0u8; 2000 * 512];
    put_table(&mut disk, 0, &[(0x05, 1, 1999)]);
    for link in 1..1000u32 {
        put_table(
            &mut disk,
            link as usize,
            &[(0x0B, 1000, 1), (0x05, link, 1)],
        );
    }
    assert_eq!(list(&disk).len(), 128);

    // A link without the signature, and one outside the disk.
    let mut disk = vec![0u8; 20_000 * 512];
    put_table(&mut disk, 0, &[(0x05, 2000, 15_000), (0x0F, 900_000, 5)]);
    put_table(&mut disk, 2000, &[(0x0B, 63, 100), (0x05, 1000, 1000)]);
    assert_eq!(
        list(&disk),
        [part(2063 * 512, 100 * 512, PartitionKind::Fat)]
    );
}

#[test]
fn partitions_are_kept_inside_the_source() {
    let mut disk = vec![0u8; 1000 * 512];
    put_table(
        &mut disk,
        0,
        &[
            // Runs past the end, starts past the end, covers the table
            // itself, and is as large as the fields allow.
            (0x0C, 100, 5000),
            (0x0C, 1000, 10),
            (0x0C, 0, 50),
            (0x07, u32::MAX, u32::MAX),
        ],
    );
    assert_eq!(
        list(&disk),
        [part(100 * 512, 900 * 512, PartitionKind::Fat)]
    );
    // The same table on a disk cut in the middle of a sector.
    disk.truncate(150 * 512 + 7);
    assert_eq!(
        list(&disk),
        [part(100 * 512, 50 * 512 + 7, PartitionKind::Fat)]
    );
}

#[test]
fn a_filesystem_without_a_table_gives_an_empty_list() {
    let mut fat = vec![0u8; 100 * 512];
    fat[..3].copy_from_slice(&[0xEB, 0x3C, 0x90]);
    fat[3..11].copy_from_slice(b"MSDOS5.0");
    fat[11..13].copy_from_slice(&512u16.to_le_bytes());
    fat[13] = 1;
    fat[14] = 1;
    fat[16] = 2;
    fat[21] = 0xF8;
    // Boot code that happens to look like a partition entry.
    put_table(&mut fat, 0, &[(0x0C, 10, 50)]);
    assert_eq!(list(&fat), []);

    for oem in [b"NTFS    ", b"EXFAT   "] {
        let mut disk = vec![0u8; 100 * 512];
        put_table(&mut disk, 0, &[(0x07, 10, 50)]);
        disk[..3].copy_from_slice(&[0xEB, 0x52, 0x90]);
        disk[3..11].copy_from_slice(oem);
        assert_eq!(list(&disk), []);
    }

    // A boot loader that starts with the same jump is still a table.
    let mut loader = vec![0u8; 100 * 512];
    put_table(&mut loader, 0, &[(0x0C, 10, 50)]);
    loader[..3].copy_from_slice(&[0xEB, 0x63, 0x90]);
    assert_eq!(list(&loader).len(), 1);
}

#[test]
fn sources_without_any_table_give_an_empty_list() {
    assert_eq!(list(&[]), []);
    assert_eq!(list(&[0xAA; 511]), []);
    assert_eq!(list(&vec![0u8; 512]), []);
    assert_eq!(list(&vec![0u8; 100 * 512]), []);
    // The signature alone, with nothing in the entries.
    let mut disk = vec![0u8; 100 * 512];
    put_table(&mut disk, 0, &[]);
    assert_eq!(list(&disk), []);
    // Status bytes no table has.
    put_table(&mut disk, 0, &[(0x0C, 10, 50)]);
    disk[446 + 16] = 0x33;
    assert_eq!(list(&disk), []);
    // No signature.
    put_table(&mut disk, 0, &[(0x0C, 10, 50)]);
    disk[510] = 0;
    assert_eq!(list(&disk), []);
}

#[test]
fn gpt_partitions_come_with_names_and_kinds() {
    for sector in [512, 4096] {
        let (disk, expected) = sample_gpt(sector);
        assert_eq!(list(&disk), expected, "sector size {sector}");
    }
}

#[test]
fn the_backup_gpt_is_used_when_the_primary_is_damaged() {
    for sector in [512, 4096] {
        let (disk, expected) = sample_gpt(sector);
        let layout = GptLayout::new(&disk, sector);

        // A flipped bit in the header.
        let mut damaged = disk.clone();
        damaged[sector + 40] ^= 1;
        assert_eq!(list(&damaged), expected);

        // A changed name in the primary array: its checksum no longer
        // matches, and the name comes from the backup.
        let mut damaged = disk.clone();
        damaged[layout.primary_array() + 56] = b'X';
        assert_eq!(list(&damaged), expected);

        // The first sectors wiped, table and header.
        let mut damaged = disk.clone();
        damaged[..3 * sector].fill(0);
        assert_eq!(list(&damaged), expected);

        // The primary names a backup that is not there; the last sector
        // still holds one.
        let mut damaged = disk.clone();
        damaged[layout.primary_array() + 56] = b'X';
        damaged[sector + 32..sector + 40].copy_from_slice(&77u64.to_le_bytes());
        let crc_at = sector + 16;
        damaged[crc_at..crc_at + 4].fill(0);
        let crc = crc32(&damaged[sector..sector + 92]);
        damaged[crc_at..crc_at + 4].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(list(&damaged), expected);
    }
}

#[test]
fn a_gpt_with_both_copies_damaged_is_an_error() {
    for sector in [512, 4096] {
        let (disk, _) = sample_gpt(sector);
        let layout = GptLayout::new(&disk, sector);
        let both = |change: &dyn Fn(&mut Vec<u8>, usize)| {
            let mut damaged = disk.clone();
            change(&mut damaged, sector);
            change(&mut damaged, layout.backup_header());
            let source = MemSource::new(damaged);
            partitions(&source)
        };
        // Bad header checksums.
        let result = both(&|disk, header| disk[header + 40] ^= 1);
        assert!(matches!(result, Err(Error::Corrupt(_))), "{result:?}");
        // Headers that are sound but point at arrays that are not.
        let result = both(&|disk, header| {
            let lba = u64::from_le_bytes(disk[header + 72..header + 80].try_into().unwrap());
            disk[lba as usize * sector + 60] ^= 1;
        });
        assert!(matches!(result, Err(Error::Corrupt(_))), "{result:?}");
    }
}

#[test]
fn a_hybrid_mbr_stands_in_for_a_damaged_gpt() {
    let (mut disk, _) = sample_gpt(512);
    let layout = GptLayout::new(&disk, 512);
    put_table(&mut disk, 0, &[(0xEE, 1, 199), (0x0C, 200, 1800)]);
    assert_eq!(list(&disk).len(), 4, "the GPT wins while it is sound");
    disk[512 + 40] ^= 1;
    disk[layout.backup_header() + 40] ^= 1;
    assert_eq!(
        list(&disk),
        [part(200 * 512, 1800 * 512, PartitionKind::Fat)]
    );
}

#[test]
fn hostile_gpt_fields_are_refused() {
    type Change = (&'static str, usize, Vec<u8>);
    let changes: Vec<Change> = vec![
        ("entry count", 80, u32::MAX.to_le_bytes().to_vec()),
        ("large entry count", 80, 100_000u32.to_le_bytes().to_vec()),
        ("zero entry size", 84, 0u32.to_le_bytes().to_vec()),
        ("small entry size", 84, 64u32.to_le_bytes().to_vec()),
        ("huge entry size", 84, u32::MAX.to_le_bytes().to_vec()),
        ("array past the end", 72, u64::MAX.to_le_bytes().to_vec()),
        ("array far away", 72, (1u64 << 40).to_le_bytes().to_vec()),
        ("short header", 12, 16u32.to_le_bytes().to_vec()),
        (
            "header larger than a sector",
            12,
            9999u32.to_le_bytes().to_vec(),
        ),
        ("wrong own address", 24, 5u64.to_le_bytes().to_vec()),
    ];
    for (what, at, bytes) in changes {
        let (mut disk, expected) = sample_gpt(512);
        let layout = GptLayout::new(&disk, 512);
        // Change the field in the primary and give it a valid checksum,
        // so that only the check of the field itself can refuse it.
        let patch = |disk: &mut [u8], header: usize| {
            disk[header + at..header + at + bytes.len()].copy_from_slice(&bytes);
            disk[header + 16..header + 20].fill(0);
            let len = 92.min(disk.len() - header);
            let crc = crc32(&disk[header..header + len]);
            disk[header + 16..header + 20].copy_from_slice(&crc.to_le_bytes());
        };
        patch(&mut disk, 512);
        assert_eq!(list(&disk), expected, "{what}: the backup is used");
        patch(&mut disk, layout.backup_header());
        let source = MemSource::new(disk);
        assert!(partitions(&source).is_err(), "{what}");
    }
}

#[test]
fn gpt_entries_are_kept_inside_the_source() {
    let mut disk = gpt_disk(
        4096,
        512,
        &[
            (BASIC_DATA, 3000, 900_000, "too long"),
            (BASIC_DATA, 900_000, 900_100, "outside"),
            (BASIC_DATA, 500, 400, "backwards"),
            (BASIC_DATA, u64::MAX, u64::MAX, "overflow"),
            (BASIC_DATA, 1, u64::MAX, "everything"),
            (BASIC_DATA, 0, 10, "from zero"),
        ],
    );
    seal_gpt(&mut disk, 512);
    let found = list(&disk);
    let names: Vec<&str> = found.iter().filter_map(|p| p.name.as_deref()).collect();
    assert_eq!(names, ["too long", "everything"]);
    assert_eq!(found[0].offset + found[0].len, 4096 * 512);
    assert_eq!((found[1].offset, found[1].len), (512, 4095 * 512));
}

#[test]
fn damaged_tables_never_panic_or_leave_the_source() {
    let mut mbr = vec![0u8; 20_000 * 512];
    put_table(&mut mbr, 0, &[(0x06, 63, 1000), (0x0F, 2000, 15_000)]);
    put_table(&mut mbr, 2000, &[(0x0B, 63, 900), (0x05, 1000, 1000)]);
    put_table(&mut mbr, 3000, &[(0x07, 1, 500)]);
    let (gpt, _) = sample_gpt(512);

    let mut state = 0x2545_F491u32;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state as usize
    };
    for round in 0..300 {
        let (base, tables): (&[u8], &[usize]) = if round % 2 == 0 {
            (&mbr, &[0, 2000, 3000])
        } else {
            (&gpt, &[0, 1, 2, 4095])
        };
        let mut disk = base.to_vec();
        for _ in 0..=round % 8 {
            let at = tables[next() % tables.len()] * 512 + next() % 512;
            disk[at] = next() as u8;
        }
        if round % 7 == 0 {
            disk.truncate(next() % disk.len());
        }
        let source = MemSource::new(disk);
        if let Ok(found) = partitions(&source) {
            assert_inside(&found, source.size());
        }
    }
}
