//! What is known about one file before its pieces are placed: its length,
//! bytes known exactly (the box headers and the index), and where its video
//! samples start. From that, whether a cluster read from the disk can be a
//! given cluster of the file.

use crate::Limits;
use crate::index::{self, Start, be32, be64};
use crate::slots::Slots;

/// The largest `ftyp` taken as real.
const MAX_FTYP: u64 = 4096;
/// How many top-level boxes are read before `mdat` or after `moov`.
const MAX_TOP: usize = 16;
/// How many places that look like the index are tried for one file.
const MAX_INDEX_CANDIDATES: usize = 8;
/// How many bytes past the first piece of a broken index are read to find
/// its second piece.
const MAX_INDEX_WINDOW: u64 = 4 << 20;
/// How many NAL units of one sample are followed inside one cluster.
const MAX_NALS: usize = 4096;

/// Boxes that may stand at the top level next to `mdat` and `moov`.
const SIDE_BOXES: [&[u8; 4]; 7] = [
    b"free", b"skip", b"wide", b"uuid", b"pdin", b"meta", b"udta",
];

/// Bytes of the file known exactly.
#[derive(Debug)]
struct Known {
    offset: u64,
    bytes: Vec<u8>,
}

/// A file before its pieces are placed.
#[derive(Debug)]
pub(crate) struct Plan {
    /// The file's length in bytes.
    pub(crate) len: u64,
    /// The cluster size.
    cs: u64,
    known: Vec<Known>,
    starts: Vec<Start>,
    /// Clusters of the index whose slots are already known, in order.
    pub(crate) fixed: Vec<(u64, u64)>,
}

/// What a cluster read from the disk says about being a cluster of the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// It cannot be.
    Fail,
    /// It fits. `strong` when an exact match proves it: known bytes, or a
    /// chain of NAL lengths that ends exactly where its sample ends.
    Pass { strong: bool },
}

/// Bytes `[start, end)` of the file that lie inside a NAL unit.
pub(crate) type Span = (u64, u64);

impl Plan {
    /// How many clusters the file covers.
    pub(crate) fn clusters(&self) -> u64 {
        self.len.div_ceil(self.cs)
    }

    /// The clusters that hold something to check, in order.
    pub(crate) fn evidence(&self) -> Vec<u64> {
        let mut out: Vec<u64> = Vec::new();
        for known in &self.known {
            let end = known.offset.saturating_add(len64(&known.bytes));
            let first = known.offset.checked_div(self.cs).unwrap_or(0);
            let last = end.saturating_sub(1).checked_div(self.cs).unwrap_or(0);
            out.extend(first..=last);
        }
        for start in &self.starts {
            let head = start.offset.saturating_add(start.nal.header_len());
            let head = head.saturating_add(u64::from(start.nal.len_size));
            let cluster = start.offset.checked_div(self.cs).unwrap_or(0);
            if head.saturating_sub(1).checked_div(self.cs) == Some(cluster) {
                out.push(cluster);
            }
        }
        out.retain(|&k| k < self.clusters());
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Whether `bytes` can be cluster `k` of the file. `spans` are the NAL
    /// units already known to run into it; NAL units found here that run
    /// past it are added to `found`. `ahead` reads the file's bytes past the
    /// cluster as if the file went on in one piece; a sample whose NAL
    /// lengths chain on there to its exact end makes the match strong.
    pub(crate) fn verify(
        &self,
        k: u64,
        bytes: &[u8],
        spans: &[Span],
        found: &mut Vec<Span>,
        ahead: &dyn Fn(u64, &mut [u8]) -> bool,
    ) -> Verdict {
        let Some((lo, hi)) = self.range(k) else {
            return Verdict::Fail;
        };
        let Some(bytes) = usize::try_from(hi.saturating_sub(lo))
            .ok()
            .and_then(|n| bytes.get(..n))
        else {
            return Verdict::Fail;
        };
        let mut strong = false;
        for known in &self.known {
            let end = known.offset.saturating_add(len64(&known.bytes));
            let (from, to) = (known.offset.max(lo), end.min(hi));
            if from >= to {
                continue;
            }
            let want = slice(
                &known.bytes,
                from.saturating_sub(known.offset),
                to.saturating_sub(known.offset),
            );
            let got = slice(bytes, from.saturating_sub(lo), to.saturating_sub(lo));
            if want.is_none() || want != got {
                return Verdict::Fail;
            }
            strong |= to.saturating_sub(from) >= 8;
        }
        if !self.payload_ok(k, bytes, spans) {
            return Verdict::Fail;
        }
        let first = self.starts.partition_point(|start| start.offset < lo);
        for start in self.starts.get(first..).unwrap_or_default() {
            if start.offset >= hi {
                break;
            }
            match follow(start, lo, hi, bytes, found, ahead) {
                Some(exact) => strong |= exact,
                None => return Verdict::Fail,
            }
        }
        Verdict::Pass { strong }
    }

    /// Whether the NAL units in `spans` are free of what a NAL unit can
    /// never hold (two zero bytes and then 0, 1 or 2) inside cluster `k`.
    fn payload_ok(&self, k: u64, bytes: &[u8], spans: &[Span]) -> bool {
        let Some((lo, hi)) = self.range(k) else {
            return false;
        };
        let first = spans.partition_point(|span| span.1 <= lo);
        for span in spans.get(first..).unwrap_or_default() {
            if span.0 >= hi {
                break;
            }
            let from = span.0.max(lo).saturating_sub(lo);
            let to = span.1.min(hi).saturating_sub(lo);
            if !slice(bytes, from, to).is_some_and(clean) {
                return false;
            }
        }
        true
    }

    /// The bytes of the file in cluster `k`.
    fn range(&self, k: u64) -> Option<(u64, u64)> {
        let lo = k.checked_mul(self.cs)?;
        let hi = lo.checked_add(self.cs)?.min(self.len);
        (lo < hi).then_some((lo, hi))
    }
}

/// Follows the NAL lengths of the sample that starts at `start` as far as
/// they lie in `bytes`, which are the file's bytes `[lo, hi)`, and then on
/// through `ahead`. `None` when a length or header inside `bytes` cannot be
/// right; otherwise whether the chain ended exactly at the end of the
/// sample. What `ahead` gives only adds strength: a break there may be
/// where the file goes on elsewhere.
fn follow(
    start: &Start,
    lo: u64,
    hi: u64,
    bytes: &[u8],
    found: &mut Vec<Span>,
    ahead: &dyn Fn(u64, &mut [u8]) -> bool,
) -> Option<bool> {
    let end = start.offset.checked_add(start.size)?;
    let len_size = u64::from(start.nal.len_size);
    let header = start.nal.header_len();
    let mut pos = start.offset;
    for _ in 0..MAX_NALS {
        if pos == end {
            return Some(true);
        }
        let body = pos.checked_add(len_size)?;
        if body.checked_add(header)? > hi {
            return Some(chain_ahead(start, pos, ahead));
        }
        let prefix = slice(bytes, pos.checked_sub(lo)?, body.checked_sub(lo)?)?;
        let len = prefix
            .iter()
            .fold(0u64, |acc, &b| (acc << 8) | u64::from(b));
        let next = body.checked_add(len)?;
        let head = slice(
            bytes,
            body.checked_sub(lo)?,
            body.checked_add(header)?.checked_sub(lo)?,
        )?;
        if len < header || next > end || !start.nal.header_ok(head) {
            return None;
        }
        let inside = slice(bytes, body.checked_sub(lo)?, next.min(hi).checked_sub(lo)?)?;
        if !clean(inside) {
            return None;
        }
        if next > hi {
            found.push((hi, next));
        }
        pos = next;
    }
    Some(false)
}

/// Whether the NAL lengths of `start` chain from `pos` to the exact end of
/// the sample in what `ahead` reads.
fn chain_ahead(start: &Start, mut pos: u64, ahead: &dyn Fn(u64, &mut [u8]) -> bool) -> bool {
    let Some(end) = start.offset.checked_add(start.size) else {
        return false;
    };
    let len_size = usize::from(start.nal.len_size);
    let mut head = [0u8; 6];
    let Some(head) = head.get_mut(..len_size.saturating_add(2)) else {
        return false;
    };
    for _ in 0..MAX_NALS {
        if pos == end {
            return true;
        }
        if pos > end || !ahead(pos, head) {
            return false;
        }
        let (prefix, rest) = head.split_at(len_size);
        let len = prefix
            .iter()
            .fold(0u64, |acc, &b| (acc << 8) | u64::from(b));
        let header = start.nal.header_len();
        if len < header || !start.nal.header_ok(rest) {
            return false;
        }
        let Some(next) = pos
            .checked_add(u64::from(start.nal.len_size))
            .and_then(|body| body.checked_add(len))
        else {
            return false;
        };
        pos = next;
    }
    false
}

/// Whether `bytes` hold no `00 00 00`, `00 00 01` or `00 00 02`, which the
/// H.264 and H.265 byte stream rules keep out of every NAL unit.
fn clean(bytes: &[u8]) -> bool {
    !bytes.windows(3).any(|w| matches!(w, [0, 0, 0..=2]))
}

fn slice(bytes: &[u8], from: u64, to: u64) -> Option<&[u8]> {
    bytes.get(usize::try_from(from).ok()?..usize::try_from(to).ok()?)
}

fn len64(bytes: &[u8]) -> u64 {
    u64::try_from(bytes.len()).unwrap_or(u64::MAX)
}

/// A top-level box header.
struct Head {
    kind: [u8; 4],
    /// The header bytes as found.
    raw: Vec<u8>,
    size: u64,
}

/// Where the clusters of a file are while its head is read: given pieces,
/// and after the last one the slots that follow.
struct Layout {
    /// First cluster, first slot, number of clusters.
    pieces: Vec<(u64, u64, u64)>,
}

impl Layout {
    fn slot(&self, k: u64) -> Option<u64> {
        let index = self.pieces.partition_point(|p| p.0 <= k).checked_sub(1)?;
        let (first, slot, count) = *self.pieces.get(index)?;
        let within = k.checked_sub(first)?;
        let last = index.checked_add(1) == Some(self.pieces.len());
        (within < count || last)
            .then(|| slot.checked_add(within))
            .flatten()
    }

    fn read(&self, slots: &Slots<'_>, offset: u64, len: usize) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(len);
        let mut pos = offset;
        while out.len() < len {
            let k = pos.checked_div(slots.size)?;
            let at = pos.checked_rem(slots.size)?;
            let take = usize::try_from(slots.size.checked_sub(at)?)
                .ok()?
                .min(len.checked_sub(out.len())?);
            out.extend(slots.read_on(self.slot(k)?, at, take)?);
            pos = pos.checked_add(u64::try_from(take).ok()?)?;
        }
        Some(out)
    }

    fn head(&self, slots: &Slots<'_>, offset: u64) -> Option<Head> {
        let mut raw = self.read(slots, offset, 8)?;
        let kind: [u8; 4] = raw.get(4..8)?.try_into().ok()?;
        let size = match be32(&raw, 0)? {
            0 => 0,
            1 => {
                raw.extend(self.read(slots, offset.checked_add(8)?, 8)?);
                be64(&raw, 8).filter(|&size| size >= 16)?
            }
            size @ 8.. => u64::from(size),
            _ => return None,
        };
        Some(Head { kind, raw, size })
    }
}

/// The plans the file starting at slot `start` may have, tried in turn by
/// `accept` until it takes one.
pub(crate) fn find<R>(
    slots: &Slots<'_>,
    start: u64,
    limits: &Limits,
    accept: &mut dyn FnMut(Plan) -> Option<R>,
) -> Option<R> {
    let cs = slots.size;
    let head = Layout {
        pieces: vec![(0, start, 1)],
    };
    let first = head.head(slots, 0)?;
    if &first.kind != b"ftyp" || !(16..=MAX_FTYP).contains(&first.size) {
        return None;
    }
    let mut known = vec![Known {
        offset: 0,
        bytes: head.read(slots, 0, usize::try_from(first.size).ok()?)?,
    }];
    let mut pos = first.size;
    for _ in 0..MAX_TOP {
        let box_head = head.head(slots, pos)?;
        let end = match box_head.size {
            0 => None,
            size => Some(pos.checked_add(size)?),
        };
        known.push(Known {
            offset: pos,
            bytes: box_head.raw.clone(),
        });
        match &box_head.kind {
            b"moov" => {
                // The index first: it lies right here.
                let size = box_head.size;
                let (slot, at) = (head.slot(pos.checked_div(cs)?)?, pos.checked_rem(cs)?);
                let moov = read_index(slots, slot, at, size, None, limits)?;
                return moov_first(slots, start, pos, moov, known, limits, accept);
            }
            b"mdat" => {
                let media = (pos.checked_add(len64(&box_head.raw))?, end?);
                return moov_last(slots, start, media, known, limits, accept);
            }
            kind if SIDE_BOXES.contains(&kind) => pos = end?,
            _ => return None,
        }
    }
    None
}

/// The index of a file, read from the disk.
struct Moov {
    bytes: Vec<u8>,
    /// First cluster offset into the file's clusters, slot, count: where the
    /// pieces of the index lie, counted from the cluster it starts in.
    pieces: Vec<(u64, u64)>,
}

/// Plans for a file whose `moov` comes after `mdat`, the way cameras write.
fn moov_last<R>(
    slots: &Slots<'_>,
    start: u64,
    media: (u64, u64),
    known: Vec<Known>,
    limits: &Limits,
    accept: &mut dyn FnMut(Plan) -> Option<R>,
) -> Option<R> {
    let cs = slots.size;
    let (k, at) = (media.1.checked_div(cs)?, media.1.checked_rem(cs)?);
    // The file's cluster `k` lies at least `k` slots after its first one.
    let from = start.checked_add(k)?;
    let to = from.saturating_add(limits.max_span).min(slots.len());
    let mut tried = 0usize;
    let mut probe = [0u8; 8];
    for slot in from..to {
        if slots.exhausted() || tried >= MAX_INDEX_CANDIDATES {
            return None;
        }
        let found = match at.checked_add(8).is_some_and(|end| end <= cs) {
            true => slots.read(slot, at, &mut probe).then_some(probe.to_vec()),
            false => slots.read_on(slot, at, 8),
        };
        let Some(found) = found.filter(|found| found.get(4..8) == Some(b"moov".as_slice())) else {
            continue;
        };
        let size = u64::from(be32(&found, 0)?);
        if size < 16 || size > limits.max_index {
            continue;
        }
        tried = tried.saturating_add(1);
        let Some(moov) = read_index(slots, slot, at, size, Some(media), limits) else {
            continue;
        };
        let (bytes, index) = moov;
        let fixed = bytes
            .pieces
            .iter()
            .map(|&(i, s)| (k.saturating_add(i), s))
            .collect();
        let mut known: Vec<Known> = known
            .iter()
            .map(|known| Known {
                offset: known.offset,
                bytes: known.bytes.clone(),
            })
            .collect();
        known.push(Known {
            offset: media.1,
            bytes: bytes.bytes,
        });
        let plan = Plan {
            len: media.1.checked_add(size)?,
            cs,
            known,
            starts: index.starts,
            fixed,
        };
        if let Some(result) = accept(plan) {
            return Some(result);
        }
    }
    None
}

/// The plan for a file whose `moov` comes first, as streaming files have.
fn moov_first<R>(
    slots: &Slots<'_>,
    start: u64,
    pos: u64,
    moov: (Moov, index::Index),
    mut known: Vec<Known>,
    limits: &Limits,
    accept: &mut dyn FnMut(Plan) -> Option<R>,
) -> Option<R> {
    let cs = slots.size;
    let (moov, _) = moov;
    let size = len64(&moov.bytes);
    let k = pos.checked_div(cs)?;
    // Clusters before the index follow the first one; the index has its
    // pieces; after it, the slots that follow its last piece.
    let mut pieces: Vec<(u64, u64, u64)> = Vec::new();
    if k > 0 {
        pieces.push((0, start, k));
    }
    let mut runs = moov.pieces.iter().peekable();
    while let Some(&(i, s)) = runs.next() {
        let mut count = 1u64;
        while runs
            .peek()
            .is_some_and(|&&(j, t)| j == i.saturating_add(count) && t == s.saturating_add(count))
        {
            runs.next();
            count = count.saturating_add(1);
        }
        pieces.push((k.saturating_add(i), s, count));
    }
    let layout = Layout { pieces };
    let mut after = pos.checked_add(size)?;
    known.push(Known {
        offset: pos,
        bytes: moov.bytes.clone(),
    });
    for _ in 0..MAX_TOP {
        let box_head = layout.head(slots, after)?;
        known.push(Known {
            offset: after,
            bytes: box_head.raw.clone(),
        });
        if &box_head.kind == b"mdat" {
            let body = after.checked_add(len64(&box_head.raw))?;
            let end = match box_head.size {
                0 => None,
                size => Some(after.checked_add(size)?),
            };
            // Read the index again, now knowing where the media lies.
            let index = index::read_moov(
                moov.bytes
                    .get(usize::try_from(index_header(&moov.bytes)?).ok()?..)?,
                (body, end.unwrap_or(u64::MAX)),
                limits.max_samples,
            )?;
            let len = end.unwrap_or(index.media_end).max(body);
            let fixed = moov
                .pieces
                .iter()
                .map(|&(i, s)| (k.saturating_add(i), s))
                .collect();
            return accept(Plan {
                len,
                cs,
                known,
                starts: index.starts,
                fixed,
            });
        }
        if !SIDE_BOXES.contains(&&box_head.kind) || box_head.size == 0 {
            return None;
        }
        after = after.checked_add(box_head.size)?;
    }
    None
}

/// The length of the header of the box in `bytes`.
fn index_header(bytes: &[u8]) -> Option<u64> {
    match be32(bytes, 0)? {
        1 => Some(16),
        _ => Some(8),
    }
}

/// Reads the `moov` of `size` bytes whose header is `at` bytes into the
/// cluster of `slot`. It is tried in one piece, then in two pieces with a
/// gap of other slots between them. `media`, when known, is where `mdat`
/// holds media; without it only the box tree is checked.
fn read_index(
    slots: &Slots<'_>,
    slot: u64,
    at: u64,
    size: u64,
    media: Option<(u64, u64)>,
    limits: &Limits,
) -> Option<(Moov, index::Index)> {
    // The size comes from the disk: never allocate more than an index may be.
    if size < 16 || size > limits.max_index {
        return None;
    }
    let cs = slots.size;
    let len = usize::try_from(size).ok()?;
    let check = |bytes: &[u8]| -> Option<index::Index> {
        let header = usize::try_from(index_header(bytes)?).ok()?;
        let media = media.unwrap_or((0, u64::MAX));
        index::read_moov(bytes.get(header..)?, media, limits.max_samples)
    };
    // How many clusters the index touches.
    let count = at.checked_add(size)?.div_ceil(cs);
    if let Some(bytes) = slots.read_on(slot, at, len)
        && let Some(index) = check(&bytes)
    {
        let pieces = (0..count)
            .map(|i| Some((i, slot.checked_add(i)?)))
            .collect::<Option<_>>()?;
        return Some((Moov { bytes, pieces }, index));
    }
    if count < 2 {
        return None;
    }
    // Two pieces: the first `split` clusters here, the rest after a gap.
    let gap_max = limits.max_gap.min(MAX_INDEX_WINDOW.checked_div(cs)?.max(1));
    let window_slots = count
        .checked_add(gap_max)?
        .min(slots.len().saturating_sub(slot));
    let window = slots.read_on(
        slot,
        0,
        usize::try_from(window_slots.checked_mul(cs)?).ok()?,
    )?;
    // The header must be whole in the first piece.
    let first_split = at.checked_add(8)?.div_ceil(cs).max(1);
    let attempt = |split: u64, gap: u64| -> Option<(Vec<u8>, index::Index)> {
        if !slots.take_try() {
            return None;
        }
        let head_len = split.checked_mul(cs)?.checked_sub(at)?;
        let tail_from = split.checked_add(gap)?.checked_mul(cs)?;
        let tail_to = tail_from.checked_add(size.checked_sub(head_len)?)?;
        let head = slice(&window, at, at.checked_add(head_len)?)?;
        let tail = slice(&window, tail_from, tail_to)?;
        let bytes = [head, tail].concat();
        check(&bytes).map(|index| (bytes, index))
    };
    let mut found = None;
    'search: for gap in 1..=gap_max {
        for split in first_split..count {
            if let Some(result) = attempt(split, gap) {
                found = Some((split, gap, result));
                break 'search;
            }
        }
    }
    let (split, gap, (bytes, index)) = found?;
    // The answer must be the only one: when another split or another gap
    // fits as well, the part that differs is not checked by anything and
    // the index cannot be trusted.
    let other_split = (first_split..count).any(|s| s != split && attempt(s, gap).is_some());
    let other_gap = (1..=gap_max).any(|g| g != gap && attempt(split, g).is_some());
    if other_split || other_gap || !slots.take_try() {
        return None;
    }
    let pieces = (0..count)
        .map(|i| {
            let shift = if i < split { 0 } else { gap };
            Some((i, slot.checked_add(i)?.checked_add(shift)?))
        })
        .collect::<Option<_>>()?;
    Some((Moov { bytes, pieces }, index))
}
