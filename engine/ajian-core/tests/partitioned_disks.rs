//! Whole disks with a partition table, built in memory.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use std::collections::BTreeSet;
use std::fs;
use std::time::{Duration, Instant};

use ajian_core::restore::restore;
use ajian_core::{Flow, Namer, ScanOptions, ScanSummary, scan};
use ajian_io::{MemSource, ReadAt};
use ajian_model::{FoundItem, Origin, State};

const SECTOR: usize = 512;
const CLUSTERS: usize = 4200;
const FAT_SECTORS: usize = 17;
const ROOT_ENTRIES: usize = 64;
const ROOT: usize = (1 + 2 * FAT_SECTORS) * SECTOR;
const DATA: usize = ROOT + ROOT_ENTRIES * 32;
const VOLUME_SECTORS: usize = DATA / SECTOR + CLUSTERS;
/// Where the partitions of the test disks start, in sectors.
const FIRST: usize = 64;
const SECOND: usize = FIRST + VOLUME_SECTORS + 64;
const DISK_SECTORS: usize = SECOND + VOLUME_SECTORS + 64;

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

/// A real PNG of `side` by `side` grey pixels, different for every `seed`.
fn png(side: u32, seed: u32) -> Vec<u8> {
    let chunk = |kind: &[u8; 4], data: &[u8]| {
        let mut checked = kind.to_vec();
        checked.extend_from_slice(data);
        let mut out = (data.len() as u32).to_be_bytes().to_vec();
        out.extend_from_slice(&checked);
        out.extend_from_slice(&crc32(&checked).to_be_bytes());
        out
    };
    let mut raw = Vec::new();
    for row in 0..side {
        raw.push(0);
        raw.extend((0..side).map(|x| (x * 7 + row * 13 + seed) as u8));
    }
    let (mut a, mut b) = (1u32, 0u32);
    for byte in &raw {
        a = (a + u32::from(*byte)) % 65521;
        b = (b + a) % 65521;
    }
    let mut zlib = vec![0x78, 0x01, 0x01];
    zlib.extend_from_slice(&(raw.len() as u16).to_le_bytes());
    zlib.extend_from_slice(&(!(raw.len() as u16)).to_le_bytes());
    zlib.extend_from_slice(&raw);
    zlib.extend_from_slice(&(b << 16 | a).to_be_bytes());
    let mut header = side.to_be_bytes().to_vec();
    header.extend_from_slice(&side.to_be_bytes());
    header.extend_from_slice(&[8, 0, 0, 0, 0]);
    let mut file = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    file.extend(chunk(b"IHDR", &header));
    file.extend(chunk(b"IDAT", &zlib));
    file.extend(chunk(b"IEND", &[]));
    file
}

/// What one volume holds, all of it PNG files.
struct Files {
    /// `KEPT.PNG`, still there.
    kept: Vec<u8>,
    /// `GONE.PNG`, deleted.
    gone: Vec<u8>,
    /// In free space, in no directory.
    lost: Vec<u8>,
}

fn files(seed: u32) -> Files {
    Files {
        kept: png(24, seed),
        gone: png(40, seed),
        lost: png(60, seed),
    }
}

/// A FAT16 volume with one sector per cluster that holds `files`.
fn fat16(files: &Files) -> Vec<u8> {
    let mut img = vec![0u8; VOLUME_SECTORS * SECTOR];
    img[..3].copy_from_slice(&[0xEB, 0x3C, 0x90]);
    img[3..11].copy_from_slice(b"MSDOS5.0");
    img[11..13].copy_from_slice(&(SECTOR as u16).to_le_bytes());
    img[13] = 1;
    img[14] = 1;
    img[16] = 2;
    img[17] = ROOT_ENTRIES as u8;
    img[19..21].copy_from_slice(&(VOLUME_SECTORS as u16).to_le_bytes());
    img[21] = 0xF8;
    img[22] = FAT_SECTORS as u8;
    img[38] = 0x29;
    img[43..54].copy_from_slice(b"NO NAME    ");
    img[54..62].copy_from_slice(b"FAT16   ");
    img[510..512].copy_from_slice(&[0x55, 0xAA]);
    let mut fat = vec![0u16; CLUSTERS + 2];
    fat[0] = 0xFFF8;
    fat[1] = 0xFFFF;
    let mut next = 2usize;
    for (slot, (data, name)) in [
        (&files.kept, Some(b"KEPT    PNG")),
        (&files.gone, Some(b"\xE5ONE    PNG")),
        (&files.lost, None),
    ]
    .into_iter()
    .enumerate()
    {
        let at = DATA + (next - 2) * SECTOR;
        img[at..at + data.len()].copy_from_slice(data);
        let count = data.len().div_ceil(SECTOR);
        if let Some(name) = name {
            let entry = &mut img[ROOT + slot * 32..ROOT + (slot + 1) * 32];
            entry[..11].copy_from_slice(name);
            entry[11] = 0x20;
            entry[24..26].copy_from_slice(&0x585Du16.to_le_bytes());
            entry[26..28].copy_from_slice(&(next as u16).to_le_bytes());
            entry[28..32].copy_from_slice(&(data.len() as u32).to_le_bytes());
            if name[0] != 0xE5 {
                for (cluster, link) in fat.iter_mut().enumerate().skip(next).take(count) {
                    *link = (cluster + 1) as u16;
                }
                fat[next + count - 1] = 0xFFFF;
            }
        }
        // A free cluster between the files keeps them apart.
        next += count + 1;
    }
    for copy in 0..2 {
        let at = (1 + copy * FAT_SECTORS) * SECTOR;
        for (i, value) in fat.iter().enumerate() {
            img[at + i * 2..at + i * 2 + 2].copy_from_slice(&value.to_le_bytes());
        }
    }
    img
}

/// A disk with a volume at [`FIRST`] and one at [`SECOND`], and no table.
fn disk() -> Vec<u8> {
    let mut disk = vec![0u8; DISK_SECTORS * SECTOR];
    for (start, seed) in [(FIRST, 1), (SECOND, 2)] {
        let volume = fat16(&files(seed));
        disk[start * SECTOR..start * SECTOR + volume.len()].copy_from_slice(&volume);
    }
    disk
}

/// Writes a table sector: type, first sector, sector count.
fn put_table(disk: &mut [u8], lba: usize, slots: &[(u8, usize, usize)]) {
    let sector = &mut disk[lba * SECTOR..(lba + 1) * SECTOR];
    for (i, (kind, start, sectors)) in slots.iter().enumerate() {
        let entry = &mut sector[446 + i * 16..462 + i * 16];
        entry[4] = *kind;
        entry[8..12].copy_from_slice(&(*start as u32).to_le_bytes());
        entry[12..16].copy_from_slice(&(*sectors as u32).to_le_bytes());
    }
    sector[510..512].copy_from_slice(&[0x55, 0xAA]);
}

const BASIC_DATA: [u8; 16] = [
    0xA2, 0xA0, 0xD0, 0xEB, 0xE5, 0xB9, 0x33, 0x44, 0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7,
];
const EFI: [u8; 16] = [
    0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B,
];

/// Writes a GPT whose entry array starts at sector `array`, behind a
/// protective MBR. There is no backup copy.
fn put_gpt(disk: &mut [u8], array: usize, slots: &[([u8; 16], usize, usize)]) {
    put_table(disk, 0, &[(0xEE, 1, DISK_SECTORS - 1)]);
    let mut entries = vec![0u8; slots.len() * 128];
    for (entry, (kind, start, sectors)) in entries.chunks_exact_mut(128).zip(slots) {
        entry[..16].copy_from_slice(kind);
        entry[32..40].copy_from_slice(&(*start as u64).to_le_bytes());
        entry[40..48].copy_from_slice(&((start + sectors - 1) as u64).to_le_bytes());
    }
    disk[array * SECTOR..array * SECTOR + entries.len()].copy_from_slice(&entries);
    let header = &mut disk[SECTOR..SECTOR + 92];
    header.fill(0);
    header[..8].copy_from_slice(b"EFI PART");
    header[12] = 92;
    header[24] = 1;
    header[72..80].copy_from_slice(&(array as u64).to_le_bytes());
    header[80..84].copy_from_slice(&(slots.len() as u32).to_le_bytes());
    header[84] = 128;
    header[88..92].copy_from_slice(&crc32(&entries).to_le_bytes());
    let crc = crc32(header);
    header[16..20].copy_from_slice(&crc.to_le_bytes());
}

fn mbr_disk() -> Vec<u8> {
    let mut disk = disk();
    put_table(
        &mut disk,
        0,
        &[(6, FIRST, VOLUME_SECTORS), (6, SECOND, VOLUME_SECTORS)],
    );
    disk
}

fn gpt_disk() -> Vec<u8> {
    let mut disk = disk();
    put_gpt(
        &mut disk,
        2,
        &[
            (BASIC_DATA, FIRST, VOLUME_SECTORS),
            (BASIC_DATA, SECOND, VOLUME_SECTORS),
        ],
    );
    disk
}

/// Both volumes are logical partitions of an extended one.
fn extended_disk() -> Vec<u8> {
    let mut disk = disk();
    let extended = FIRST - 1;
    put_table(&mut disk, 0, &[(5, extended, DISK_SECTORS - extended)]);
    let link = SECOND - 1;
    put_table(
        &mut disk,
        extended,
        &[
            (6, 1, VOLUME_SECTORS),
            (5, link - extended, VOLUME_SECTORS + 1),
        ],
    );
    put_table(&mut disk, link, &[(6, 1, VOLUME_SECTORS)]);
    disk
}

fn run(disk: &[u8], deep: bool) -> (MemSource, Vec<FoundItem>, ScanSummary) {
    let source = MemSource::new(disk.to_vec());
    let mut items = Vec::new();
    let mut last = 0;
    let summary = scan(
        &source,
        ScanOptions { deep },
        &mut |progress| {
            assert!(progress.scanned >= last, "progress went back");
            assert!(progress.scanned <= progress.total);
            last = progress.scanned;
            Flow::Continue
        },
        &mut |item| items.push(item),
    )
    .unwrap();
    assert_eq!(summary.items, items.len() as u64);
    (source, items, summary)
}

fn bytes(source: &MemSource, item: &FoundItem) -> Vec<u8> {
    let mut out = Vec::new();
    for extent in &item.extents {
        let mut part = vec![0u8; extent.len as usize];
        source.read_exact_at(extent.offset, &mut part).unwrap();
        out.extend(part);
    }
    out.truncate(item.size as usize);
    out
}

/// The one item whose data is `data`.
fn one<'a>(source: &MemSource, items: &'a [FoundItem], data: &[u8]) -> &'a FoundItem {
    let mut same = items.iter().filter(|item| {
        item.size == data.len() as u64
            && item
                .extents
                .iter()
                .all(|e| e.end().unwrap() <= source.size())
            && bytes(source, item) == data
    });
    let found = same.next().expect("a file is missing");
    assert!(same.next().is_none(), "a file was found twice");
    found
}

fn name(item: &FoundItem) -> Option<&str> {
    item.name.as_ref().map(|name| name.value.as_str())
}

fn folder(item: &FoundItem) -> Option<&str> {
    item.folder.as_ref().map(|folder| folder.value.as_str())
}

#[test]
fn every_kind_of_table_leads_to_the_files_of_both_volumes() {
    for (table, disk) in [
        ("MBR", mbr_disk()),
        ("GPT", gpt_disk()),
        ("extended", extended_disk()),
    ] {
        for deep in [false, true] {
            let (source, items, summary) = run(&disk, deep);
            assert_eq!(summary.volumes.len(), 2, "{table}");
            assert_eq!(summary.unsearched, 0, "{table}");
            for (volume, seed) in [("Volume 1", 1), ("Volume 2", 2)] {
                let files = files(seed);
                let kept = one(&source, &items, &files.kept);
                assert_eq!(kept.state, State::Existing, "{table}, deep {deep}");
                assert_eq!(name(kept), Some("KEPT.PNG"));
                assert_eq!(folder(kept), Some(volume));
                let gone = one(&source, &items, &files.gone);
                assert_eq!(gone.state, State::Deleted);
                assert_eq!(gone.origin, Origin::Filesystem);
                assert_eq!(folder(gone), Some(volume));
                if deep {
                    let lost = one(&source, &items, &files.lost);
                    assert_eq!(lost.origin, Origin::Carved);
                    assert_eq!(name(lost), None);
                }
            }
            let expected = if deep { 6 } else { 4 };
            assert_eq!(items.len(), expected, "{table}, deep {deep}: {items:?}");
        }
    }
}

#[test]
fn files_of_the_second_partition_restore_byte_for_byte() {
    let (source, items, _) = run(&mbr_disk(), true);
    let dir = std::env::temp_dir().join(format!("ajian-parts-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let mut namer = Namer::new();
    let mut paths = BTreeSet::new();
    for item in &items {
        let path = namer.path_for(item);
        restore(&source, item, &dir.join(&path)).unwrap();
        paths.insert(path.to_string_lossy().replace('\\', "/"));
    }
    // Two files of the same name stay apart.
    assert!(paths.contains("Volume 1/KEPT.PNG"), "{paths:?}");
    let second = fs::read(dir.join("Volume 2").join("KEPT.PNG")).unwrap();
    assert_eq!(second, files(2).kept);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn one_volume_needs_no_folder_of_its_own() {
    // On a card without a table, on one with a single partition, and next
    // to the boot partition of a GPT disk.
    let plain = fat16(&files(1));
    let mut single = disk();
    put_table(&mut single, 0, &[(6, FIRST, VOLUME_SECTORS)]);
    let mut booted = disk();
    put_gpt(
        &mut booted,
        2,
        &[
            (EFI, FIRST, VOLUME_SECTORS),
            (BASIC_DATA, SECOND, VOLUME_SECTORS),
        ],
    );
    for (disk, seed) in [(plain, 1), (single, 1), (booted, 2)] {
        let (source, items, _) = run(&disk, false);
        let kept = one(&source, &items, &files(seed).kept);
        assert_eq!(folder(kept), Some(""));
    }
}

#[test]
fn an_unknown_partition_is_searched_deep_and_mentioned_otherwise() {
    let mut disk = mbr_disk();
    // The second filesystem is one Ajian does not know.
    disk[SECOND * SECTOR..(SECOND + 1) * SECTOR].fill(0);
    let (_, items, summary) = run(&disk, false);
    assert_eq!(summary.volumes.len(), 1);
    assert_eq!(items.len(), 2);
    assert!(summary.unsearched >= (VOLUME_SECTORS * SECTOR) as u64);

    let (source, items, summary) = run(&disk, true);
    assert_eq!(summary.unsearched, 0);
    let files = files(2);
    for data in [&files.kept, &files.gone, &files.lost] {
        assert_eq!(one(&source, &items, data).origin, Origin::Carved);
    }
}

#[test]
fn a_disk_without_any_known_filesystem_says_it_was_not_searched() {
    let disk = vec![0u8; 1 << 20];
    let (_, items, summary) = run(&disk, false);
    assert!(items.is_empty() && summary.volumes.is_empty());
    assert_eq!(summary.unsearched, 1 << 20);
    let (_, _, summary) = run(&disk, true);
    assert_eq!(summary.unsearched, 0);
    assert_eq!(summary.deep.unwrap().bytes_scanned, 1 << 20);
}

#[test]
fn a_gpt_with_both_copies_damaged_falls_back_to_a_deep_scan() {
    let mut disk = gpt_disk();
    disk[2 * SECTOR + 40] ^= 1;
    let (source, items, summary) = run(&disk, true);
    assert!(summary.volumes.is_empty());
    for seed in [1, 2] {
        let files = files(seed);
        for data in [&files.kept, &files.gone, &files.lost] {
            one(&source, &items, data);
        }
    }
    let (_, _, summary) = run(&disk, false);
    assert_eq!(summary.unsearched, disk.len() as u64);
}

#[test]
fn overlapping_partitions_report_no_file_twice() {
    let mut disk = disk();
    let rest = DISK_SECTORS - FIRST;
    put_table(
        &mut disk,
        0,
        &[
            // The same volume twice, reaching over the second one.
            (6, FIRST, rest),
            (6, FIRST, VOLUME_SECTORS),
            (6, SECOND, VOLUME_SECTORS),
            // Out of the disk altogether.
            (6, DISK_SECTORS + 5, VOLUME_SECTORS),
        ],
    );
    let (source, items, summary) = run(&disk, true);
    assert_eq!(summary.volumes.len(), 2);
    for seed in [1, 2] {
        let files = files(seed);
        for data in [&files.kept, &files.gone, &files.lost] {
            one(&source, &items, data);
        }
    }
    assert_eq!(items.len(), 6);
}

#[test]
fn a_loop_of_logical_partitions_ends() {
    let mut disk = extended_disk();
    let extended = FIRST - 1;
    let link = SECOND - 1;
    // The second link points back to itself.
    put_table(
        &mut disk,
        link,
        &[
            (6, 1, VOLUME_SECTORS),
            (5, link - extended, VOLUME_SECTORS + 1),
        ],
    );
    let (_, items, summary) = run(&disk, true);
    assert_eq!(summary.volumes.len(), 2);
    assert_eq!(items.len(), 6);
}

#[test]
fn thousands_of_partitions_over_each_other_stay_bounded() {
    let mut disk = disk();
    // The largest array that is read: 8192 entries, each the size of the one
    // real volume and most of them lying over it.
    let array = DISK_SECTORS;
    disk.resize(disk.len() + (1 << 20), 0);
    let mut slots = vec![(BASIC_DATA, FIRST, VOLUME_SECTORS)];
    slots.extend((1..8192).map(|i| (BASIC_DATA, FIRST + i % 4000, VOLUME_SECTORS)));
    put_gpt(&mut disk, array, &slots);
    let started = Instant::now();
    let (source, items, summary) = run(&disk, true);
    assert!(started.elapsed() < Duration::from_secs(60));
    assert_eq!(summary.volumes.len(), 1);
    one(&source, &items, &files(1).kept);
    let stats = summary.deep.unwrap();
    assert!(stats.bytes_scanned <= disk.len() as u64);
}

#[test]
fn a_file_does_not_go_on_in_the_next_partition() {
    // A picture whose second half lies behind the end of its partition.
    let whole = png(100, 9);
    let mut disk = vec![0u8; DISK_SECTORS * SECTOR];
    let second = fat16(&files(2));
    disk[SECOND * SECTOR..SECOND * SECTOR + second.len()].copy_from_slice(&second);
    put_table(&mut disk, 0, &[(6, SECOND, VOLUME_SECTORS)]);
    let start = (SECOND - 4) * SECTOR;
    disk[start..start + 4 * SECTOR].copy_from_slice(&whole[..4 * SECTOR]);
    let (_, items, _) = run(&disk, true);
    for item in &items {
        let first = item.extents[0].offset;
        let border = (SECOND * SECTOR) as u64;
        for extent in &item.extents {
            assert_eq!(first < border, extent.offset < border);
            assert!(first >= border || extent.end().unwrap() <= border);
        }
    }
}

#[test]
fn damaged_tables_never_lead_outside_the_disk() {
    let mut random = 0x9E37_79B9u32;
    let mut next = move || {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        random as usize
    };
    let extended = (FIRST - 1) * SECTOR;
    for (disk, tables) in [
        (mbr_disk(), vec![446]),
        (extended_disk(), vec![446, extended + 446]),
    ] {
        for _ in 0..40 {
            let mut disk = disk.clone();
            for _ in 0..1 + next() % 6 {
                let table = tables[next() % tables.len()];
                disk[table + next() % 64] = next() as u8;
            }
            let (source, items, _) = run(&disk, next() % 4 == 0);
            for extent in items.iter().flat_map(|item| &item.extents) {
                assert!(extent.end().unwrap() <= source.size(), "{extent:?}");
            }
        }
    }
}

#[test]
fn stopping_ends_every_part_of_the_scan() {
    let source = MemSource::new(mbr_disk());
    let mut calls = 0;
    let summary = scan(
        &source,
        ScanOptions { deep: true },
        &mut |_| {
            calls += 1;
            Flow::Stop
        },
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(calls, 1);
    assert!(summary.deep.unwrap().stopped);
}
