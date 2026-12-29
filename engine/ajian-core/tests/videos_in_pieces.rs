//! The scan puts back videos whose clusters interleave, as two recordings
//! written at the same time leave them.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

mod common;

use ajian_core::{Flow, ScanOptions, scan};
use ajian_io::{MemSource, ReadAt};
use ajian_model::FoundItem;
use common::{in_turns, video};

fn read(source: &MemSource, item: &FoundItem) -> Vec<u8> {
    let mut out = Vec::new();
    for extent in &item.extents {
        let mut buf = vec![0u8; extent.len as usize];
        source.read_exact_at(extent.offset, &mut buf).unwrap();
        out.extend(buf);
    }
    out.truncate(item.size as usize);
    out
}

#[test]
fn two_recordings_written_at_once_come_back_whole() {
    let a = video(1, 300);
    let b = video(2, 260);
    // Raw data in 512-byte clusters: some other data, then the two files.
    let mut disk = vec![0x5Au8; 4096];
    disk.extend(in_turns(&a, &b, 512));
    disk.resize(disk.len() + 8192, 0x5A);
    let source = MemSource::new(disk);

    let mut found = Vec::new();
    scan(
        &source,
        ScanOptions::default(),
        &mut |_| Flow::Continue,
        &mut |item| found.push(item),
    )
    .unwrap();

    let videos: Vec<&FoundItem> = found
        .iter()
        .filter(|item| item.format.as_deref() == Some("mp4"))
        .collect();
    assert_eq!(videos.len(), 2);
    for (item, original) in videos.iter().zip([&a, &b]) {
        assert_eq!(item.size, original.len() as u64);
        assert!(read(&source, item) == *original);
        assert!(item.extents.len() > 10);
        assert!(!item.extents_certain);
    }
}

#[test]
fn a_video_whose_index_is_gone_stays_cut_off() {
    let mut a = video(3, 200);
    let moov = a.windows(4).rposition(|w| w == b"moov").unwrap() - 4;
    a.truncate(moov);
    let mut disk = vec![0x5Au8; 4096];
    disk.extend_from_slice(&a);
    disk.resize(disk.len() + 8192, 0x5A);
    let source = MemSource::new(disk);
    let mut found = Vec::new();
    scan(
        &source,
        ScanOptions::default(),
        &mut |_| Flow::Continue,
        &mut |item| found.push(item),
    )
    .unwrap();
    let videos: Vec<&FoundItem> = found
        .iter()
        .filter(|item| item.format.as_deref() == Some("mp4"))
        .collect();
    assert_eq!(videos.len(), 1);
    assert!(videos[0].size <= a.len() as u64);
    assert!(!videos[0].extents_certain);
}
