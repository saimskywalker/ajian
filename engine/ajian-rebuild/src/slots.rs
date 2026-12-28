//! The free clusters of a volume, numbered in disk order.
//!
//! A file written into free space takes the next free clusters, skipping
//! the ones in use. Counting only free clusters ("slots") turns such a file
//! into runs of consecutive slots, with gaps only where another file wrote
//! in between.

use std::cell::Cell;

use ajian_io::ReadAt;
use ajian_model::Extent;

/// Consecutive free clusters.
#[derive(Debug, Clone, Copy)]
struct Run {
    /// The number of the first slot.
    slot: u64,
    /// The number of the first cluster, counted from the data offset.
    cluster: u64,
    count: u64,
}

/// The free clusters, and a budget for reading them.
pub(crate) struct Slots<'a> {
    source: &'a dyn ReadAt,
    /// The cluster size in bytes.
    pub(crate) size: u64,
    data_offset: u64,
    runs: Vec<Run>,
    total: u64,
    reads_left: Cell<u64>,
    tries_left: Cell<u64>,
}

impl<'a> Slots<'a> {
    /// The whole clusters inside `free`. `None` when the cluster size cannot
    /// be used.
    pub(crate) fn new(
        source: &'a dyn ReadAt,
        size: u64,
        data_offset: u64,
        free: &[Extent],
        max_reads: u64,
        max_tries: u64,
    ) -> Option<Self> {
        usize::try_from(size).ok()?;
        let mut spans: Vec<(u64, u64)> = free
            .iter()
            .filter_map(|extent| {
                let end = extent.end()?.min(source.size());
                let first = extent.offset.max(data_offset).checked_sub(data_offset)?;
                let first = first.div_ceil(size);
                let last = end.checked_sub(data_offset)?.checked_div(size)?;
                (last > first).then_some((first, last))
            })
            .collect();
        spans.sort_unstable();
        let mut runs: Vec<Run> = Vec::new();
        let mut total = 0u64;
        for (first, last) in spans {
            let (first, slot) = match runs.last_mut() {
                Some(run) => {
                    let run_end = run.cluster.saturating_add(run.count);
                    if first <= run_end {
                        // Touching or overlapping: one run.
                        let grow = last.saturating_sub(run_end);
                        run.count = run.count.saturating_add(grow);
                        total = total.saturating_add(grow);
                        continue;
                    }
                    (first, total)
                }
                None => (first, 0),
            };
            let count = last.saturating_sub(first);
            runs.push(Run {
                slot,
                cluster: first,
                count,
            });
            total = total.saturating_add(count);
        }
        Some(Self {
            source,
            size,
            data_offset,
            runs,
            total,
            reads_left: Cell::new(max_reads),
            tries_left: Cell::new(max_tries),
        })
    }

    /// How many slots there are.
    pub(crate) fn len(&self) -> u64 {
        self.total
    }

    /// Whether the read budget is used up.
    pub(crate) fn exhausted(&self) -> bool {
        self.reads_left.get() == 0
    }

    /// Takes one try from the budget for putting an index together.
    pub(crate) fn take_try(&self) -> bool {
        let left = self.tries_left.get();
        self.tries_left.set(left.saturating_sub(1));
        left > 0
    }

    /// The slot whose cluster starts at `offset`.
    pub(crate) fn slot_at(&self, offset: u64) -> Option<u64> {
        let rel = offset.checked_sub(self.data_offset)?;
        if rel.checked_rem(self.size)? != 0 {
            return None;
        }
        let cluster = rel.checked_div(self.size)?;
        let index = self
            .runs
            .partition_point(|run| run.cluster <= cluster)
            .checked_sub(1)?;
        let run = self.runs.get(index)?;
        let within = cluster.checked_sub(run.cluster)?;
        (within < run.count).then(|| run.slot.saturating_add(within))
    }

    /// Where the cluster of `slot` starts in the source.
    pub(crate) fn offset(&self, slot: u64) -> Option<u64> {
        let index = self
            .runs
            .partition_point(|run| run.slot <= slot)
            .checked_sub(1)?;
        let run = self.runs.get(index)?;
        let within = slot.checked_sub(run.slot)?;
        if within >= run.count {
            return None;
        }
        run.cluster
            .checked_add(within)?
            .checked_mul(self.size)?
            .checked_add(self.data_offset)
    }

    /// Reads `buf.len()` bytes from `at` bytes into the cluster of `slot`.
    /// Fails when the read budget is used up.
    pub(crate) fn read(&self, slot: u64, at: u64, buf: &mut [u8]) -> bool {
        let left = self.reads_left.get();
        if left == 0 {
            return false;
        }
        self.reads_left.set(left.saturating_sub(1));
        let fits = u64::try_from(buf.len())
            .ok()
            .and_then(|len| at.checked_add(len))
            .is_some_and(|end| end <= self.size);
        fits && self
            .offset(slot)
            .and_then(|start| start.checked_add(at))
            .is_some_and(|pos| self.source.read_exact_at(pos, buf).is_ok())
    }

    /// The whole cluster of `slot`.
    pub(crate) fn cluster(&self, slot: u64) -> Option<Vec<u8>> {
        let mut buf = vec![0u8; usize::try_from(self.size).ok()?];
        self.read(slot, 0, &mut buf).then_some(buf)
    }

    /// `len` bytes that start `at` bytes into the cluster of `slot` and go
    /// on through the following slots. Fails, before allocating or spending
    /// the budget, when the read goes past the last slot or needs more
    /// clusters than the budget has left.
    pub(crate) fn read_on(&self, slot: u64, at: u64, len: usize) -> Option<Vec<u8>> {
        let mut slot = slot.checked_add(at.checked_div(self.size)?)?;
        let mut at = at.checked_rem(self.size)?;
        let clusters = match len {
            0 => 0,
            _ => at
                .checked_add(u64::try_from(len).ok()?)?
                .div_ceil(self.size),
        };
        if clusters > self.reads_left.get() || slot.checked_add(clusters)? > self.total {
            return None;
        }
        let mut out = vec![0u8; len];
        let mut done = 0usize;
        while done < len {
            let room = usize::try_from(self.size.checked_sub(at)?).ok()?;
            let take = room.min(len.checked_sub(done)?);
            let part = out.get_mut(done..done.checked_add(take)?)?;
            if !self.read(slot, at, part) {
                return None;
            }
            done = done.checked_add(take)?;
            slot = slot.checked_add(1)?;
            at = 0;
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ajian_io::MemSource;

    #[test]
    fn free_space_becomes_numbered_slots() {
        let source = MemSource::new((0..=255u8).cycle().take(64 * 100).collect());
        // Clusters of 64 bytes from offset 16: free are clusters 2..5 and
        // 7..9, plus a partial cluster that does not count.
        let free = [
            Extent::new(16 + 2 * 64, 3 * 64),
            Extent::new(16 + 7 * 64, 2 * 64 + 10),
            Extent::new(16 + 5 * 64, 20),
        ];
        let slots = Slots::new(&source, 64, 16, &free, 100, 0).unwrap();
        assert_eq!(slots.len(), 5);
        assert_eq!(slots.offset(0), Some(16 + 2 * 64));
        assert_eq!(slots.offset(3), Some(16 + 7 * 64));
        assert_eq!(slots.offset(5), None);
        assert_eq!(slots.slot_at(16 + 8 * 64), Some(4));
        assert_eq!(slots.slot_at(16 + 6 * 64), None);
        assert_eq!(slots.slot_at(17 + 8 * 64), None);
        let bytes = slots.read_on(2, 60, 8).unwrap();
        let first = (16 + 4 * 64 + 60) % 256;
        let second = (16 + 7 * 64) % 256;
        assert_eq!(
            bytes[..4],
            [first, first + 1, first + 2, first + 3].map(|b| b as u8)
        );
        assert_eq!(bytes[4], second as u8);
    }

    #[test]
    fn the_read_budget_runs_out() {
        let source = MemSource::new(vec![0; 1024]);
        let slots = Slots::new(&source, 512, 0, &[Extent::new(0, 1024)], 2, 0).unwrap();
        assert!(slots.cluster(0).is_some());
        assert!(slots.cluster(1).is_some());
        assert!(slots.cluster(0).is_none());
        assert!(slots.exhausted());
    }

    #[test]
    fn a_read_that_cannot_fit_spends_nothing() {
        // Eight slots, a budget of four clusters.
        let source = MemSource::new(vec![0; 4096]);
        let slots = Slots::new(&source, 512, 0, &[Extent::new(0, 4096)], 4, 0).unwrap();
        // Past the last slot, and more clusters than the budget has left:
        // refused before any cluster is read.
        assert!(slots.read_on(6, 0, 3 * 512).is_none());
        assert!(slots.read_on(0, 0, 5 * 512).is_none());
        assert!(slots.read_on(0, 0, usize::MAX).is_none());
        // The whole budget is still there: this read takes three clusters.
        assert_eq!(slots.read_on(0, 100, 2 * 512).map(|b| b.len()), Some(1024));
        assert!(!slots.exhausted());
        assert_eq!(slots.read_on(1, 0, 0), Some(Vec::new()));
    }
}
