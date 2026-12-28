use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use crate::{ReadAt, Result, copy_prefix, to_u64};

/// A block cache in front of a slow source.
///
/// Scanning reads the same areas again and again: directory clusters, the
/// first block of every candidate file, then the same blocks once more for
/// the health check. Card readers and failing drives make each of those
/// reads expensive.
#[derive(Debug)]
pub struct Cached<R> {
    inner: R,
    block_size: usize,
    capacity: usize,
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    blocks: HashMap<u64, Entry>,
    clock: u64,
}

#[derive(Debug)]
struct Entry {
    data: Arc<[u8]>,
    last_used: u64,
}

impl<R: ReadAt> Cached<R> {
    /// The smallest block the cache works with: one sector.
    pub const MIN_BLOCK_SIZE: usize = 512;

    /// Caches up to `capacity` blocks of `block_size` bytes each. Values that
    /// are too small are raised to one block of [`Self::MIN_BLOCK_SIZE`].
    pub fn new(inner: R, block_size: usize, capacity: usize) -> Self {
        Self {
            inner,
            block_size: block_size.max(Self::MIN_BLOCK_SIZE),
            capacity: capacity.max(1),
            state: Mutex::default(),
        }
    }

    /// The source behind the cache.
    pub fn inner(&self) -> &R {
        &self.inner
    }

    fn block(&self, index: u64) -> Result<Arc<[u8]>> {
        {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.clock = state.clock.wrapping_add(1);
            let now = state.clock;
            if let Some(entry) = state.blocks.get_mut(&index) {
                entry.last_used = now;
                return Ok(Arc::clone(&entry.data));
            }
        }

        // Read without holding the lock, so one slow read does not stall
        // every other thread. Two threads may read the same block; the
        // second insert simply replaces the first.
        let data: Arc<[u8]> = self.read_block(index)?.into();

        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.blocks.len() >= self.capacity {
            let oldest = state
                .blocks
                .iter()
                .min_by_key(|(_, e)| e.last_used)
                .map(|(k, _)| *k);
            if let Some(key) = oldest {
                state.blocks.remove(&key);
            }
        }
        let last_used = state.clock;
        state.blocks.insert(
            index,
            Entry {
                data: Arc::clone(&data),
                last_used,
            },
        );
        Ok(data)
    }

    fn read_block(&self, index: u64) -> Result<Vec<u8>> {
        let mut buf = vec![0u8; self.block_size];
        let mut filled = 0usize;
        if let Some(start) = index.checked_mul(to_u64(self.block_size)) {
            while filled < buf.len() {
                let (Some(pos), Some(rest)) =
                    (start.checked_add(to_u64(filled)), buf.get_mut(filled..))
                else {
                    break;
                };
                let n = self.inner.read_at(pos, rest)?;
                if n == 0 {
                    break;
                }
                filled = filled.saturating_add(n);
            }
        }
        buf.truncate(filled);
        Ok(buf)
    }
}

impl<R: ReadAt> ReadAt for Cached<R> {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        let block_size = to_u64(self.block_size);
        let mut done = 0usize;
        while done < buf.len() {
            let Some(pos) = offset.checked_add(to_u64(done)) else {
                break;
            };
            let (Some(index), Some(within)) =
                (pos.checked_div(block_size), pos.checked_rem(block_size))
            else {
                break;
            };
            let block = self.block(index)?;
            let Some(available) = usize::try_from(within).ok().and_then(|w| block.get(w..)) else {
                break;
            };
            let Some(rest) = buf.get_mut(done..) else {
                break;
            };
            let n = copy_prefix(rest, available);
            if n == 0 {
                break;
            }
            done = done.saturating_add(n);
        }
        Ok(done)
    }

    fn size(&self) -> u64 {
        self.inner.size()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::MemSource;

    /// Counts how often the source behind the cache is read.
    struct Counting {
        inner: MemSource,
        reads: AtomicUsize,
    }

    impl Counting {
        fn new(len: usize) -> Self {
            let data = (0..len).map(|i| (i % 251) as u8).collect();
            Self {
                inner: MemSource::new(data),
                reads: AtomicUsize::new(0),
            }
        }
        fn reads(&self) -> usize {
            self.reads.load(Ordering::Relaxed)
        }
    }

    impl ReadAt for Counting {
        fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
            self.reads.fetch_add(1, Ordering::Relaxed);
            self.inner.read_at(offset, buf)
        }
        fn size(&self) -> u64 {
            self.inner.size()
        }
    }

    #[test]
    fn returns_the_same_bytes_as_the_source() {
        let plain = Counting::new(5000);
        let cached = Cached::new(Counting::new(5000), 512, 4);
        for (offset, len) in [
            (0u64, 10usize),
            (500, 30),
            (511, 2),
            (1000, 3000),
            (4990, 50),
        ] {
            let mut a = vec![0u8; len];
            let mut b = vec![0u8; len];
            let na = plain.read_at(offset, &mut a).unwrap();
            let nb = cached.read_at(offset, &mut b).unwrap();
            assert_eq!(na, nb, "length at {offset}");
            assert_eq!(a, b, "bytes at {offset}");
        }
    }

    #[test]
    fn a_second_read_does_not_touch_the_source() {
        let cached = Cached::new(Counting::new(4096), 512, 8);
        let mut buf = [0u8; 100];
        cached.read_exact_at(600, &mut buf).unwrap();
        let after_first = cached.inner().reads();
        cached.read_exact_at(610, &mut buf).unwrap();
        assert_eq!(cached.inner().reads(), after_first);
    }

    #[test]
    fn the_least_recently_used_block_is_dropped() {
        let cached = Cached::new(Counting::new(4096), 512, 2);
        let mut buf = [0u8; 1];
        cached.read_exact_at(0, &mut buf).unwrap(); // block 0
        cached.read_exact_at(512, &mut buf).unwrap(); // block 1
        cached.read_exact_at(0, &mut buf).unwrap(); // block 0 again: now newest
        cached.read_exact_at(1024, &mut buf).unwrap(); // block 2 evicts block 1
        let before = cached.inner().reads();
        cached.read_exact_at(0, &mut buf).unwrap();
        assert_eq!(
            cached.inner().reads(),
            before,
            "block 0 should still be cached"
        );
        cached.read_exact_at(512, &mut buf).unwrap();
        assert!(
            cached.inner().reads() > before,
            "block 1 should have been dropped"
        );
    }

    #[test]
    fn reading_past_the_end_returns_zero() {
        let cached = Cached::new(Counting::new(1000), 512, 2);
        let mut buf = [0u8; 16];
        assert_eq!(cached.read_at(1000, &mut buf).unwrap(), 0);
        assert_eq!(cached.read_at(u64::MAX, &mut buf).unwrap(), 0);
        assert_eq!(cached.read_at(990, &mut buf).unwrap(), 10);
    }

    #[test]
    fn can_be_shared_between_threads() {
        let cached = Arc::new(Cached::new(Counting::new(64 * 1024), 4096, 4));
        let handles: Vec<_> = (0..8u64)
            .map(|t| {
                let cached = Arc::clone(&cached);
                std::thread::spawn(move || {
                    for i in 0..200u64 {
                        let offset = (t * 977 + i * 331) % 60_000;
                        let mut buf = [0u8; 64];
                        cached.read_exact_at(offset, &mut buf).unwrap();
                        assert_eq!(buf[0], (offset % 251) as u8);
                    }
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
    }
}
