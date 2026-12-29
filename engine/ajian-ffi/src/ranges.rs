//! Sets of byte ranges, to say which parts of a source were read and which
//! could not be.

use std::collections::BTreeMap;

/// More ranges than this are not kept: a drive that is bad in this many
/// places is not worth more memory.
const MAX_RANGES: usize = 1 << 18;

/// Byte ranges that do not touch each other, by start.
#[derive(Debug, Default)]
pub(crate) struct Ranges {
    ranges: BTreeMap<u64, u64>,
    total: u64,
}

impl Ranges {
    /// Adds the bytes from `start` up to `end`.
    pub(crate) fn add(&mut self, start: u64, end: u64) {
        if start >= end {
            return;
        }
        let (mut start, mut end) = (start, end);
        // Everything it touches becomes one range with it.
        while let Some((&from, &to)) = self.ranges.range(..=end).next_back() {
            if to < start {
                break;
            }
            self.ranges.remove(&from);
            self.total = self.total.saturating_sub(to.saturating_sub(from));
            start = start.min(from);
            end = end.max(to);
        }
        if self.ranges.len() < MAX_RANGES {
            self.ranges.insert(start, end);
            self.total = self.total.saturating_add(end.saturating_sub(start));
        }
    }

    /// Takes the bytes from `start` up to `end` out. Returns whether any
    /// were in the set.
    pub(crate) fn remove(&mut self, start: u64, end: u64) -> bool {
        let mut any = false;
        if start >= end {
            return any;
        }
        while let Some((&from, &to)) = self.ranges.range(..end).next_back() {
            if to <= start {
                break;
            }
            any = true;
            self.ranges.remove(&from);
            self.total = self.total.saturating_sub(to.saturating_sub(from));
            // What sticks out on either side stays. The part behind is put
            // back first and lies past `end`, so the search does not meet it
            // again.
            self.add(end, to);
            self.add(from, start.min(to));
            if from <= start {
                break;
            }
        }
        any
    }

    /// Whether any byte from `start` up to `end` is in the set.
    pub(crate) fn touches(&self, start: u64, end: u64) -> bool {
        start < end
            && self
                .ranges
                .range(..end)
                .next_back()
                .is_some_and(|(_, &to)| to > start)
    }

    /// The parts from `start` up to `end` that are not in the set, in order.
    pub(crate) fn missing(&self, start: u64, end: u64) -> Vec<(u64, u64)> {
        let mut missing = Vec::new();
        if start >= end {
            return missing;
        }
        let mut at = start;
        // The range that holds or comes before `start` may reach into it.
        let before = self.ranges.range(..=start).next_back();
        if let Some((_, &to)) = before {
            at = at.max(to);
        }
        for (&from, &to) in self.ranges.range(start..end) {
            if from > at {
                missing.push((at, from));
            }
            at = at.max(to);
        }
        if at < end {
            missing.push((at, end));
        }
        missing
    }

    /// How many bytes the set holds.
    pub(crate) fn total(&self) -> u64 {
        self.total
    }
}

/// Ranges that failed to read, the smallest ones only: a range that holds
/// another one of these fails because of that one.
#[derive(Debug, Default)]
pub(crate) struct Failures {
    /// By start. None holds another, so their ends ascend as well.
    ranges: BTreeMap<u64, u64>,
    /// How far each was read in pieces since, by its start.
    read: BTreeMap<u64, u64>,
}

impl Failures {
    pub(crate) fn add(&mut self, start: u64, end: u64) {
        if start >= end || self.within(start, end) {
            return;
        }
        while let Some((&from, &to)) = self.ranges.range(..=start).next_back() {
            if to < end {
                break;
            }
            self.ranges.remove(&from);
            self.read.remove(&from);
        }
        if self.ranges.len() < MAX_RANGES {
            self.ranges.insert(start, end);
        }
    }

    /// Notes that the bytes from `start` up to `end` were read. A range that
    /// came in pieces after all, one behind the other, is forgotten: whatever
    /// was wrong has passed.
    pub(crate) fn came(&mut self, start: u64, end: u64) {
        let mut before = end;
        while let Some((&from, &to)) = self.ranges.range(..before).next_back() {
            if to <= start {
                break;
            }
            before = from;
            let read = self.read.get(&from).copied().unwrap_or(from);
            if start > read || end <= read {
                continue;
            }
            if end >= to {
                self.ranges.remove(&from);
                self.read.remove(&from);
            } else {
                self.read.insert(from, end);
            }
        }
    }

    /// Whether something that failed lies completely between `start` and
    /// `end`: then reading all of that fails, too.
    pub(crate) fn within(&self, start: u64, end: u64) -> bool {
        let first = self.ranges.range(start..).next();
        first.is_some_and(|(_, &to)| to <= end)
    }

    /// Whether something that failed has a byte between `start` and `end`.
    /// The rest of it may be what is bad.
    pub(crate) fn touches(&self, start: u64, end: u64) -> bool {
        let last = self.ranges.range(..end).next_back();
        last.is_some_and(|(_, &to)| to > start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_smallest_failures_are_kept() {
        let mut failed = Failures::default();
        failed.add(0, 100);
        assert!(failed.within(0, 100) && failed.within(0, 200));
        // A part of it may be fine.
        assert!(!failed.within(0, 99) && failed.touches(0, 1));
        failed.add(40, 60);
        failed.add(50, 70);
        failed.add(30, 90);
        assert_eq!(
            failed.ranges.into_iter().collect::<Vec<_>>(),
            [(40, 60), (50, 70)]
        );
    }

    #[test]
    fn a_range_that_came_in_pieces_is_forgotten() {
        let mut failed = Failures::default();
        failed.add(0, 100);
        failed.add(50, 160);
        failed.came(0, 40);
        failed.came(60, 100);
        // The bytes from 40 on are missing.
        assert!(failed.within(0, 100));
        failed.came(40, 70);
        failed.came(70, 110);
        assert!(!failed.within(0, 100) && failed.within(50, 160));
        failed.came(110, 200);
        assert!(!failed.touches(0, 200));
        assert!(failed.read.is_empty());
    }

    #[test]
    fn failures_match_a_plain_list() {
        let mut failed = Failures::default();
        let mut list: Vec<(u64, u64)> = Vec::new();
        let mut seed = 3u64;
        let mut next = |limit: u64| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(11);
            (seed >> 33) % limit
        };
        for _ in 0..200 {
            for _ in 0..50 {
                let start = next(200);
                let end = start + 1 + next(20);
                let within = list.iter().any(|&(a, b)| a >= start && b <= end);
                let touches = list.iter().any(|&(a, b)| a < end && b > start);
                assert_eq!(failed.within(start, end), within);
                assert_eq!(failed.touches(start, end), touches);
            }
            let start = next(200);
            let end = start + 1 + next(20);
            failed.add(start, end);
            if !list.iter().any(|&(a, b)| a >= start && b <= end) {
                list.retain(|&(a, b)| a > start || b < end);
                list.push((start, end));
            }
        }
    }

    fn all(ranges: &Ranges) -> Vec<(u64, u64)> {
        ranges.ranges.iter().map(|(&a, &b)| (a, b)).collect()
    }

    #[test]
    fn ranges_that_touch_become_one() {
        let mut set = Ranges::default();
        set.add(10, 20);
        set.add(30, 40);
        set.add(5, 5);
        assert_eq!((all(&set), set.total()), (vec![(10, 20), (30, 40)], 20));
        set.add(20, 25);
        assert_eq!(all(&set), [(10, 25), (30, 40)]);
        set.add(0, 100);
        assert_eq!((all(&set), set.total()), (vec![(0, 100)], 100));
    }

    #[test]
    fn a_part_taken_out_leaves_the_rest() {
        let mut set = Ranges::default();
        set.add(0, 100);
        assert!(set.remove(40, 60));
        assert_eq!((all(&set), set.total()), (vec![(0, 40), (60, 100)], 80));
        assert!(!set.remove(40, 60));
        assert!(set.remove(30, 70));
        assert_eq!(all(&set), [(0, 30), (70, 100)]);
        assert!(set.remove(0, 1000));
        assert_eq!((all(&set), set.total()), (vec![], 0));
    }

    /// Against a plain list of bytes, for many overlapping operations.
    #[test]
    fn it_matches_a_list_of_bytes() {
        let mut set = Ranges::default();
        let mut bytes = [false; 64];
        let mut seed = 7u64;
        let mut next = |limit: u64| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(11);
            (seed >> 33) % limit
        };
        for round in 0..5000 {
            let (a, b) = (next(64), next(65));
            let part = usize::try_from(a).unwrap()..usize::try_from(b.max(a)).unwrap();
            assert_eq!(set.touches(a, b), bytes[part.clone()].contains(&true));
            if next(2) == 0 {
                set.add(a, b);
                bytes[part].fill(true);
            } else {
                let any = bytes[part.clone()].contains(&true);
                assert_eq!(set.remove(a, b), any, "round {round}");
                bytes[part].fill(false);
            }
            let total = bytes.iter().filter(|b| **b).count();
            assert_eq!(set.total(), total as u64, "round {round}");
            let missing: u64 = set.missing(0, 64).iter().map(|(a, b)| b - a).sum();
            assert_eq!(missing, 64 - total as u64, "round {round}");
        }
    }
}
