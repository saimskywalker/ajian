//! Whole disks with a partition table, built in memory.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

mod common;

use std::collections::BTreeSet;
use std::fs;
use std::time::{Duration, Instant};

use ajian_core::restore::restore;
use ajian_core::{Flow, Namer, ScanOptions, ScanSummary, scan};
use ajian_io::{MemSource, ReadAt};
use ajian_model::{FoundItem, Origin, State};
use common::*;

/// Where the partitions of the test disks start, in sectors.
const FIRST: usize = 64;
const SECOND: usize = FIRST + VOLUME_SECTORS + 64;
const DISK_SECTORS: usize = SECOND + VOLUME_SECTORS + 64;

/// A disk with a volume at [`FIRST`] and one at [`SECOND`], and no table.
fn disk() -> Vec<u8> {
    let mut disk = vec![0u8; DISK_SECTORS * SECTOR];
    for (start, seed) in [(FIRST, 1), (SECOND, 2)] {
        let volume = fat16(&files(seed));
        disk[start * SECTOR..start * SECTOR + volume.len()].copy_from_slice(&volume);
    }
    disk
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
        SECTOR,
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
        SECTOR,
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
        if items.len() > 2 {
            // Not just "EFI", which the user's volume may have as well.
            let boot = one(&source, &items, &files(1).kept);
            assert_eq!(folder(boot), Some("Volume 1 (EFI)"));
        }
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
    put_gpt(&mut disk, SECTOR, array, &slots);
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
