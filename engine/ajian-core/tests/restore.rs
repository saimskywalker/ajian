//! Restoring found items to real files.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use ajian_core::restore::{Volume, dest_holds_source, restore, restore_on};
use ajian_core::{Error, Flow, ScanOptions, scan};
use ajian_io::{MemSource, ReadAt};
use ajian_model::{Extent, FoundItem, Origin, Provenance, Sourced, State};

/// A folder of its own for one test, removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("ajian-core-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 31 % 251) as u8).collect()
}

fn item(size: u64, extents: Vec<Extent>) -> FoundItem {
    FoundItem::new(size, extents, Origin::Filesystem, State::Deleted)
}

/// The destination's path leads to another volume than the one that was
/// checked: here the one of the system's devices stands in for that.
#[test]
fn a_file_on_another_volume_than_the_checked_one_is_not_written() {
    let dir = TempDir::new("volume");
    let source = MemSource::new(pattern(4096));
    let found = item(4096, vec![Extent::new(0, 4096)]);
    let dest = dir.0.join("file.bin");
    let same = Volume::of(&dir.0).unwrap();
    assert_eq!(
        restore_on(Some(&same), &source, &found, &dest).unwrap(),
        4096
    );
    #[cfg(unix)]
    {
        let dest = dir.0.join("new").join("other.bin");
        let other = Volume::of(std::path::Path::new("/dev")).unwrap();
        let error = restore_on(Some(&other), &source, &found, &dest).unwrap_err();
        assert!(matches!(error, Error::OtherVolume { .. }), "{error}");
        // Not even a folder is made there.
        assert!(!dir.0.join("new").exists());
        // Nor does a link lead out of the folder.
        let out = TempDir::new("volume-out");
        std::os::unix::fs::symlink(&out.0, dir.0.join("link")).unwrap();
        let dest = dir.0.join("link").join("file.bin");
        let error = restore_on(Some(&same), &source, &found, &dest).unwrap_err();
        assert!(matches!(error, Error::OtherVolume { .. }), "{error}");
        assert_eq!(fs::read_dir(&out.0).unwrap().count(), 0);
    }
}

#[test]
fn restores_a_fragmented_file_byte_for_byte() {
    let dir = TempDir::new("fragmented");
    let data = pattern(3 << 20);
    let source = MemSource::new(data.clone());
    // Two fragments in reverse order; the last one is longer than needed.
    let found = item(
        1_500_000,
        vec![Extent::new(2 << 20, 1 << 20), Extent::new(4096, 1 << 20)],
    );
    let dest = dir.0.join("a").join("b").join("file.bin");

    assert_eq!(restore(&source, &found, &dest).unwrap(), 1_500_000);

    let mut expected = data[2 << 20..3 << 20].to_vec();
    expected.extend_from_slice(&data[4096..4096 + (1_500_000 - (1 << 20))]);
    assert_eq!(fs::read(&dest).unwrap(), expected);
}

#[test]
fn keeps_the_modification_time() {
    let dir = TempDir::new("mtime");
    let source = MemSource::new(pattern(4096));
    let mut found = item(100, vec![Extent::new(0, 100)]);
    found.modified = Some(Sourced::new(1_700_000_000, Provenance::Filesystem));
    let dest = dir.0.join("dated.bin");

    restore(&source, &found, &dest).unwrap();

    let modified = fs::metadata(&dest).unwrap().modified().unwrap();
    assert_eq!(
        modified,
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000)
    );
}

#[test]
fn never_overwrites() {
    let dir = TempDir::new("overwrite");
    let source = MemSource::new(pattern(4096));
    let dest = dir.0.join("kept.bin");
    fs::write(&dest, b"mine").unwrap();

    let error = restore(&source, &item(10, vec![Extent::new(0, 10)]), &dest).unwrap_err();

    assert!(matches!(error, Error::Write { .. }));
    assert_eq!(fs::read(&dest).unwrap(), b"mine");
}

#[test]
fn extents_outside_the_source_are_refused_and_leave_no_file() {
    let dir = TempDir::new("outside");
    let source = MemSource::new(pattern(4096));
    for found in [
        item(100, vec![Extent::new(4090, 100)]),
        item(100, vec![Extent::new(u64::MAX - 5, 100)]),
        item(100, vec![Extent::new(0, 50)]),
        item(100, vec![]),
    ] {
        let dest = dir.0.join("bad.bin");
        assert!(matches!(
            restore(&source, &found, &dest).unwrap_err(),
            Error::BadExtents
        ));
        assert!(!dest.exists());
    }
}

#[test]
fn an_empty_file_is_restored_empty() {
    let dir = TempDir::new("empty");
    let source = MemSource::new(pattern(16));
    let dest = dir.0.join("empty.txt");
    assert_eq!(restore(&source, &item(0, vec![]), &dest).unwrap(), 0);
    assert_eq!(fs::read(&dest).unwrap(), b"");
}

#[test]
fn a_destination_that_holds_the_source_is_recognised() {
    let dir = TempDir::new("holds");
    let image = dir.0.join("images").join("card.img");
    fs::create_dir_all(image.parent().unwrap()).unwrap();
    fs::write(&image, b"x").unwrap();
    let elsewhere = dir.0.join("out");
    fs::create_dir_all(&elsewhere).unwrap();

    assert!(dest_holds_source(&image, &dir.0));
    assert!(dest_holds_source(&image, image.parent().unwrap()));
    assert!(!dest_holds_source(&image, &elsewhere));
}

#[test]
fn a_source_without_a_filesystem_scans_to_nothing() {
    let source = MemSource::new(vec![0u8; 1 << 16]);
    let mut seen = 0;
    let summary = scan(
        &source,
        ScanOptions::default(),
        &mut |_| Flow::Continue,
        &mut |_| seen += 1,
    )
    .unwrap();
    assert_eq!(summary.deep.unwrap().bytes_scanned, 1 << 16);
    assert_eq!((summary.items, seen), (0, 0));
    assert!(summary.volumes.is_empty());
}

/// A drive whose first megabyte cannot be read.
struct BadStart(u64);

impl ReadAt for BadStart {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> ajian_io::Result<usize> {
        if offset < 1 << 20 {
            return Err(ajian_io::Error::Read {
                offset,
                source: std::io::Error::other("bad sector"),
            });
        }
        buf.fill(0);
        let left = usize::try_from(self.0.saturating_sub(offset)).unwrap_or(usize::MAX);
        Ok(buf.len().min(left))
    }

    fn size(&self) -> u64 {
        self.0
    }
}

#[test]
fn a_drive_with_an_unreadable_start_is_still_searched() {
    let source = BadStart(4 << 20);
    let deep = scan(
        &source,
        ScanOptions { deep: true },
        &mut |_| Flow::Continue,
        &mut |_| {},
    )
    .unwrap()
    .deep
    .unwrap();
    assert_eq!(deep.bytes_scanned, 4 << 20);
    assert_eq!(deep.bytes_unreadable, 1 << 20);
    // Without the deep scan there is nothing left to try, and it says so.
    let quick = scan(
        &source,
        ScanOptions { deep: false },
        &mut |_| Flow::Continue,
        &mut |_| {},
    );
    assert!(quick.is_err());
}
