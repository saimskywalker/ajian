//! Placing the clusters of several files in the slots they share.
//!
//! First each file on its own: every cluster that holds something to check
//! (an anchor) is looked for in the slots, in order, starting where the
//! file would be if it were in one piece. That gives fixed points. Between
//! two anchors of a file lie clusters that cannot be checked; how many of
//! them there are is known, which slots they take is not. The sweep then
//! hands out the slots between the anchors, all files together: a file
//! keeps the slots while it can, and another takes over when it needs every
//! remaining slot before its next anchor. Done once forwards and once
//! backwards, this gives the latest and the earliest place for every
//! change of owner; when the two agree, the evidence allows only one
//! answer.

use crate::Limits;
use crate::plan::{Plan, Span, Verdict};
use crate::slots::Slots;

/// A file whose anchors were found.
pub(crate) struct Anchored {
    pub(crate) plan: Plan,
    /// File cluster and slot, in order; the first is cluster 0.
    pub(crate) anchors: Vec<(u64, u64)>,
    /// NAL units known from the anchors, in order.
    pub(crate) spans: Vec<Span>,
}

/// Finds the anchors of `plan` for the file whose first cluster is at slot
/// `start`. `foreign` says which slots belong to something else for sure.
pub(crate) fn anchor(
    plan: Plan,
    slots: &Slots<'_>,
    start: u64,
    foreign: &dyn Fn(u64) -> bool,
    limits: &Limits,
) -> Option<Anchored> {
    let evidence = plan.evidence();
    let mut anchors: Vec<(u64, u64)> = Vec::new();
    let mut spans: Vec<Span> = Vec::new();
    let mut found: Vec<Span> = Vec::new();
    let mut fixed = plan.fixed.iter().peekable();
    for &k in &evidence {
        while fixed.next_if(|f| f.0 < k).is_some() {}
        let pinned = fixed.peek().filter(|f| f.0 == k).map(|f| f.1);
        // The latest slot that still leaves room before the next fixed one.
        let latest = fixed
            .peek()
            .map(|f| f.1.saturating_sub(f.0.saturating_sub(k)))
            .unwrap_or(u64::MAX)
            .min(slots.len().saturating_sub(1));
        let earliest = match anchors.last() {
            Some(&(pk, ps)) => ps.checked_add(k.checked_sub(pk)?)?,
            None if k == 0 => start,
            None => return None,
        };
        let mut place = None;
        let mut maybe = false;
        // The first cluster and the clusters of the index have one place.
        let candidates = match pinned {
            Some(slot) => slot..slot.saturating_add(1),
            None if k == 0 => start..start.saturating_add(1),
            None => {
                earliest
                    ..earliest
                        .saturating_add(limits.max_gap)
                        .min(latest.saturating_add(1))
            }
        };
        for slot in candidates {
            if slot < earliest || (slot != start && foreign(slot)) {
                continue;
            }
            let bytes = slots.cluster(slot)?;
            found.clear();
            // Bytes past the cluster, as if the file went on in one piece.
            let ahead = |offset: u64, buf: &mut [u8]| {
                let cs = slots.size;
                let (Some(cluster), Some(at)) = (offset.checked_div(cs), offset.checked_rem(cs))
                else {
                    return false;
                };
                cluster
                    .checked_sub(k)
                    .and_then(|step| slot.checked_add(step))
                    .and_then(|from| slots.read_on(from, at, buf.len()))
                    .is_some_and(|bytes| {
                        buf.copy_from_slice(&bytes);
                        true
                    })
            };
            match plan.verify(k, &bytes, &spans, &mut found, &ahead) {
                Verdict::Fail => {}
                // Only an exact match pins a cluster down. A cluster that
                // merely fits may be here or further on: it is left to the
                // sweep, which checks it again wherever it puts it.
                Verdict::Pass { strong } => {
                    if strong || pinned.is_some() || k == 0 {
                        place = Some(slot);
                    }
                    maybe = true;
                    break;
                }
            }
        }
        match place {
            Some(slot) => {
                anchors.push((k, slot));
                // Anchors come in file order, so the spans stay in order.
                spans.append(&mut found);
            }
            // Nowhere it could be: the file is not all there.
            None if !maybe => return None,
            None => {}
        }
    }
    if anchors.first().map(|a| a.0) != Some(0) {
        return None;
    }
    Some(Anchored {
        plan,
        anchors,
        spans,
    })
}

/// Who gets a slot that no file needs yet, once its owner has stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rule {
    /// Nobody: something else lies there, and the others start as late as
    /// they can. Right when foreign data sits between the files.
    Wait,
    /// The file with the least room to spare. Right when a file has a run
    /// without anything to check in it.
    Fill,
}

/// The slot of every cluster up to the last anchor of each file, or `None`
/// for a file the sweep could not place. `ok` says whether file `f` can
/// have its cluster `k` in slot `s`.
pub(crate) fn sweep(
    files: &[Vec<(u64, u64)>],
    max_span: u64,
    rule: Rule,
    ok: &mut dyn FnMut(usize, u64, u64) -> bool,
) -> Vec<Option<Vec<u64>>> {
    let count = files.len();
    let mut failed = vec![false; count];
    let mut marks: Vec<(u64, usize, u64)> = files
        .iter()
        .enumerate()
        .flat_map(|(f, anchors)| anchors.iter().map(move |&(k, s)| (s, f, k)))
        .collect();
    marks.sort_unstable();
    for pair in marks.windows(2) {
        if let [a, b] = pair
            && a.0 == b.0
        {
            for f in [a.1, b.1] {
                if let Some(flag) = failed.get_mut(f) {
                    *flag = true;
                }
            }
        }
    }
    let mark_slots: Vec<u64> = marks.iter().map(|m| m.0).collect();
    let (Some(&lo), Some(&hi)) = (mark_slots.first(), mark_slots.last()) else {
        return vec![None; count];
    };
    if hi.saturating_sub(lo) > max_span {
        return vec![None; count];
    }
    let mut next = vec![0u64; count];
    let mut upcoming = vec![0usize; count];
    let mut placed: Vec<Vec<u64>> = vec![Vec::new(); count];
    let mut owner: Option<usize> = None;
    let mut mark = marks.iter().peekable();
    let mut slot = lo;
    while slot <= hi {
        let mut was_mark = false;
        while let Some(&(_, f, k)) = mark.next_if(|m| m.0 == slot) {
            was_mark = true;
            let (Some(n), Some(u), Some(p), Some(bad)) = (
                next.get_mut(f),
                upcoming.get_mut(f),
                placed.get_mut(f),
                failed.get_mut(f),
            ) else {
                continue;
            };
            if *bad {
                continue;
            }
            if *n != k {
                *bad = true;
                continue;
            }
            p.push(slot);
            *n = k.saturating_add(1);
            *u = u.saturating_add(1);
            owner = Some(f);
        }
        if !was_mark {
            // Who needs this slot: a file needs every slot left before its
            // next anchor when its remaining clusters fill them exactly.
            let mut tight: Option<usize> = None;
            let mut tight_count = 0usize;
            let mut slack: Vec<Option<u64>> = vec![None; count];
            for f in 0..count {
                if failed.get(f) != Some(&false) || next.get(f) == Some(&0) {
                    continue;
                }
                let Some(&(k2, s2)) = upcoming.get(f).and_then(|&u| files.get(f)?.get(u)) else {
                    continue;
                };
                let need = k2.saturating_sub(next.get(f).copied().unwrap_or(k2));
                if need == 0 {
                    continue;
                }
                let marks_between = mark_slots
                    .partition_point(|&m| m < s2)
                    .saturating_sub(mark_slots.partition_point(|&m| m < slot));
                let room = s2
                    .saturating_sub(slot)
                    .saturating_sub(u64::try_from(marks_between).unwrap_or(u64::MAX));
                if need > room {
                    if let Some(flag) = failed.get_mut(f) {
                        *flag = true;
                    }
                    continue;
                }
                if let Some(entry) = slack.get_mut(f) {
                    *entry = Some(room.saturating_sub(need));
                }
                if need == room {
                    tight = Some(f);
                    tight_count = tight_count.saturating_add(1);
                }
            }
            let chosen = if tight_count > 1 {
                for (f, flag) in failed.iter_mut().enumerate() {
                    if slack.get(f).is_some_and(Option::is_some) {
                        *flag = true;
                    }
                }
                None
            } else if let Some(f) = tight {
                let k = next.get(f).copied().unwrap_or(0);
                if ok(f, k, slot) {
                    Some(f)
                } else {
                    if let Some(flag) = failed.get_mut(f) {
                        *flag = true;
                    }
                    None
                }
            } else {
                // The owner goes on; when it cannot, what the rule says.
                let mut order: Vec<(u64, usize)> = slack
                    .iter()
                    .enumerate()
                    .filter_map(|(f, s)| Some((s.as_ref().copied()?, f)))
                    .filter(|&(_, f)| rule == Rule::Fill || Some(f) == owner)
                    .map(|(s, f)| {
                        (
                            if Some(f) == owner {
                                0
                            } else {
                                s.saturating_add(1)
                            },
                            f,
                        )
                    })
                    .collect();
                order.sort_unstable();
                order
                    .into_iter()
                    .map(|(_, f)| f)
                    .find(|&f| ok(f, next.get(f).copied().unwrap_or(0), slot))
            };
            if let Some(f) = chosen
                && let (Some(n), Some(p)) = (next.get_mut(f), placed.get_mut(f))
            {
                p.push(slot);
                *n = n.saturating_add(1);
                owner = Some(f);
            }
        }
        let Some(after) = slot.checked_add(1) else {
            break;
        };
        slot = after;
    }
    files
        .iter()
        .zip(placed)
        .zip(failed)
        .map(|((anchors, placed), failed)| {
            let last = anchors.last()?.0;
            (!failed && u64::try_from(placed.len()).ok() == last.checked_add(1)).then_some(placed)
        })
        .collect()
}

/// [`sweep`] run from the far end: every change of owner as early as the
/// evidence allows.
pub(crate) fn sweep_back(
    files: &[Vec<(u64, u64)>],
    max_span: u64,
    rule: Rule,
    ok: &mut dyn FnMut(usize, u64, u64) -> bool,
) -> Vec<Option<Vec<u64>>> {
    let top = files
        .iter()
        .filter_map(|anchors| anchors.iter().map(|a| a.1).max())
        .max()
        .unwrap_or(0);
    let lasts: Vec<u64> = files.iter().map(|a| a.last().map_or(0, |l| l.0)).collect();
    let mirrored: Vec<Vec<(u64, u64)>> = files
        .iter()
        .zip(&lasts)
        .map(|(anchors, &last)| {
            anchors
                .iter()
                .rev()
                .map(|&(k, s)| (last.saturating_sub(k), top.saturating_sub(s)))
                .collect()
        })
        .collect();
    let mut back = |f: usize, k: u64, s: u64| {
        let last = lasts.get(f).copied().unwrap_or(0);
        ok(f, last.saturating_sub(k), top.saturating_sub(s))
    };
    sweep(&mirrored, max_span, rule, &mut back)
        .into_iter()
        .map(|placed| placed.map(|p| p.into_iter().rev().map(|s| top.saturating_sub(s)).collect()))
        .collect()
}
