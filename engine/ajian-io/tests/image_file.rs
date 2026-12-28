//! `ImageFile` against a real file on disk.

#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use std::fs;
use std::path::PathBuf;

use ajian_io::{Cached, Error, ImageFile, ReadAt, Window};

/// A file in the system temp folder that is removed when the test ends.
struct TempImage(PathBuf);

impl TempImage {
    fn new(name: &str, data: &[u8]) -> Self {
        let path = std::env::temp_dir().join(format!("ajian-io-{}-{name}.img", std::process::id()));
        fs::write(&path, data).unwrap();
        Self(path)
    }
}

impl Drop for TempImage {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 253) as u8).collect()
}

#[test]
fn reads_the_bytes_that_are_in_the_file() {
    let data = pattern(10_000);
    let tmp = TempImage::new("read", &data);
    let image = ImageFile::open(&tmp.0).unwrap();
    assert_eq!(image.size(), 10_000);

    let mut buf = [0u8; 300];
    image.read_exact_at(4321, &mut buf).unwrap();
    assert_eq!(buf[..], data[4321..4621]);
}

#[test]
fn a_read_across_the_end_is_short_and_past_the_end_is_empty() {
    let tmp = TempImage::new("end", &pattern(1000));
    let image = ImageFile::open(&tmp.0).unwrap();
    let mut buf = [0u8; 64];
    assert_eq!(image.read_at(990, &mut buf).unwrap(), 10);
    assert_eq!(image.read_at(1000, &mut buf).unwrap(), 0);
    assert_eq!(image.read_at(u64::MAX, &mut buf).unwrap(), 0);
}

#[test]
fn a_missing_file_is_an_open_error() {
    let path = std::env::temp_dir().join("ajian-io-this-file-does-not-exist.img");
    let err = ImageFile::open(&path).unwrap_err();
    assert!(matches!(err, Error::Open { .. }));
    assert!(
        err.to_string()
            .contains("ajian-io-this-file-does-not-exist.img")
    );
}

#[test]
fn reading_leaves_the_file_unchanged() {
    let data = pattern(8192);
    let tmp = TempImage::new("unchanged", &data);
    let modified_before = fs::metadata(&tmp.0).unwrap().modified().unwrap();
    {
        let image = Cached::new(ImageFile::open(&tmp.0).unwrap(), 4096, 2);
        let mut buf = vec![0u8; 8192];
        image.read_exact_at(0, &mut buf).unwrap();
    }
    assert_eq!(fs::read(&tmp.0).unwrap(), data);
    assert_eq!(
        fs::metadata(&tmp.0).unwrap().modified().unwrap(),
        modified_before
    );
}

#[test]
fn a_partition_window_over_a_cached_image() {
    let data = pattern(64 * 1024);
    let tmp = TempImage::new("stack", &data);
    let disk = Cached::new(ImageFile::open(&tmp.0).unwrap(), 4096, 8);
    let partition = Window::new(&disk, 2048, 32 * 1024).unwrap();

    let mut buf = [0u8; 100];
    partition.read_exact_at(5000, &mut buf).unwrap();
    assert_eq!(buf[..], data[7048..7148]);
    assert_eq!(partition.size(), 32 * 1024);
}
