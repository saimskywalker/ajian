//! Deep scan: find files in raw data by their structure.
//!
//! The [`Carver`] reads the given regions of a source in order, in large
//! chunks, and looks at the first bytes of every block for the signatures of
//! the known formats. Where one matches, the format follows the file's own
//! structure to say where it ends. A file whose structure breaks off is
//! either cut short or in pieces; for the second case the carver tries to
//! find the block where the file goes on (bifragment gap carving).
//!
//! Everything read here is untrusted. A format may also answer nonsense for
//! hostile data; lengths are checked against the source before they are used.
//!
//! A carved file is searched for only at block starts inside the regions,
//! but it may run past the end of its region into space the filesystem has
//! in use. That is accepted and not marked on the item: a region ends where
//! the filesystem says free space ends, which is only as good as that map.

#![cfg_attr(
    test,
    allow(clippy::arithmetic_side_effects, clippy::cast_possible_truncation)
)]

use std::collections::{BTreeMap, VecDeque};
use std::fmt;

use ajian_formats::{Format, Measure};
use ajian_io::ReadAt;
use ajian_model::{Extent, FoundItem, Kind, Origin, State};

mod reader;
#[cfg(test)]
mod tests;

pub use reader::ExtentReader;

/// How much is read from the source at a time.
const CHUNK: u64 = 1 << 20;

/// How much is read at a time in a chunk that failed as a whole.
const PIECE: u64 = 64 << 10;

/// After this many failed pieces in a row the rest of a chunk is given up:
/// a dying drive may take seconds for each.
const MAX_FAILED_PIECES: u32 = 4;

/// Signatures that end further into a file than this are not searched for.
const MAX_HEAD: usize = 1 << 16;

/// How many block boundaries, counted back from where the structure broke,
/// are tried as the end of a file's first fragment.
const FIRST_END_CANDIDATES: u32 = 4;

/// How many broken files may wait for their gap search at once.
const MAX_PENDING: usize = 4096;

/// The result type of this crate.
pub type Result<T> = std::result::Result<T, Error>;

/// Why a scan could not start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// [`Options::block_size`] is zero.
    ZeroBlockSize,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroBlockSize => write!(f, "the block size of a deep scan cannot be zero"),
        }
    }
}

impl std::error::Error for Error {}

/// How a deep scan searches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    /// Files are looked for at multiples of this many bytes, counted from
    /// `data_offset`: the cluster size, or 512 when it is not known.
    pub block_size: u64,
    /// Where the first cluster starts in the source.
    pub data_offset: u64,
    /// No file is followed further than this many bytes.
    pub max_file_size: u64,
    /// Whether to look for the second fragment of a file that breaks off.
    pub gap_carving: bool,
    /// How many bytes after the break the second fragment may start.
    pub max_gap: u64,
    /// How many candidates for the second fragment are tried per file. Each
    /// try lets the format measure the file again, so this bounds the cost
    /// of a broken file.
    pub max_gap_tries: u32,
    /// Offsets where files already known from the filesystem start. Nothing
    /// is carved at these, so the same file is not reported twice.
    pub known_starts: Vec<u64>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            block_size: 512,
            data_offset: 0,
            max_file_size: 16 << 30,
            gap_carving: true,
            max_gap: 64 << 20,
            max_gap_tries: 1024,
            known_starts: Vec::new(),
        }
    }
}

/// How far a scan is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    /// Bytes of the regions dealt with so far.
    pub scanned: u64,
    /// Bytes in all regions together.
    pub total: u64,
    /// Bytes skipped so far because the source failed to read them.
    pub unreadable: u64,
}

/// What the progress callback wants the scan to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    /// Go on.
    Continue,
    /// Stop now and return what was found so far.
    Stop,
}

/// What a scan did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    /// Bytes of the regions dealt with, including skipped ones.
    pub bytes_scanned: u64,
    /// Bytes that were skipped because the source failed to read them.
    pub bytes_unreadable: u64,
    /// How many chunks failed to read.
    pub read_errors: u64,
    /// Files found whole in one piece.
    pub files_whole: u64,
    /// Files whose structure breaks off and whose rest was not found.
    pub files_truncated: u64,
    /// Files put together from two fragments.
    pub files_reassembled: u64,
    /// Whether the progress callback stopped the scan.
    pub stopped: bool,
}

/// The signatures that sit at one offset from the start of a file.
struct Group {
    offset: usize,
    /// Whether any signature of the group starts with this byte.
    first: [bool; 256],
    /// The signatures with the index of their format.
    signatures: Vec<(&'static [u8], usize)>,
}

/// Answers "which formats could start here" from the first bytes of a block.
struct Prefilter {
    groups: Vec<Group>,
    /// How many bytes from the start of a block the longest signature needs.
    head_len: usize,
}

impl Prefilter {
    fn new(formats: &[&dyn Format]) -> Self {
        let mut groups: Vec<Group> = Vec::new();
        let mut head_len = 0usize;
        for (index, format) in formats.iter().enumerate() {
            for signature in format.signatures() {
                let (Ok(offset), Some(&first)) =
                    (usize::try_from(signature.offset), signature.bytes.first())
                else {
                    continue;
                };
                let Some(end) = offset
                    .checked_add(signature.bytes.len())
                    .filter(|&e| e <= MAX_HEAD)
                else {
                    continue;
                };
                head_len = head_len.max(end);
                let position = groups
                    .iter()
                    .position(|g| g.offset == offset)
                    .unwrap_or_else(|| {
                        groups.push(Group {
                            offset,
                            first: [false; 256],
                            signatures: Vec::new(),
                        });
                        groups.len().saturating_sub(1)
                    });
                if let Some(group) = groups.get_mut(position) {
                    if let Some(flag) = group.first.get_mut(usize::from(first)) {
                        *flag = true;
                    }
                    group.signatures.push((signature.bytes, index));
                }
            }
        }
        Self { groups, head_len }
    }

    /// Puts the indexes of the formats with a signature in `head` into `hits`.
    fn matches(&self, head: &[u8], hits: &mut Vec<usize>) {
        hits.clear();
        for group in &self.groups {
            let Some(rest) = head.get(group.offset..) else {
                continue;
            };
            let known = rest.first().and_then(|&b| group.first.get(usize::from(b)));
            if known != Some(&true) {
                continue;
            }
            for &(bytes, format) in &group.signatures {
                if rest.starts_with(bytes) && !hits.contains(&format) {
                    hits.push(format);
                }
            }
        }
    }
}

/// The deep scan.
pub struct Carver<'a> {
    formats: &'a [&'a dyn Format],
    options: Options,
    prefilter: Prefilter,
}

impl<'a> Carver<'a> {
    /// A carver that looks for `formats`, usually [`ajian_formats::all`].
    #[must_use]
    pub fn new(formats: &'a [&'a dyn Format], mut options: Options) -> Self {
        options.known_starts.sort_unstable();
        Self {
            formats,
            prefilter: Prefilter::new(formats),
            options,
        }
    }

    /// Searches `regions` of `source` and hands every file found to `sink`.
    ///
    /// The regions are the free space as the filesystem gives it, or one
    /// extent for the whole source. `progress` is called before every chunk
    /// and can stop the scan; the result then holds what was done so far.
    ///
    /// A chunk that cannot be read is read again in smaller pieces. What
    /// still cannot be read is skipped and counted: bad sectors do not end a
    /// scan.
    ///
    /// Whole files reach `sink` in the order of their offsets. A file whose
    /// structure breaks off is held back until the scan has passed the space
    /// where its second fragment may be, so that blocks of whole files found
    /// there are not tried as its continuation. It is then reported either
    /// reassembled from two extents or cut off at the break, in both cases
    /// with `extents_certain` unset. The search goes on right after the
    /// start of such a file, because what follows the break may be other
    /// files; after a whole file it goes on behind its end.
    pub fn scan(
        &self,
        source: &dyn ReadAt,
        regions: &[Extent],
        progress: &mut dyn FnMut(Progress) -> Flow,
        sink: &mut dyn FnMut(FoundItem),
    ) -> Result<Stats> {
        if self.options.block_size == 0 {
            return Err(Error::ZeroBlockSize);
        }
        let size = source.size();
        let mut run = Run {
            carver: self,
            source,
            size,
            regions: normalise(regions, size),
            sink,
            stats: Stats::default(),
            pending: VecDeque::new(),
            claimed: BTreeMap::new(),
            hits: Vec::new(),
            halted: false,
        };
        run.search(progress);
        Ok(run.stats)
    }

    /// The first block start at or after `pos`.
    fn align_up(&self, pos: u64) -> Option<u64> {
        let block = self.options.block_size;
        let phase = self.options.data_offset.checked_rem(block)?;
        let rem = pos.checked_rem(block)?;
        let forward = if rem <= phase {
            phase.checked_sub(rem)?
        } else {
            block.checked_sub(rem)?.checked_add(phase)?
        };
        pos.checked_add(forward)
    }

    /// The last block start at or before `pos`.
    fn align_down(&self, pos: u64) -> Option<u64> {
        let block = self.options.block_size;
        let phase = self.options.data_offset.checked_rem(block)?;
        let rem = pos.checked_rem(block)?;
        let back = if rem >= phase {
            rem.checked_sub(phase)?
        } else {
            rem.checked_add(block)?.checked_sub(phase)?
        };
        pos.checked_sub(back)
    }
}

/// The regions inside the source, in order and without overlaps.
fn normalise(regions: &[Extent], size: u64) -> Vec<Extent> {
    let mut sorted: Vec<(u64, u64)> = regions
        .iter()
        .map(|r| (r.offset, r.offset.saturating_add(r.len).min(size)))
        .filter(|&(start, end)| start < end)
        .collect();
    sorted.sort_unstable();
    let mut merged: Vec<(u64, u64)> = Vec::with_capacity(sorted.len());
    for (start, end) in sorted {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    merged
        .into_iter()
        .map(|(start, end)| Extent::new(start, end.saturating_sub(start)))
        .collect()
}

/// Reads until `buf` is full or the source ends.
fn read_full(source: &dyn ReadAt, offset: u64, buf: &mut [u8]) -> ajian_io::Result<usize> {
    let mut done = 0usize;
    while let Some(rest) = buf.get_mut(done..).filter(|rest| !rest.is_empty()) {
        let Some(pos) = offset.checked_add(u64::try_from(done).unwrap_or(u64::MAX)) else {
            break;
        };
        let n = source.read_at(pos, rest)?;
        if n == 0 {
            break;
        }
        done = done.saturating_add(n);
    }
    Ok(done)
}

/// Reads the chunk at `pos` in pieces, after it failed as a whole: its first
/// `body` bytes, and then the few bytes behind them that a signature at the
/// end needs. The parts of the body that cannot be read are added to `holes`
/// and left as zeros. Returns how much of `buf` may be looked at.
fn read_pieces(
    source: &dyn ReadAt,
    pos: u64,
    buf: &mut [u8],
    body: usize,
    block: u64,
    holes: &mut Vec<Extent>,
) -> usize {
    buf.fill(0);
    // Whole blocks, so that a block is never read by halves.
    let piece = PIECE
        .checked_div(block)
        .unwrap_or(1)
        .max(1)
        .saturating_mul(block);
    let piece = usize::try_from(piece).unwrap_or(usize::MAX);
    let at = |from: usize| pos.saturating_add(u64::try_from(from).unwrap_or(u64::MAX));
    let mut failed = 0u32;
    let mut from = 0usize;
    while from < body {
        let mut to = from.saturating_add(piece).min(body);
        let read = failed < MAX_FAILED_PIECES
            && buf
                .get_mut(from..to)
                .is_some_and(|part| read_full(source, at(from), part).is_ok());
        if read {
            failed = 0;
        } else {
            failed = failed.saturating_add(1);
            if failed > MAX_FAILED_PIECES {
                to = body;
            }
            if let Some(part) = buf.get_mut(from..to) {
                // A read that failed may have filled a part.
                part.fill(0);
            }
            holes.push(Extent::new(at(from), at(to).saturating_sub(at(from))));
        }
        from = to;
    }
    let behind = buf
        .get_mut(body..)
        .and_then(|rest| read_full(source, at(body), rest).ok());
    body.saturating_add(behind.unwrap_or(0))
}

/// The extension and the kind of a file.
type Named = (&'static str, Kind);

/// A file whose structure breaks off, waiting for its gap search.
struct Pending {
    start: u64,
    valid: u64,
    format: usize,
    /// What the part before the break says the file is. Kept, because the
    /// source may give nothing any more when the file is reported.
    named: Named,
    /// Past this offset no second fragment is looked for.
    window_end: u64,
}

/// The state of one scan.
struct Run<'r, 'a> {
    carver: &'r Carver<'a>,
    source: &'r dyn ReadAt,
    size: u64,
    regions: Vec<Extent>,
    sink: &'r mut dyn FnMut(FoundItem),
    stats: Stats,
    /// Broken files in the order of their offsets.
    pending: VecDeque<Pending>,
    /// Start and end of the space taken by whole files and by second
    /// fragments, as far as a waiting broken file may still look there.
    claimed: BTreeMap<u64, u64>,
    /// Scratch space for the prefilter's answer.
    hits: Vec<usize>,
    /// Set once the progress callback said, in the middle of a chunk, that
    /// the scan stops. Nothing is examined after that.
    halted: bool,
}

/// Tells `progress` how far the scan is, and returns whether it goes on.
fn ask(
    progress: &mut dyn FnMut(Progress) -> Flow,
    scanned: u64,
    total: u64,
    unreadable: u64,
) -> Flow {
    progress(Progress {
        scanned,
        total,
        unreadable,
    })
}

/// What the scan is asked when the source fails: whether it goes on.
type Ask<'r> = &'r mut dyn FnMut(u64) -> Flow;

impl Run<'_, '_> {
    fn search(&mut self, progress: &mut dyn FnMut(Progress) -> Flow) {
        let carver = self.carver;
        let block = carver.options.block_size;
        let head_len = carver.prefilter.head_len;
        let total = self
            .regions
            .iter()
            .fold(0u64, |sum, r| sum.saturating_add(r.len));
        if head_len == 0 {
            // No signatures, nothing to find.
            self.stats.bytes_scanned = total;
            self.stats.stopped =
                ask(progress, total, total, self.stats.bytes_unreadable) == Flow::Stop;
            return;
        }
        // With blocks smaller than a chunk, a chunk is read whole and holds
        // many blocks. With larger ones only the head of each block is read.
        let small_blocks = block < CHUNK;
        let step = if small_blocks {
            CHUNK.saturating_sub(CHUNK.checked_rem(block).unwrap_or(0))
        } else {
            block
        };
        let body = if small_blocks {
            usize::try_from(step).unwrap_or(0)
        } else {
            0
        };
        let mut buf = vec![0u8; body.saturating_add(head_len)];

        // The search goes on here after a whole file.
        let mut resume = 0u64;
        // Bytes in the regions that are done.
        let mut before = 0u64;
        for index in 0..self.regions.len() {
            let Some(&region) = self.regions.get(index) else {
                break;
            };
            let end = region.offset.saturating_add(region.len);
            let mut next = carver.align_up(region.offset.max(resume));
            while let Some(pos) = next.filter(|&pos| pos < end) {
                let scanned = before.saturating_add(pos.saturating_sub(region.offset));
                self.stats.bytes_scanned = scanned;
                if ask(progress, scanned, total, self.stats.bytes_unreadable) == Flow::Stop
                    || !self.resolve_due(pos, &mut |lost| ask(progress, scanned, total, lost))
                {
                    self.stats.stopped = true;
                    self.flush_pending();
                    return;
                }

                let chunk_end = pos.saturating_add(step).min(end);
                let chunk_len = chunk_end.saturating_sub(pos);
                let wanted_body = if small_blocks {
                    usize::try_from(chunk_len).unwrap_or(body)
                } else {
                    0
                };
                let want = wanted_body.saturating_add(head_len).min(buf.len());
                let Some(target) = buf.get_mut(..want) else {
                    break;
                };
                // The parts of the chunk that cannot be read, in order.
                let mut holes: Vec<Extent> = Vec::new();
                let filled = match read_full(self.source, pos, target) {
                    Ok(n) => n,
                    Err(_) => {
                        self.stats.read_errors = self.stats.read_errors.saturating_add(1);
                        let filled = if small_blocks {
                            read_pieces(self.source, pos, target, wanted_body, block, &mut holes)
                        } else {
                            holes.push(Extent::new(pos, chunk_len));
                            0
                        };
                        let lost = holes.iter().fold(0u64, |sum, h| sum.saturating_add(h.len));
                        self.stats.bytes_unreadable =
                            self.stats.bytes_unreadable.saturating_add(lost);
                        filled
                    }
                };
                let data = buf.get(..filled).unwrap_or_default();

                let mut candidate = Some(pos);
                while let Some(at) = candidate.filter(|&at| at < chunk_end) {
                    let hole = holes
                        .iter()
                        .filter_map(|hole| Some((hole.offset, hole.end()?)))
                        .find(|&(start, end)| start <= at && at < end);
                    if let Some((_, end)) = hole {
                        candidate = carver.align_up(end);
                        continue;
                    }
                    let head = usize::try_from(at.saturating_sub(pos))
                        .ok()
                        .and_then(|from| data.get(from..))
                        .unwrap_or_default();
                    if head.is_empty() {
                        // The source ended before the region did.
                        candidate = None;
                        break;
                    }
                    let go_on = &mut |lost| ask(progress, scanned, total, lost);
                    if let Some(file_end) = self.examine(at, head, go_on) {
                        resume = file_end;
                    }
                    if self.halted {
                        self.stats.stopped = true;
                        self.flush_pending();
                        return;
                    }
                    candidate = at
                        .checked_add(block)
                        .and_then(|n| carver.align_up(n.max(resume)));
                }
                next = candidate;
            }
            before = before.saturating_add(region.len);
        }

        self.stats.bytes_scanned = total;
        // Past the end every search window is over.
        if ask(progress, total, total, self.stats.bytes_unreadable) == Flow::Stop
            || !self.resolve_due(u64::MAX, &mut |lost| ask(progress, total, total, lost))
        {
            self.stats.stopped = true;
            self.flush_pending();
        }
    }

    /// Whether the source still gives the byte at `at`, which it gave before.
    fn still_reads(&self, at: u64) -> bool {
        matches!(self.source.read_at(at, &mut [0u8; 1]), Ok(1))
    }

    /// Whether what was just measured at `at` says something about the file.
    /// It does not when the scan was stopped or the drive has left meanwhile;
    /// a drive that only fails now and then is no reason to lose a file. The
    /// source is read first: once it was asked, a scan that stops may read
    /// again.
    fn holds(&mut self, at: u64, go_on: Ask<'_>) -> bool {
        if !self.still_reads(at) && go_on(self.stats.bytes_unreadable) == Flow::Stop {
            self.halted = true;
        }
        !self.halted
    }

    /// Looks for a file at the block start `at`, whose first bytes are
    /// `head`. Returns the end of the file when a whole one was found. A
    /// file that was being measured when the scan stopped is left out: it
    /// would seem to be cut off where the reading ended.
    fn examine(&mut self, at: u64, head: &[u8], go_on: Ask<'_>) -> Option<u64> {
        let carver = self.carver;
        let options = &carver.options;
        let mut hits = std::mem::take(&mut self.hits);
        carver.prefilter.matches(head, &mut hits);
        let mut found = None;
        if !hits.is_empty() && options.known_starts.binary_search(&at).is_err() {
            let limit = options.max_file_size.min(self.size.saturating_sub(at));
            // The longest sound start among the formats that match.
            let mut broken: Option<(u64, usize)> = None;
            for &index in &hits {
                let Some(format) = carver.formats.get(index) else {
                    continue;
                };
                // Lengths that cannot be true are treated as no match.
                match format.measure(self.source, at, limit) {
                    Measure::Complete { len } if len > 0 && len <= limit => {
                        let extents = vec![Extent::new(at, len)];
                        let named = self.identify(index, &extents, len);
                        if !self.holds(at, go_on) {
                            break;
                        }
                        self.emit(named, len, extents, true);
                        self.stats.files_whole = self.stats.files_whole.saturating_add(1);
                        let end = at.saturating_add(len);
                        if !self.pending.is_empty() {
                            self.claimed.insert(at, end);
                        }
                        found = Some(end);
                        break;
                    }
                    Measure::Truncated { valid }
                        if valid >= options.block_size
                            && valid <= limit
                            && broken.is_none_or(|(best, _)| valid > best) =>
                    {
                        broken = Some((valid, index));
                    }
                    _ => {}
                }
            }
            let broken =
                broken
                    .filter(|_| found.is_none() && !self.halted)
                    .and_then(|(valid, format)| {
                        let named = self.identify(format, &[Extent::new(at, valid)], valid);
                        self.holds(at, go_on).then_some((valid, format, named))
                    });
            if let Some((valid, format, named)) = broken {
                let pending = Pending {
                    start: at,
                    valid,
                    format,
                    named,
                    window_end: at.saturating_add(valid).saturating_add(options.max_gap),
                };
                if options.gap_carving {
                    self.pending.push_back(pending);
                    if self.pending.len() > MAX_PENDING
                        && let Some(oldest) = self.pending.pop_front()
                    {
                        self.finish(oldest, go_on);
                    }
                } else {
                    self.emit_truncated(&pending);
                }
            }
        }
        self.hits = hits;
        found
    }

    /// Reports `oldest`, the first of the waiting files. When the scan has to
    /// stop instead, it goes on waiting and this returns `false`.
    fn finish(&mut self, oldest: Pending, go_on: Ask<'_>) -> bool {
        if self.resolve(&oldest) {
            return true;
        }
        if go_on(self.stats.bytes_unreadable) == Flow::Stop {
            self.halted = true;
            self.pending.push_front(oldest);
            return false;
        }
        self.emit_truncated(&oldest);
        true
    }

    /// Finishes the broken files whose search window the scan has passed.
    /// Returns `false` when the scan has to stop.
    fn resolve_due(&mut self, cursor: u64, go_on: Ask<'_>) -> bool {
        while let Some(pending) = self.pending.pop_front_if(|p| p.window_end <= cursor) {
            if !self.finish(pending, go_on) {
                return false;
            }
        }
        // Space before the oldest waiting file is of no use to any search.
        let floor = self.pending.front().map_or(cursor, |p| p.start);
        while let Some(entry) = self.claimed.first_entry() {
            if *entry.get() > floor {
                break;
            }
            entry.remove();
        }
        true
    }

    /// Reports every waiting file as cut off, without a gap search.
    fn flush_pending(&mut self) {
        while let Some(pending) = self.pending.pop_front() {
            self.emit_truncated(&pending);
        }
    }

    /// Reports a waiting file, put together if the rest of it is found.
    /// Returns `false`, having done nothing, when the source failed under
    /// the search.
    fn resolve(&mut self, pending: &Pending) -> bool {
        let found = self.reassemble(pending).map(|(first, second)| {
            let size = first.len.saturating_add(second.len);
            let extents = vec![first, second];
            // The whole file may say more than its first part, but only when
            // that part said nothing.
            let named = if pending.named == self.identify(pending.format, &[], size) {
                self.identify(pending.format, &extents, size)
            } else {
                pending.named
            };
            (second, size, extents, named)
        });
        if !self.still_reads(pending.start) {
            return false;
        }
        match found {
            Some((second, size, extents, named)) => {
                if let Some(end) = second.end() {
                    self.claimed.insert(second.offset, end);
                }
                self.emit(named, size, extents, false);
                self.stats.files_reassembled = self.stats.files_reassembled.saturating_add(1);
            }
            None => self.emit_truncated(pending),
        }
        true
    }

    /// Looks for the second fragment of a file in two pieces.
    ///
    /// The first fragment is taken to end at one of the last block
    /// boundaries at or before the break, the second to start at a later
    /// block boundary inside the regions that no other file has claimed.
    /// Each pair is tested by letting the format measure the two pieces put
    /// end to end. The number of such tests per file is bounded, and shared
    /// evenly between the candidates for the end of the first fragment.
    fn reassemble(&self, pending: &Pending) -> Option<(Extent, Extent)> {
        let carver = self.carver;
        let options = &carver.options;
        let format = carver.formats.get(pending.format)?;
        let limit = options
            .max_file_size
            .min(self.size.saturating_sub(pending.start));
        let per_end = options
            .max_gap_tries
            .checked_div(FIRST_END_CANDIDATES)?
            .max(1);
        let mut tries = options.max_gap_tries;

        let mut first_end = carver.align_down(pending.start.checked_add(pending.valid)?)?;
        for _ in 0..FIRST_END_CANDIDATES {
            let first_len = first_end
                .checked_sub(pending.start)
                .filter(|&len| len > 0)?;
            let window_end = first_end.saturating_add(options.max_gap);
            let mut budget = per_end.min(tries);
            let mut second = first_end.checked_add(options.block_size);
            // Every round uses up budget or jumps forward over claimed
            // space or a hole between regions.
            while let Some(start) = second.filter(|&s| s <= window_end && s < self.size)
                && budget > 0
            {
                if let Some(free_from) = self.blocked_until(start) {
                    second = carver.align_up(free_from);
                    continue;
                }
                budget = budget.saturating_sub(1);
                tries = tries.saturating_sub(1);
                let tail = limit
                    .saturating_sub(first_len)
                    .min(self.size.saturating_sub(start));
                let pieces = [
                    Extent::new(pending.start, first_len),
                    Extent::new(start, tail),
                ];
                let spliced = ExtentReader::new(self.source, &pieces, u64::MAX);
                if let Measure::Complete { len } = format.measure(&spliced, 0, spliced.size())
                    && len > first_len
                    && len <= spliced.size()
                {
                    let rest = len.saturating_sub(first_len);
                    return Some((
                        Extent::new(pending.start, first_len),
                        Extent::new(start, rest),
                    ));
                }
                second = start.checked_add(options.block_size);
            }
            if tries == 0 {
                break;
            }
            first_end = first_end.checked_sub(options.block_size)?;
        }
        None
    }

    /// When `pos` cannot start a second fragment, the offset from which one
    /// may be possible again: always after `pos`.
    fn blocked_until(&self, pos: u64) -> Option<u64> {
        if let Some((_, &end)) = self.claimed.range(..=pos).next_back()
            && end > pos
        {
            return Some(end);
        }
        let after = self.regions.partition_point(|r| r.offset <= pos);
        let inside = after
            .checked_sub(1)
            .and_then(|i| self.regions.get(i))
            .is_some_and(|r| r.end().is_some_and(|end| end > pos));
        if inside {
            None
        } else {
            Some(self.regions.get(after).map_or(u64::MAX, |r| r.offset))
        }
    }

    fn emit_truncated(&mut self, pending: &Pending) {
        let extents = vec![Extent::new(pending.start, pending.valid)];
        self.emit(pending.named, pending.valid, extents, false);
        self.stats.files_truncated = self.stats.files_truncated.saturating_add(1);
    }

    /// What the bytes in `extents` say the file is. The format's own name
    /// for a file that says nothing when none can be read.
    fn identify(&self, format: usize, extents: &[Extent], size: u64) -> Named {
        self.carver
            .formats
            .get(format)
            .map_or(("", Kind::Other), |format| {
                format.identify(&ExtentReader::new(self.source, extents, size), 0, size)
            })
    }

    fn emit(&mut self, named: Named, size: u64, extents: Vec<Extent>, certain: bool) {
        let mut item = FoundItem::new(size, extents, Origin::Carved, State::Deleted);
        item.extents_certain = certain;
        item.format = Some(named.0.to_owned());
        item.kind = named.1;
        (self.sink)(item);
    }
}
