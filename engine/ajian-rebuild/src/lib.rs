//! Put back MP4 and QuickTime files that lie in many pieces, guided by
//! their own index.
//!
//! A camera writes `ftyp`, then `mdat` with the media, then `moov`, the
//! index, which says at which offset in the file every chunk of media
//! starts and how long every sample is. When two recordings are written at
//! the same time, their clusters interleave; once deleted, a filesystem
//! like FAT forgets which cluster belonged to which. This crate finds them
//! again without decoding anything:
//!
//! 1. From the first cluster of a file (where `ftyp` is), read the top-level
//!    boxes up to `mdat`; its size says where `moov` starts in the file.
//!    Look for that `moov` in the free clusters that follow, in one piece or
//!    in two, and accept it only when its whole box tree is sound and every
//!    chunk lies inside `mdat`. A file with `moov` first has it right there.
//! 2. The index gives the exact file offset of every video sample. For
//!    H.264 and H.265 a sample is a row of NAL units, each after its length,
//!    so a cluster that holds the start of a sample can be checked: the
//!    lengths must chain to exactly the end of the sample, each NAL header
//!    must be valid, and no NAL unit may contain `00 00 00`, `00 00 01` or
//!    `00 00 02`. Such clusters are found one by one in the free clusters
//!    that follow.
//! 3. The clusters between are handed out to all files together, and only
//!    a placement that the evidence allows in one way only is returned.
//!
//! The result is the list of extents of each file, or nothing when the
//! index is missing, damaged or the evidence leaves a choice. Every loop
//! and every read is bounded by [`Limits`].

#![cfg_attr(
    test,
    allow(clippy::arithmetic_side_effects, clippy::cast_possible_truncation)
)]

use ajian_io::ReadAt;
use ajian_model::Extent;

mod assign;
mod index;
mod plan;
mod slots;

use assign::Anchored;
use slots::Slots;

/// Bounds on the work done for one call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    /// The largest `moov` that is read, in bytes.
    pub max_index: u64,
    /// How many samples all tracks of one file may have together.
    pub max_samples: u64,
    /// How many free clusters past where a file would continue in one piece
    /// are searched for its next checkable cluster.
    pub max_gap: u64,
    /// How many free clusters may lie between the first and the last
    /// cluster of the files.
    pub max_span: u64,
    /// How many bytes are read in all, counted in whole clusters.
    pub max_read: u64,
    /// How many ways of putting together an index in two pieces are tried,
    /// over all files.
    pub max_index_tries: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_index: 64 << 20,
            max_samples: 1 << 20,
            max_gap: 1 << 16,
            max_span: 1 << 24,
            max_read: 16 << 30,
            max_index_tries: 1 << 15,
        }
    }
}

/// A file put back together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rebuilt {
    /// Where its bytes are, in file order. Together they hold exactly
    /// `len` bytes.
    pub extents: Vec<Extent>,
    /// Its length, from its own boxes.
    pub len: u64,
}

/// Puts back the MP4 or QuickTime files that start at `starts`.
///
/// The files lie in clusters of `cluster_size` bytes counted from
/// `data_offset`, inside `free`: the space no other file is known to use.
/// Files that were written at the same time should be given together, so
/// that what is learned about one helps place the other. The answer has one
/// entry per start, `None` where the file could not be put back with
/// certainty.
#[must_use]
pub fn rebuild_mp4(
    source: &dyn ReadAt,
    starts: &[u64],
    cluster_size: u64,
    data_offset: u64,
    free: &[Extent],
    limits: &Limits,
) -> Vec<Option<Rebuilt>> {
    let mut out = vec![None; starts.len()];
    if !(512..=(16 << 20)).contains(&cluster_size) {
        return out;
    }
    let Some(slots) = Slots::new(
        source,
        cluster_size,
        data_offset,
        free,
        limits.max_read.checked_div(cluster_size).unwrap_or(0),
        limits.max_index_tries,
    ) else {
        return out;
    };
    let first: Vec<Option<u64>> = starts.iter().map(|&start| slots.slot_at(start)).collect();
    let foreign = |slot: u64| first.contains(&Some(slot));

    // Each file on its own: its index and its checkable clusters.
    let mut files: Vec<(usize, Anchored)> = Vec::new();
    for (number, start) in first.iter().enumerate() {
        let Some(start) = *start else { continue };
        if first.iter().take(number).any(|other| *other == Some(start)) {
            continue;
        }
        let found = plan::find(&slots, start, limits, &mut |plan| {
            assign::anchor(plan, &slots, start, &foreign, limits)
        });
        if let Some(found) = found {
            files.push((number, found));
        }
    }
    if files.is_empty() {
        return out;
    }

    // All files together: the clusters between the anchors.
    let anchors: Vec<Vec<(u64, u64)>> = files.iter().map(|(_, f)| f.anchors.clone()).collect();
    let mut cache = Cache::default();
    let mut ok = |f: usize, k: u64, slot: u64| -> bool {
        let Some((_, file)) = files.get(f) else {
            return false;
        };
        let mut found = Vec::new();
        cache.get(&slots, slot).is_some_and(|bytes| {
            file.plan
                .verify(k, bytes, &file.spans, &mut found, &|_, _| false)
                != plan::Verdict::Fail
        })
    };
    // Each rule once forwards and once backwards; a file is placed where
    // both directions agree. The rule that places more files is kept.
    let mut placed: Vec<Option<Vec<u64>>> = Vec::new();
    for rule in [assign::Rule::Wait, assign::Rule::Fill] {
        let forward = assign::sweep(&anchors, limits.max_span, rule, &mut ok);
        let backward = assign::sweep_back(&anchors, limits.max_span, rule, &mut ok);
        let agreed: Vec<Option<Vec<u64>>> = forward
            .into_iter()
            .zip(backward)
            .map(|(a, b)| a.filter(|a| Some(a) == b.as_ref()))
            .collect();
        if agreed.iter().flatten().count() > placed.iter().flatten().count() {
            placed = agreed;
        }
    }
    placed.resize(files.len(), None);

    // After the last anchor: the free slots nobody else has, in order.
    let mut used: std::collections::BTreeSet<u64> = anchors.iter().flatten().map(|a| a.1).collect();
    used.extend(placed.iter().flatten().flatten().copied());
    for (f, (_, file)) in files.iter().enumerate() {
        let Some(Some(slots_of)) = placed.get_mut(f) else {
            continue;
        };
        let mut next = slots_of.last().and_then(|s| s.checked_add(1));
        let have = u64::try_from(slots_of.len()).unwrap_or(u64::MAX);
        for k in have..file.plan.clusters() {
            let found = next.and_then(|from| {
                let to = from.saturating_add(limits.max_gap).min(slots.len());
                (from..to).find(|&s| !used.contains(&s) && ok(f, k, s))
            });
            match found {
                Some(slot) => {
                    slots_of.push(slot);
                    used.insert(slot);
                    next = slot.checked_add(1);
                }
                None => {
                    next = None;
                    break;
                }
            }
        }
        if next.is_none()
            && let Some(entry) = placed.get_mut(f)
        {
            *entry = None;
        }
    }

    for ((number, file), placed) in files.iter().zip(placed) {
        if let (Some(entry), Some(placed)) = (out.get_mut(*number), placed) {
            *entry = extents(&slots, &placed, file.plan.len).map(|extents| Rebuilt {
                extents,
                len: file.plan.len,
            });
        }
    }
    out
}

/// The last cluster read, kept for the files that look at it in turn.
#[derive(Default)]
struct Cache {
    slot: Option<u64>,
    bytes: Vec<u8>,
}

impl Cache {
    fn get(&mut self, slots: &Slots<'_>, slot: u64) -> Option<&[u8]> {
        if self.slot != Some(slot) {
            self.slot = None;
            self.bytes = slots.cluster(slot)?;
            self.slot = Some(slot);
        }
        Some(&self.bytes)
    }
}

/// The extents of clusters in `placed` slots, joined where they touch and
/// cut to `len` bytes.
fn extents(slots: &Slots<'_>, placed: &[u64], len: u64) -> Option<Vec<Extent>> {
    let mut out: Vec<Extent> = Vec::new();
    let mut left = len;
    for &slot in placed {
        let offset = slots.offset(slot)?;
        let take = slots.size.min(left);
        if take == 0 {
            break;
        }
        left = left.saturating_sub(take);
        match out.last_mut() {
            Some(last) if last.end() == Some(offset) => last.len = last.len.saturating_add(take),
            _ => out.push(Extent::new(offset, take)),
        }
    }
    (left == 0).then_some(out)
}
