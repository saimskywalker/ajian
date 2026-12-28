//! `Window` and `Cached` over a `MemSource`, checked against plain slices.
//!
//! The input picks a window, a cache shape and a list of reads; whatever is
//! left of it is the content of the source. Every read must come back without
//! a panic and with the same bytes a slice of the content gives.

#![no_main]

use ajian_io::{Cached, Error, MemSource, ReadAt, Window};
use libfuzzer_sys::arbitrary::{Arbitrary, Unstructured};
use libfuzzer_sys::fuzz_target;

/// The largest block size the target asks the cache for.
const MAX_BLOCK_SIZE: u32 = 64 * 1024;
/// The largest number of blocks the cache may hold.
const MAX_CAPACITY: u8 = 64;

#[derive(Debug, Arbitrary)]
struct Plan {
    start: Pos,
    len: Pos,
    block_size: u32,
    capacity: u8,
    reads: Vec<Read>,
}

/// One read. The buffer is at most 64 KiB because `len` is a `u16`.
#[derive(Debug, Arbitrary)]
struct Read {
    offset: Pos,
    len: u16,
}

/// An offset or a length. Uniform `u64` values almost never land inside a
/// small source, so most of the choices stay close to its edges.
#[derive(Debug, Clone, Copy, Arbitrary)]
enum Pos {
    FromStart(u16),
    FromEnd(u16),
    BelowMax(u8),
    Anywhere(u64),
}

impl Pos {
    fn resolve(self, size: u64) -> u64 {
        match self {
            Self::FromStart(n) => u64::from(n),
            Self::FromEnd(n) => size.saturating_sub(u64::from(n)),
            Self::BelowMax(n) => u64::MAX - u64::from(n),
            Self::Anywhere(n) => n,
        }
    }
}

fuzz_target!(|bytes: &[u8]| {
    let mut input = Unstructured::new(bytes);
    let Ok(plan) = Plan::arbitrary(&mut input) else {
        return;
    };
    let data = input.take_rest();

    let mem = MemSource::new(data.to_vec());
    let size = mem.size();
    assert_eq!(size, data.len() as u64);

    let block_size = (plan.block_size % (MAX_BLOCK_SIZE + 1)) as usize;
    let capacity = usize::from(plan.capacity % (MAX_CAPACITY + 1));

    // The cache alone must be invisible.
    check(&Cached::new(&mem, block_size, capacity), data, &plan.reads);

    let start = plan.start.resolve(size);
    let len = plan.len.resolve(size);
    let window = Window::new(&mem, start, len);
    let window_over_cache = Window::new(Cached::new(&mem, block_size, capacity), start, len);

    // What the window should show: `None` when it does not fit the source.
    let expected = start
        .checked_add(len)
        .filter(|end| *end <= size)
        .map(|end| &data[start as usize..end as usize]);

    let Some(expected) = expected else {
        assert!(matches!(window, Err(Error::OutOfBounds { .. })));
        assert!(matches!(window_over_cache, Err(Error::OutOfBounds { .. })));
        return;
    };
    let window = window.expect("the window is inside the source");
    let window_over_cache = window_over_cache.expect("the window is inside the source");
    assert_eq!(window.start(), start);

    check(&window, expected, &plan.reads);
    check(&window_over_cache, expected, &plan.reads);
    check(
        &Cached::new(&window, block_size, capacity),
        expected,
        &plan.reads,
    );
});

/// Runs `reads` against `source` and compares each with a slice of `expected`.
fn check<R: ReadAt>(source: &R, expected: &[u8], reads: &[Read]) {
    let size = expected.len() as u64;
    assert_eq!(source.size(), size);

    for read in reads {
        let offset = read.offset.resolve(size);
        let len = usize::from(read.len);
        let want = usize::try_from(offset)
            .ok()
            .and_then(|from| expected.get(from..))
            .map_or(&[][..], |rest| &rest[..len.min(rest.len())]);

        let mut buf = vec![0u8; len];
        let n = source
            .read_at(offset, &mut buf)
            .expect("reading memory does not fail");
        assert_eq!(&buf[..n], want, "read_at({offset}, {len})");

        let mut buf = vec![0u8; len];
        match source.read_exact_at(offset, &mut buf) {
            Ok(()) => assert_eq!(buf, want, "read_exact_at({offset}, {len})"),
            Err(Error::OutOfBounds { .. }) => {
                assert!(want.len() < len, "read_exact_at({offset}, {len}) refused")
            }
            Err(other) => panic!("read_exact_at({offset}, {len}): {other}"),
        }
    }
}
