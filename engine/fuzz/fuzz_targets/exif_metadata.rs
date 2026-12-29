//! What a JPEG says about itself, with an arbitrary EXIF block in it.
//!
//! The input is the TIFF block of an otherwise sound picture, so that its
//! directories are reached on every run. Reading it may not panic, and what
//! comes out must be in the ranges it promises.

#![no_main]

use ajian_io::MemSource;
use libfuzzer_sys::fuzz_target;

mod promises;

fuzz_target!(|tiff: &[u8]| {
    let body = [b"Exif\0\0", &tiff[..tiff.len().min(60_000)]].concat();
    let len = (body.len() as u16 + 2).to_be_bytes();
    let file = [&[0xFF, 0xD8, 0xFF, 0xE1][..], &len, &body, &[0xFF, 0xD9]].concat();
    let size = file.len() as u64;
    let meta = promises::format("jpg").metadata(&MemSource::new(file), 0, size);
    promises::check(&meta);
    assert!(meta.orientation.is_none_or(|o| (1..=8).contains(&o)));
});
