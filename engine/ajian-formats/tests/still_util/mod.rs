//! Helpers shared by the `still_*` tests.

#![allow(dead_code)]

use std::sync::atomic::{AtomicU64, Ordering};

use ajian_formats::{Format, Measure, Metadata};
use ajian_io::{MemSource, ReadAt};

/// The format with the given extension.
pub(crate) fn format(extension: &str) -> &'static dyn Format {
    ajian_formats::all()
        .iter()
        .copied()
        .find(|f| f.extension() == extension)
        .unwrap()
}

/// `len` bytes that look random and are the same on every run.
pub(crate) fn random(seed: u64, len: usize) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect()
}

/// A source that remembers the furthest byte it was asked for.
pub(crate) struct Watched {
    inner: MemSource,
    furthest: AtomicU64,
}

impl Watched {
    pub(crate) fn new(data: Vec<u8>) -> Self {
        Self {
            inner: MemSource::new(data),
            furthest: AtomicU64::new(0),
        }
    }

    /// One past the last byte any read asked for.
    pub(crate) fn furthest(&self) -> u64 {
        self.furthest.load(Ordering::Relaxed)
    }
}

impl ReadAt for Watched {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> ajian_io::Result<usize> {
        self.furthest
            .fetch_max(offset + buf.len() as u64, Ordering::Relaxed);
        self.inner.read_at(offset, buf)
    }

    fn size(&self) -> u64 {
        self.inner.size()
    }
}

/// Measures `data` as a file that starts at its first byte.
pub(crate) fn measure(extension: &str, data: &[u8]) -> Measure {
    let source = MemSource::new(data.to_vec());
    format(extension).measure(&source, 0, data.len() as u64)
}

/// Reads the metadata of `data` as one whole file.
pub(crate) fn metadata(extension: &str, data: &[u8]) -> Metadata {
    let source = MemSource::new(data.to_vec());
    format(extension).metadata(&source, 0, data.len() as u64)
}

/// Checks that `file` is measured as complete with its exact length: alone,
/// followed by random bytes, followed by a copy of itself, and in the middle
/// of other data with a limit; and that nothing past the limit is read.
pub(crate) fn assert_exact(extension: &str, file: &[u8]) {
    let len = file.len() as u64;
    let complete = Measure::Complete { len };
    assert_eq!(measure(extension, file), complete, "alone");

    for seed in 1..=4 {
        let followed = [file, &random(seed, 5000)].concat();
        assert_eq!(
            measure(extension, &followed),
            complete,
            "then random {seed}"
        );
    }
    let twice = [file, file].concat();
    assert_eq!(measure(extension, &twice), complete, "then itself");

    // In the middle of a disk, with more data after the limit.
    let before = random(9, 777);
    let disk = [&before[..], file, &random(10, 200_000)].concat();
    let source = Watched::new(disk);
    let start = before.len() as u64;
    let format = format(extension);
    assert_eq!(format.measure(&source, start, len), complete, "inside");
    assert!(source.furthest() <= start + len, "read past the limit");
    assert_eq!(format.measure(&source, start, len + 3000), complete);
    assert!(
        source.furthest() <= start + len + 3000,
        "read past the limit"
    );
    assert_ne!(
        format.measure(&source, start, len - 1),
        complete,
        "one short"
    );
    assert!(source.furthest() <= start + len + 3000);
}

/// Checks that `file` cut to each of `cuts` bytes is truncated, with no more
/// bytes called valid than there are, and returns the valid lengths.
pub(crate) fn assert_cut(extension: &str, file: &[u8], cuts: &[usize]) -> Vec<u64> {
    cuts.iter()
        .map(|&cut| match measure(extension, &file[..cut]) {
            Measure::Truncated { valid } => {
                assert!(valid <= cut as u64, "cut at {cut}: valid {valid}");
                valid
            }
            other => panic!("cut at {cut}: {other:?}"),
        })
        .collect()
}
