//! Disks laid out as real ones are: large clusters off the usual alignment,
//! sectors of 4096 bytes, volumes far into the disk, and space around the
//! filesystems.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

mod common;

use ajian_core::{Flow, ScanOptions, ScanSummary, scan};
use ajian_io::ReadAt;
use ajian_model::{FoundItem, Origin};
use common::*;

/// A disk that is zero except for a few parts.
struct Sparse {
    size: u64,
    parts: Vec<(u64, Vec<u8>)>,
}

impl Sparse {
    fn whole(disk: Vec<u8>) -> Self {
        Self {
            size: disk.len() as u64,
            parts: vec![(0, disk)],
        }
    }
}

impl ReadAt for Sparse {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> ajian_io::Result<usize> {
        let len = (buf.len() as u64).min(self.size.saturating_sub(offset));
        let buf = &mut buf[..len as usize];
        buf.fill(0);
        for (at, data) in &self.parts {
            let from = offset.max(*at);
            let to = (offset + len).min(at + data.len() as u64);
            if from < to {
                buf[(from - offset) as usize..(to - offset) as usize]
                    .copy_from_slice(&data[(from - at) as usize..(to - at) as usize]);
            }
        }
        Ok(buf.len())
    }

    fn size(&self) -> u64 {
        self.size
    }
}

fn run(source: &Sparse, deep: bool) -> (Vec<FoundItem>, ScanSummary) {
    let mut items = Vec::new();
    let summary = scan(
        source,
        ScanOptions { deep },
        &mut |_| Flow::Continue,
        &mut |item| items.push(item),
    )
    .unwrap();
    (items, summary)
}

/// The one item whose data is `data`.
fn one<'a>(source: &Sparse, items: &'a [FoundItem], data: &[u8]) -> &'a FoundItem {
    let mut same = items.iter().filter(|item| {
        let mut bytes = Vec::new();
        for extent in &item.extents {
            let mut part = vec![0u8; extent.len as usize];
            source.read_exact_at(extent.offset, &mut part).unwrap();
            bytes.extend(part);
        }
        item.size == data.len() as u64 && bytes.starts_with(data)
    });
    let found = same.next().expect("a file is missing");
    assert!(same.next().is_none(), "a file was found twice");
    found
}

/// The folder and the name of an item, `-` for one it does not have.
fn path(item: &FoundItem) -> (&str, &str) {
    (
        item.folder.as_ref().map_or("-", |folder| &folder.value),
        item.name.as_ref().map_or("-", |name| &name.value),
    )
}

fn put(disk: &mut [u8], sector: usize, data: &[u8]) {
    disk[sector * SECTOR..sector * SECTOR + data.len()].copy_from_slice(data);
}

#[test]
fn a_partition_larger_than_its_filesystem_is_searched_to_its_end() {
    // The filesystem was made for a smaller partition: 2 MiB lie behind it.
    let (start, tail) = (2048, 4096);
    let mut disk = vec![0u8; (start + VOLUME_SECTORS + tail) * SECTOR];
    put_table(&mut disk, 0, &[(6, start, VOLUME_SECTORS + tail)]);
    put(&mut disk, start, &fat16(&files(1)));
    let old = png(80, 7);
    put(&mut disk, start + VOLUME_SECTORS + 1000, &old);
    let source = Sparse::whole(disk);

    let (items, summary) = run(&source, false);
    assert_eq!(items.len(), 2);
    assert_eq!(summary.unsearched, (tail * SECTOR) as u64);

    let (items, summary) = run(&source, true);
    assert_eq!(one(&source, &items, &old).origin, Origin::Carved);
    assert_eq!(items.len(), 4);
    assert_eq!(summary.unsearched, 0);
    // All but the clusters in use was read.
    let kept = files(1).kept.len().div_ceil(SECTOR) * SECTOR;
    let scanned = summary.deep.unwrap().bytes_scanned;
    assert_eq!(scanned, source.size - kept as u64);
}

#[test]
fn large_clusters_at_an_odd_sector_keep_their_alignment() {
    // Clusters of 4 KiB in a partition at sector 63, as old cards have it:
    // no cluster starts at a multiple of 4 KiB of the disk.
    let (start, per_cluster) = (63, 8);
    let cluster = per_cluster * SECTOR;
    let mut volume = fat16_in_clusters(&files(3), per_cluster);
    let (a, b) = (video(1, 300), video(2, 260));
    let at = DATA + 100 * cluster;
    let pieces = in_turns(&a, &b, cluster);
    volume[at..at + pieces.len()].copy_from_slice(&pieces);
    let mut disk = vec![0u8; start * SECTOR];
    put_table(&mut disk, 0, &[(6, start, fat16_sectors(per_cluster))]);
    disk.extend(volume);
    let source = Sparse::whole(disk);

    let (items, _) = run(&source, true);
    let files = files(3);
    assert_eq!(path(one(&source, &items, &files.kept)), ("", "KEPT.PNG"));
    for data in [&files.gone, &files.lost] {
        one(&source, &items, data);
    }
    for video in [&a, &b] {
        let found = one(&source, &items, video);
        assert!(found.extents.len() > 3, "{:?}", found.extents);
        for extent in &found.extents {
            let within = extent.offset - (start * SECTOR + DATA) as u64;
            assert_eq!(within % cluster as u64, 0);
        }
    }
    assert_eq!(items.len(), 5);
}

/// An exFAT volume of 64 clusters of 4 KiB with the file `FILM.PNG`, and
/// 32 KiB between the FAT and the first cluster.
fn exfat(data: &[u8]) -> Vec<u8> {
    const CLUSTER: usize = 4096;
    const HEAP: usize = 89 * SECTOR;
    let mut img = vec![0u8; HEAP + 64 * CLUSTER];
    let mut put = |at: usize, bytes: &[u8]| img[at..at + bytes.len()].copy_from_slice(bytes);
    let sectors = (HEAP + 64 * CLUSTER) / SECTOR;
    put(0, &[0xEB, 0x76, 0x90]);
    put(3, b"EXFAT   ");
    put(72, &(sectors as u64).to_le_bytes());
    for (at, value) in [(80, 24u32), (84, 1), (88, 89), (92, 64), (96, 3)] {
        put(at, &value.to_le_bytes());
    }
    put(104, &[0, 1, 0, 0, 9, 3, 1, 0x80]);
    put(510, &[0x55, 0xAA]);
    // Cluster 2 holds the bitmap, 3 the root directory, 4 and on the file.
    let end = u32::MAX;
    for (cluster, link) in [(0, 0xFFFF_FFF8), (1, end), (2, end), (3, end)] {
        put(24 * SECTOR + cluster * 4, &u32::to_le_bytes(link));
    }
    let used = 2 + data.len().div_ceil(CLUSTER);
    put(HEAP, &((1u64 << used) - 1).to_le_bytes());
    let mut bitmap = [0u8; 32];
    bitmap[0] = 0x81;
    bitmap[20] = 2;
    bitmap[24] = 8;
    let mut entries = [[0u8; 32]; 3];
    entries[0][..2].copy_from_slice(&[0x85, 2]);
    entries[0][4] = 0x20;
    entries[1][..4].copy_from_slice(&[0xC0, 3, 0, 8]);
    entries[1][20] = 4;
    for at in [8, 24] {
        entries[1][at..at + 8].copy_from_slice(&(data.len() as u64).to_le_bytes());
    }
    entries[2][0] = 0xC1;
    for (i, letter) in b"FILM.PNG".iter().enumerate() {
        entries[2][2 + i * 2] = *letter;
    }
    let mut sum = 0u16;
    for (i, byte) in entries.concat().iter().enumerate() {
        if i != 2 && i != 3 {
            sum = sum.rotate_right(1).wrapping_add(u16::from(*byte));
        }
    }
    entries[0][2..4].copy_from_slice(&sum.to_le_bytes());
    put(
        HEAP + CLUSTER,
        &[bitmap.to_vec(), entries.concat()].concat(),
    );
    put(HEAP + 2 * CLUSTER, data);
    img
}

#[test]
fn a_gpt_with_sectors_of_4096_bytes_leads_to_fat_and_exfat() {
    const LARGE: usize = 4096;
    let film = png(90, 5);
    let mut card = exfat(&film);
    // Left from before, between the FAT and the first cluster.
    let old = png(50, 6);
    card[40 * SECTOR..40 * SECTOR + old.len()].copy_from_slice(&old);
    let fat = fat16(&files(4));
    let (fat_len, card_len) = (fat.len().div_ceil(LARGE), card.len().div_ceil(LARGE));
    let (first, second) = (16, 16 + fat_len + 5);
    let mut disk = vec![0u8; (second + card_len + 8) * LARGE];
    let slots = [(BASIC_DATA, first, fat_len), (BASIC_DATA, second, card_len)];
    put_gpt(&mut disk, LARGE, 2, &slots);
    put(&mut disk, first * 8, &fat);
    put(&mut disk, second * 8, &card);
    let source = Sparse::whole(disk);

    for deep in [false, true] {
        let (items, summary) = run(&source, deep);
        assert_eq!(summary.volumes.len(), 2);
        assert_eq!(summary.unsearched, 0);
        let kept = one(&source, &items, &files(4).kept);
        assert_eq!(path(kept), ("Volume 1", "KEPT.PNG"));
        assert_eq!(path(one(&source, &items, &film)), ("Volume 2", "FILM.PNG"));
        if deep {
            one(&source, &items, &files(4).lost);
            one(&source, &items, &old);
        }
        assert_eq!(items.len(), if deep { 5 } else { 3 });
    }
}

#[test]
fn a_volume_behind_the_first_4_gib_is_read_where_it_is() {
    let start = (5usize << 30) / SECTOR + 7;
    let mut table = vec![0u8; SECTOR];
    put_table(&mut table, 0, &[(6, start, VOLUME_SECTORS)]);
    let source = Sparse {
        size: ((start + VOLUME_SECTORS) * SECTOR) as u64,
        parts: vec![(0, table), ((start * SECTOR) as u64, fat16(&files(1)))],
    };
    let (items, summary) = run(&source, false);
    let kept = one(&source, &items, &files(1).kept);
    assert!(kept.extents[0].offset > 5 << 30);
    one(&source, &items, &files(1).gone);
    // The space before it is large enough to say so.
    assert_eq!(summary.unsearched, (start * SECTOR) as u64);

    let (items, _) = run(&source, true);
    let lost = one(&source, &items, &files(1).lost);
    assert!(lost.extents[0].offset > 5 << 30);
}

#[test]
fn an_mbr_that_counts_in_4096_bytes_is_understood() {
    let large = 4096 / SECTOR;
    let start = 40;
    let volume = fat16(&files(1));
    let mut disk = vec![0u8; (start * large + VOLUME_SECTORS + 100) * SECTOR];
    put_table(&mut disk, 0, &[(6, start, VOLUME_SECTORS / large + 1)]);
    put(&mut disk, start * large, &volume);
    let source = Sparse::whole(disk);
    let (items, summary) = run(&source, false);
    assert_eq!(summary.volumes.len(), 1);
    assert_eq!(summary.unsearched, 0);
    one(&source, &items, &files(1).kept);
}

const RESERVED: [u8; 16] = [
    0x16, 0xE3, 0xC9, 0xE3, 0x5C, 0x0B, 0xB8, 0x4D, 0x81, 0x7D, 0xF9, 0x2D, 0xF0, 0x02, 0x15, 0xAE,
];
const LINUX: [u8; 16] = [
    0xAF, 0x3D, 0xC6, 0x0F, 0x83, 0x84, 0x72, 0x47, 0x8E, 0x79, 0x3D, 0x69, 0xD8, 0x47, 0x7D, 0xE4,
];

#[test]
fn the_remains_at_eight_times_the_offset_are_no_volume() {
    // A partition with an unknown filesystem fills the disk. An old volume
    // still lies where the table would lead if it counted in 4096 bytes.
    let (start, stale) = (256, 256 * 8);
    let sectors = stale + VOLUME_SECTORS;
    let mut disk = vec![0u8; sectors * SECTOR];
    put_table(&mut disk, 0, &[(0x83, start, sectors - start)]);
    put(&mut disk, stale, &fat16(&files(1)));
    let source = Sparse::whole(disk);

    let (items, summary) = run(&source, true);
    assert!(summary.volumes.is_empty());
    assert!(items.iter().all(|item| item.origin == Origin::Carved));
    assert_eq!(summary.deep.unwrap().bytes_scanned, source.size);
}

#[test]
fn only_partitions_that_may_hold_files_are_mentioned() {
    let start = 40_000;
    let mut disk = vec![0u8; (start + VOLUME_SECTORS + 64) * SECTOR];
    put(&mut disk, start, &fat16(&files(1)));
    let volume = (BASIC_DATA, start, VOLUME_SECTORS);
    // The 16 MiB Microsoft keeps for itself: nothing to say about it.
    put_gpt(&mut disk, SECTOR, 2, &[(RESERVED, 64, 32_768), volume]);
    let (items, summary) = run(&Sparse::whole(disk.clone()), false);
    assert_eq!(summary.unsearched, 0);
    assert!(items.iter().all(|item| path(item).0.is_empty()));
    // A partition of an unknown kind counts, but does not make the one
    // volume of the user "Volume 2".
    put_gpt(&mut disk, SECTOR, 2, &[(LINUX, 64, 3000), volume]);
    let (items, summary) = run(&Sparse::whole(disk.clone()), false);
    assert_eq!(summary.unsearched, 3000 * SECTOR as u64);
    assert!(items.iter().all(|item| path(item).0.is_empty()));
    // So do the partitions that are too many to look at.
    let mut slots = vec![volume];
    slots.extend((0..300).map(|i| (BASIC_DATA, 100 + i * 2, 1)));
    put_gpt(&mut disk, SECTOR, 2, &slots);
    let (_, summary) = run(&Sparse::whole(disk), false);
    assert_eq!(summary.unsearched, 300 * SECTOR as u64);
}
