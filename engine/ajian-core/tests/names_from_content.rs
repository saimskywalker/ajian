//! Files that no filesystem names get a name and dates from their contents.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

mod common;

use std::time::{Duration, SystemTime};

use ajian_core::restore::restore;
use ajian_core::{Flow, Namer, ScanOptions, scan};
use ajian_io::MemSource;
use ajian_model::{FoundItem, Origin, Provenance, Sourced};
use common::{fat16, files, in_turns, video};

/// 2024-08-17 14:03:22 on some clock.
const TAKEN: i64 = 1_723_903_402;

fn scanned(source: &MemSource) -> Vec<FoundItem> {
    let mut found = Vec::new();
    scan(
        source,
        ScanOptions::default(),
        &mut |_| Flow::Continue,
        &mut |item| found.push(item),
    )
    .unwrap();
    found
}

/// `files` in raw data, each at the start of a sector.
fn raw(files: &[Vec<u8>]) -> MemSource {
    let mut disk = vec![0x5A; 4096];
    for file in files {
        disk.extend(file);
        disk.resize(disk.len().next_multiple_of(512) + 512, 0x5A);
    }
    MemSource::new(disk)
}

/// A small picture whose EXIF names a camera, a date and an offset.
fn jpeg(date: &[u8; 19], offset: &[u8; 6]) -> Vec<u8> {
    let entry = |tag: u16, kind: u16, count: u32, value: u32| {
        let mut out = [tag.to_be_bytes(), kind.to_be_bytes()].concat();
        out.extend(count.to_be_bytes());
        out.extend(value.to_be_bytes());
        out
    };
    let exif = [
        &b"Exif\0\0MM\0*\0\0\0\x08\0\x02"[..],
        &entry(0x0110, 2, 13, 68),
        &entry(0x8769, 4, 1, 38),
        &[0; 4],
        &[0, 2],
        &entry(0x9003, 2, 20, 81),
        &entry(0x9011, 2, 7, 101),
        &[0; 4],
        b"Canon EOS R6\0",
        date,
        b"\0",
        offset,
        b"\0",
    ]
    .concat();
    let segment = |marker: u8, body: &[u8]| {
        let len = (body.len() as u16 + 2).to_be_bytes();
        [&[0xFF, marker][..], &len, body].concat()
    };
    let codes = [&[0u8, 0, 1][..], &[0; 14], &[5]].concat();
    let more_codes = [&[0x10u8, 0, 1][..], &[0; 14], &[5]].concat();
    [
        &[0xFF, 0xD8][..],
        &segment(0xE1, &exif),
        &segment(0xDB, &[&[0u8][..], &[7; 64]].concat()),
        &segment(0xC0, &[8, 0, 16, 0, 16, 1, 1, 0x11, 0]),
        &segment(0xC4, &[codes, more_codes].concat()),
        &segment(0xDA, &[1, 1, 0, 0, 63, 0]),
        &[0x35; 1500],
        &[0xFF, 0xD9],
    ]
    .concat()
}

fn pdf(info: &str) -> Vec<u8> {
    let mut out = b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog >>\nendobj\n".to_vec();
    out.extend(format!("2 0 obj\n<< {info} >>\nendobj\n").bytes());
    let xref = out.len();
    out.extend(b"xref\n0 1\n0000000000 65535 f \n");
    out.extend(format!("trailer\n<< /Info 2 0 R >>\nstartxref\n{xref}\n%%EOF\n").bytes());
    out
}

/// A [`video`] whose movie header says it was recorded at `taken`.
fn recorded(seed: u64, frames: usize, taken: i64) -> Vec<u8> {
    let mut file = video(seed, frames);
    let at = file.windows(4).rposition(|w| w == b"mvhd").unwrap() + 8;
    let since_1904 = (taken + 2_082_844_800) as u32;
    file[at..at + 4].copy_from_slice(&since_1904.to_be_bytes());
    file
}

fn name(item: &FoundItem) -> Option<&str> {
    item.name.as_ref().map(|name| name.value.as_str())
}

#[test]
fn lost_files_are_named_from_what_they_record() {
    let source = raw(&[
        jpeg(b"2024:08:17 14:03:22", b"+07:00"),
        jpeg(b"2024:08:17 14:03:22", b"      "),
        jpeg(b"1904:01:01 00:00:00", b"+07:00"),
        recorded(1, 40, TAKEN),
        video(1, 40),
        pdf("/Title (Laporan: akhir) /CreationDate (D:20240817140322+07'00')"),
        pdf("/ModDate (D:20240817140322Z)"),
    ]);
    let found = scanned(&source);
    let names: Vec<_> = found.iter().map(name).collect();
    assert_eq!(
        names,
        [
            Some("2024-08-17 14.03.22 Canon EOS R6.jpg"),
            Some("2024-08-17 14.03.22 Canon EOS R6.jpg"),
            None,
            Some("2024-08-17 14.03.22.mp4"),
            None,
            Some("Laporan_ akhir.pdf"),
            Some("2024-08-17 14.03.22.pdf"),
        ]
    );
    // Every name says it was made, every date where it is from, and an
    // offset is given only where one is recorded.
    let taken = Some(Sourced::new(TAKEN, Provenance::Content));
    for item in &found {
        assert!(
            item.name
                .as_ref()
                .is_none_or(|n| n.from == Provenance::Derived)
        );
    }
    let modified = |at: usize| (found[at].modified.clone(), found[at].modified_offset);
    assert_eq!(modified(0), (taken.clone(), Some(420)));
    assert_eq!(modified(1), (taken.clone(), None));
    assert_eq!(modified(2), (None, None));
    assert_eq!(modified(3), (taken.clone(), None));
    // The day a document was made is not the day it was last changed.
    assert_eq!(modified(5), (None, None));
    assert_eq!(
        (&found[5].created, found[5].created_offset),
        (&taken, Some(420))
    );
    assert_eq!(modified(6), (taken, Some(0)));
    let canon = Sourced::new("Canon EOS R6".to_owned(), Provenance::Content);
    assert_eq!(found[2].device, Some(canon));

    // The same disk gives the same names, and equal ones stay apart.
    assert_eq!(scanned(&source), found);
    let mut namer = Namer::new();
    let paths: Vec<_> = found.iter().map(|item| namer.path_for(item)).collect();
    assert!(paths[0].ends_with("2024-08-17 14.03.22 Canon EOS R6.jpg"));
    assert!(paths[1].ends_with("2024-08-17 14.03.22 Canon EOS R6 (2).jpg"));
}

#[test]
fn a_day_without_a_time_names_a_file_and_claims_no_time() {
    let found = scanned(&raw(&[pdf("/CreationDate (D:20240817)")]));
    assert_eq!(name(&found[0]), Some("2024-08-17.pdf"));
    assert_eq!((&found[0].created, &found[0].modified), (&None, &None));
}

#[test]
fn the_name_the_filesystem_knows_wins() {
    let mut files = files(1);
    files.gone = jpeg(b"2024:08:17 14:03:22", b"+07:00");
    files.lost = jpeg(b"2023:01:02 03:04:05", b"+07:00");
    let found = scanned(&MemSource::new(fat16(&files)));
    let by = |origin| found.iter().filter(move |item| item.origin == origin);
    for item in by(Origin::Filesystem) {
        assert_eq!(item.name.as_ref().unwrap().from, Provenance::Filesystem);
        assert!(item.device.is_none() && item.modified_offset.is_none());
    }
    assert_eq!(by(Origin::Filesystem).count(), 2);
    let carved: Vec<_> = by(Origin::Carved).map(name).collect();
    assert_eq!(carved, [Some("2023-01-02 03.04.05 Canon EOS R6.jpg")]);
}

#[test]
fn a_video_in_pieces_is_named_once_it_is_whole() {
    let a = recorded(1, 300, TAKEN);
    let b = recorded(2, 260, TAKEN + 60);
    let mut disk = vec![0x5Au8; 4096];
    disk.extend(in_turns(&a, &b, 512));
    disk.resize(disk.len() + 8192, 0x5A);
    let found = scanned(&MemSource::new(disk));
    let names: Vec<_> = found.iter().filter_map(name).collect();
    assert_eq!(
        names,
        ["2024-08-17 14.03.22.mp4", "2024-08-17 14.04.22.mp4"]
    );
}

#[test]
fn a_restored_file_gets_the_moment_not_the_clock() {
    let source = raw(&[
        jpeg(b"2024:08:17 14:03:22", b"+07:00"),
        jpeg(b"2024:08:17 14:03:22", b"      "),
    ]);
    let dir = std::env::temp_dir().join(format!("ajian-core-moment-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let times: Vec<SystemTime> = scanned(&source)
        .iter()
        .enumerate()
        .map(|(number, item)| {
            let dest = dir.join(format!("{number}.jpg"));
            restore(&source, item, &dest).unwrap();
            std::fs::metadata(&dest).unwrap().modified().unwrap()
        })
        .collect();
    std::fs::remove_dir_all(&dir).unwrap();
    let clock = SystemTime::UNIX_EPOCH + Duration::from_secs(TAKEN as u64);
    // Seven hours ahead of UTC; with no offset recorded it is read as UTC.
    assert_eq!(times, [clock - Duration::from_secs(7 * 3600), clock]);
}
