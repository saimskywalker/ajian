//! Every format's `measure` and `metadata` over arbitrary bytes.
//!
//! The first byte of the input picks the format and where in the source the
//! file starts; the rest is the data. Neither call may panic, a measured
//! length may never be larger than the limit, and nothing at or past the
//! limit may be read.

#![no_main]

use std::sync::atomic::{AtomicU64, Ordering};

use ajian_formats::Measure;
use ajian_io::{MemSource, ReadAt, Result};
use libfuzzer_sys::fuzz_target;

/// A source that remembers the furthest byte it was asked for.
struct Watched {
    inner: MemSource,
    furthest: AtomicU64,
}

impl ReadAt for Watched {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        let end = offset.saturating_add(buf.len() as u64);
        self.furthest.fetch_max(end, Ordering::Relaxed);
        self.inner.read_at(offset, buf)
    }

    fn size(&self) -> u64 {
        self.inner.size()
    }
}

fuzz_target!(|bytes: &[u8]| {
    let Some((&pick, data)) = bytes.split_first() else {
        return;
    };
    let formats = ajian_formats::all();
    let format = formats[usize::from(pick & 0x0F) % formats.len()];
    // The high bits move the start and shorten the limit, so that files in
    // the middle of a source and limits before its end are covered too.
    let size = data.len() as u64;
    let start = u64::from(pick >> 6).min(size);
    let limit = match (pick >> 4) & 3 {
        0 => size - start,
        1 => (size - start) / 2,
        2 => (size - start).saturating_sub(1),
        _ => u64::MAX,
    };
    let end = start.saturating_add(limit);

    let source = Watched {
        inner: MemSource::new(data.to_vec()),
        furthest: AtomicU64::new(0),
    };
    let measured = format.measure(&source, start, limit);
    let name = format.extension();
    assert!(
        source.furthest.load(Ordering::Relaxed) <= end,
        "{name}: measure read past the limit"
    );
    let available = limit.min(size - start);
    let len = match measured {
        Measure::Complete { len } => {
            assert!(len > 0 && len <= available, "{name}: {measured:?} of {available}");
            len
        }
        Measure::Truncated { valid } => {
            assert!(valid <= available, "{name}: {measured:?} of {available}");
            valid
        }
        Measure::NoMatch => available,
    };

    source.furthest.store(0, Ordering::Relaxed);
    let _ = format.metadata(&source, start, len);
    assert!(
        source.furthest.load(Ordering::Relaxed) <= start.saturating_add(len),
        "{name}: metadata read past the file"
    );
    let _ = format.metadata(&source, start, u64::MAX);
});
