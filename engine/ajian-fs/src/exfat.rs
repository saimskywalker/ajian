//! exFAT: the files its directory tree describes, deleted ones included.
//!
//! exFAT deletes a file by clearing the in-use bit of its directory entries
//! and its bits in the allocation bitmap. The entries keep the name, the
//! dates, the size and the first cluster until something reuses them, so a
//! deleted file is read the same way as an existing one. What may be gone is
//! the order of its clusters: a file flagged "no FAT chain" is one run of
//! clusters, which is certain; for the others the FAT is followed where it
//! still makes sense, and guessed where it does not.
//!
//! Every number here comes from the disk and may be wrong or crafted. Chains
//! are followed with loop detection and a step budget, directories are
//! entered once per cluster, and nothing is allocated by a size the disk
//! gives without a cap.

use std::collections::HashSet;
use std::iter;

use ajian_io::ReadAt;
use ajian_model::{Extent, FoundItem, Kind, Origin, Provenance, Sourced, State, kind_of_extension};

use crate::{FsKind, Result, VolumeInfo};

/// The size of one directory entry.
const ENTRY_SIZE: u64 = 32;
/// How much of the source a [`Pager`] holds.
const PAGE_SIZE: usize = 4096;
/// [`PAGE_SIZE`] as an offset.
const PAGE_BYTES: u64 = 4096;
/// How deep folders may nest before the scan stops descending.
const MAX_DEPTH: u32 = 64;
/// How many folders one scan follows.
const MAX_DIRS: usize = 1 << 20;
/// The largest directory exFAT allows.
const MAX_DIR_BYTES: u64 = 256 << 20;
/// How many directory entries one scan reads in total.
const MAX_ENTRIES: u64 = 1 << 27;
/// How many separate runs of clusters one file may have.
const MAX_RUNS: usize = 1 << 20;
/// How many separate runs of free clusters are kept. Past this the rest of
/// the volume counts as free, which costs carving time but loses nothing.
const MAX_FREE_RUNS: usize = 1 << 22;

/// The largest cluster count exFAT allows.
const MAX_CLUSTERS: u64 = 0xFFFF_FFF5;
/// FAT values above this end a chain; this one marks a bad cluster.
const FAT_BAD: u32 = 0xFFFF_FFF7;
/// Seconds from 1970-01-01 to 1980-01-01, where exFAT dates start.
const EPOCH_1980: i64 = 315_532_800;

/// The in-use bit of an entry type.
const IN_USE: u8 = 0x80;
/// Set in the type of entries that belong to the set of the entry before.
const SECONDARY: u8 = 0x40;
/// The file entry, without the in-use bit.
const TYPE_FILE: u8 = 0x05;
/// The stream extension entry, without the in-use bit.
const TYPE_STREAM: u8 = 0x40;
/// The file name entry, without the in-use bit.
const TYPE_NAME: u8 = 0x41;
/// The allocation bitmap entry, in use.
const TYPE_BITMAP: u8 = 0x81;
/// The volume label entry, in use.
const TYPE_LABEL: u8 = 0x83;

/// Scans `source` if it holds this filesystem; `Ok(None)` if it does not.
pub(crate) fn scan(
    source: &dyn ReadAt,
    sink: &mut dyn FnMut(FoundItem),
) -> Result<Option<VolumeInfo>> {
    let mut boot = [0u8; 512];
    match source.read_exact_at(0, &mut boot) {
        Ok(()) => {}
        Err(ajian_io::Error::OutOfBounds { .. }) => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    let Some(geometry) = Geometry::parse(&boot, source.size()) else {
        return Ok(None);
    };
    let mut scanner = Scanner {
        geometry,
        fat: Pager::new(source),
        data: Pager::new(source),
        free: Vec::new(),
        budget: u64::from(geometry.cluster_count)
            .saturating_mul(4)
            .saturating_add(1 << 16),
        entries_left: MAX_ENTRIES,
        visited: HashSet::new(),
        dirs: vec![Dir {
            name: String::new(),
            parent: None,
            first: geometry.root,
            len: 0,
            contiguous: false,
            deleted: false,
            depth: 0,
        }],
        live: vec![0],
        dead: Vec::new(),
        sink,
    };
    let (bitmap, label) = scanner.volume_entries();
    scanner.load_free(bitmap);
    // Existing folders first: a deleted folder's clusters may have been
    // reused by an existing one, which must then be read under its own name.
    while let Some(index) = scanner.live.pop().or_else(|| scanner.dead.pop()) {
        scanner.read_dir(index);
    }
    let unallocated = scanner
        .free
        .iter()
        .filter_map(|run| geometry.extent(*run))
        .collect();
    Ok(Some(VolumeInfo {
        kind: FsKind::ExFat,
        label,
        cluster_size: geometry.cluster_size,
        data_offset: geometry.heap_offset,
        clusters: Extent::new(
            geometry.heap_offset,
            u64::from(geometry.cluster_count).saturating_mul(geometry.cluster_size),
        ),
        unallocated,
    }))
}

/// Where things are on the volume, from the boot sector.
#[derive(Debug, Clone, Copy)]
struct Geometry {
    /// Byte offset of the first FAT.
    fat_offset: u64,
    /// How many entries the FAT has room for.
    fat_entries: u64,
    /// Byte offset of cluster 2, the first one.
    heap_offset: u64,
    /// Bytes per cluster.
    cluster_size: u64,
    /// How many clusters exist and lie inside the source.
    cluster_count: u32,
    /// First cluster of the root directory.
    root: u32,
}

impl Geometry {
    /// Reads the boot sector of a source of `size` bytes, or `None` when it
    /// is not a usable exFAT boot sector.
    fn parse(boot: &[u8; 512], size: u64) -> Option<Self> {
        if boot.get(3..11)? != b"EXFAT   " || boot.get(510..)? != [0x55, 0xAA] {
            return None;
        }
        let sector_shift = u32::from(*boot.get(108)?);
        let cluster_shift = u32::from(*boot.get(109)?);
        if !(9..=12).contains(&sector_shift) || cluster_shift > 25u32.checked_sub(sector_shift)? {
            return None;
        }
        let sectors = |at: usize| u64::from(u32_at(boot, at)).checked_shl(sector_shift);
        let fat_offset = sectors(80)?;
        let heap_offset = sectors(88)?;
        if fat_offset == 0 || fat_offset >= heap_offset || heap_offset >= size {
            return None;
        }
        let fat_bytes = sectors(84)?.min(heap_offset.checked_sub(fat_offset)?);
        let cluster_size = 1u64.checked_shl(sector_shift.checked_add(cluster_shift)?)?;
        // Clusters past the end of the source cannot be read, so they do not
        // exist as far as the scan is concerned. This is what makes a
        // truncated image safe to walk.
        let fit = size.checked_sub(heap_offset)?.checked_div(cluster_size)?;
        let declared = u64::from(u32_at(boot, 92));
        let cluster_count = u32::try_from(declared.min(fit).min(MAX_CLUSTERS)).ok()?;
        if cluster_count == 0 {
            return None;
        }
        Some(Self {
            fat_offset,
            fat_entries: fat_bytes.checked_div(4)?,
            heap_offset,
            cluster_size,
            cluster_count,
            root: u32_at(boot, 96),
        })
    }

    /// Whether `cluster` is a cluster of this volume.
    fn valid(&self, cluster: u32) -> bool {
        cluster
            .checked_sub(2)
            .is_some_and(|index| index < self.cluster_count)
    }

    /// The byte offset of `cluster`.
    fn offset(&self, cluster: u32) -> Option<u64> {
        if !self.valid(cluster) {
            return None;
        }
        let index = u64::from(cluster.checked_sub(2)?);
        self.heap_offset
            .checked_add(index.checked_mul(self.cluster_size)?)
    }

    /// `len` clusters in a row from `first`, when they all exist.
    fn span(&self, first: u32, len: u32) -> Option<Run> {
        let run = Run { start: first, len };
        let end = u64::from(self.cluster_count).checked_add(2)?;
        (self.valid(first) && len > 0 && run.end() <= end).then_some(run)
    }

    /// The bytes of `run`.
    fn extent(&self, run: Run) -> Option<Extent> {
        let len = u64::from(run.len).checked_mul(self.cluster_size)?;
        Some(Extent::new(self.offset(run.start)?, len))
    }
}

/// Clusters in a row.
#[derive(Debug, Clone, Copy)]
struct Run {
    /// The first cluster.
    start: u32,
    /// How many clusters.
    len: u32,
}

impl Run {
    /// The cluster after the last one.
    fn end(self) -> u64 {
        u64::from(self.start).saturating_add(u64::from(self.len))
    }
}

/// Adds `len` clusters from `start` to `runs`, joined to the last run when
/// they follow it. `false` when the list is full.
fn extend(runs: &mut Vec<Run>, start: u32, len: u32) -> bool {
    if let Some(last) = runs.last_mut()
        && last.end() == u64::from(start)
        && let Some(joined) = last.len.checked_add(len)
    {
        last.len = joined;
        return true;
    }
    if runs.len() >= MAX_RUNS {
        return false;
    }
    runs.push(Run { start, len });
    true
}

/// Whether any cluster is in `runs` more than once.
fn repeats(runs: &[Run]) -> bool {
    let mut sorted = runs.to_vec();
    sorted.sort_unstable_by_key(|run| run.start);
    sorted
        .iter()
        .zip(sorted.iter().skip(1))
        .any(|(run, next)| run.end() > u64::from(next.start))
}

/// One page of the source kept in memory, so that reading entry after entry
/// does not turn into one read each.
struct Pager<'a> {
    source: &'a dyn ReadAt,
    page: Vec<u8>,
    /// Offset of the page held, if any.
    at: Option<u64>,
    /// How many bytes of the page could be read.
    len: usize,
}

impl<'a> Pager<'a> {
    fn new(source: &'a dyn ReadAt) -> Self {
        Self {
            source,
            page: vec![0; PAGE_SIZE],
            at: None,
            len: 0,
        }
    }

    /// `N` bytes at `offset`, which must not cross a page boundary. `None`
    /// when they are past the end of the source or cannot be read: on a
    /// failing drive that is a bad area, not a reason to stop.
    fn get<const N: usize>(&mut self, offset: u64) -> Option<[u8; N]> {
        let within = offset.checked_rem(PAGE_BYTES)?;
        let base = offset.checked_sub(within)?;
        if self.at != Some(base) {
            self.at = Some(base);
            self.len = 0;
            while let Some(rest) = self.page.get_mut(self.len..)
                && !rest.is_empty()
            {
                let Ok(done) = u64::try_from(self.len) else {
                    break;
                };
                let Some(position) = base.checked_add(done) else {
                    break;
                };
                match self.source.read_at(position, rest) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => self.len = self.len.saturating_add(n).min(PAGE_SIZE),
                }
            }
        }
        let start = usize::try_from(within).ok()?;
        let readable = self.page.get(..self.len)?;
        readable.get(start..start.checked_add(N)?)?.try_into().ok()
    }
}

/// A folder waiting to be read.
struct Dir {
    name: String,
    /// Index of the folder it is in; `None` for the root.
    parent: Option<usize>,
    first: u32,
    /// Its size in bytes, as its entry says.
    len: u64,
    /// Whether its entry says it is one run of clusters.
    contiguous: bool,
    deleted: bool,
    depth: u32,
}

/// A position in a directory.
struct Cursor {
    runs: Vec<Run>,
    /// Index into `runs`.
    run: usize,
    /// Cluster within the run.
    cluster: u32,
    /// Byte within the cluster.
    offset: u64,
    /// Whether to record clusters as read and stop at one read before.
    mark: bool,
}

/// A file entry and the entries that follow it, as far as they were found.
struct EntrySet {
    primary: [u8; 32],
    secondaries: Vec<[u8; 32]>,
    /// How many secondaries the file entry says there are.
    want: usize,
}

/// What a set inherits from the directory it is in.
struct Context {
    folder: String,
    index: usize,
    depth: u32,
    /// Whether everything here counts as deleted.
    deleted: bool,
}

/// How following a chain stopped.
enum ChainEnd {
    /// At an end-of-chain mark.
    Marked,
    /// At the number of clusters asked for, with more to follow.
    Limit,
    /// At a value that cannot be followed.
    Broken,
}

struct Scanner<'a> {
    geometry: Geometry,
    fat: Pager<'a>,
    data: Pager<'a>,
    /// Runs of free clusters, ascending and never touching.
    free: Vec<Run>,
    /// FAT lookups left. A sound volume needs about one per cluster; a
    /// crafted one could make every file walk the same long chain.
    budget: u64,
    entries_left: u64,
    /// Directory clusters already read.
    visited: HashSet<u32>,
    /// Every folder found. Parents come before their children.
    dirs: Vec<Dir>,
    /// Existing folders still to read, as indexes into `dirs`.
    live: Vec<usize>,
    /// Deleted folders still to read.
    dead: Vec<usize>,
    sink: &'a mut dyn FnMut(FoundItem),
}

impl Scanner<'_> {
    /// The FAT's value for `cluster`.
    fn fat_entry(&mut self, cluster: u32) -> Option<u32> {
        if u64::from(cluster) >= self.geometry.fat_entries {
            return None;
        }
        let offset = u64::from(cluster).checked_mul(4)?;
        let at = self.geometry.fat_offset.checked_add(offset)?;
        self.fat.get::<4>(at).map(u32::from_le_bytes)
    }

    /// Follows the FAT from `first` for at most `max` clusters. Returns the
    /// clusters, how many they are, and why it stopped.
    fn walk(&mut self, first: u32, max: u32) -> (Vec<Run>, u32, ChainEnd) {
        let mut runs = Vec::new();
        let mut count = 0u32;
        if !self.geometry.valid(first) {
            return (runs, count, ChainEnd::Broken);
        }
        // Loop detection: `anchor` is a cluster passed earlier, moved up at
        // steps 1, 2, 4, 8... A chain that loops comes back to it.
        let (mut anchor, mut since, mut stride) = (first, 0u32, 1u32);
        let mut cluster = first;
        loop {
            if count >= max || self.budget == 0 || !extend(&mut runs, cluster, 1) {
                return (runs, count, ChainEnd::Broken);
            }
            self.budget = self.budget.saturating_sub(1);
            count = count.saturating_add(1);
            let Some(next) = self.fat_entry(cluster) else {
                return (runs, count, ChainEnd::Broken);
            };
            if next > FAT_BAD || count == max {
                // The anchor ends a long walk round a loop early, but a loop
                // can fit inside `max` steps before the anchor is in it.
                // No cluster may appear twice.
                let end = if repeats(&runs) {
                    ChainEnd::Broken
                } else if next > FAT_BAD {
                    ChainEnd::Marked
                } else {
                    ChainEnd::Limit
                };
                return (runs, count, end);
            }
            if !self.geometry.valid(next) || next == anchor {
                return (runs, count, ChainEnd::Broken);
            }
            since = since.saturating_add(1);
            if since == stride {
                (anchor, since, stride) = (next, 0, stride.saturating_mul(2));
            }
            cluster = next;
        }
    }

    /// Whether every cluster of `run` is free.
    fn is_free(&self, run: Run) -> bool {
        self.free
            .partition_point(|free| free.start <= run.start)
            .checked_sub(1)
            .and_then(|index| self.free.get(index))
            .is_some_and(|free| free.end() >= run.end())
    }

    /// `first` and then the next free clusters after it, `count` in all.
    /// This is where a deleted file most likely was when its chain is gone:
    /// it was written into the gaps between files that are still there.
    fn over_free(&mut self, first: u32, count: u32) -> Option<Vec<Run>> {
        let mut runs = vec![Run {
            start: first,
            len: 1,
        }];
        let mut left = count.checked_sub(1)?;
        let mut position = first.checked_add(1)?;
        let mut index = self
            .free
            .partition_point(|free| free.end() <= u64::from(position));
        while left > 0 {
            let free = *self.free.get(index)?;
            self.budget = self.budget.checked_sub(1)?;
            let start = free.start.max(position);
            let room = u32::try_from(free.end().checked_sub(u64::from(start))?).ok()?;
            let take = left.min(room);
            if !extend(&mut runs, start, take) {
                return None;
            }
            left = left.checked_sub(take)?;
            position = start.checked_add(take)?;
            index = index.checked_add(1)?;
        }
        Some(runs)
    }

    /// The clusters of something that starts at `first` and needs `count`
    /// of them, and whether that is certain. `None` when no answer fits the
    /// volume.
    fn resolve(
        &mut self,
        first: u32,
        count: u32,
        contiguous: bool,
        deleted: bool,
    ) -> Option<(Vec<Run>, bool)> {
        let straight = self.geometry.span(first, count);
        if contiguous {
            return straight.map(|run| (vec![run], true));
        }
        if count == 0 || !self.geometry.valid(first) {
            return None;
        }
        let (runs, found, end) = self.walk(first, count);
        if !deleted {
            // A chain that goes on past the size is still the file's chain.
            return if found == count && !matches!(end, ChainEnd::Broken) {
                Some((runs, true))
            } else {
                straight.map(|run| (vec![run], false))
            };
        }
        // exFAT does not have to clear the chain of a deleted file. It is
        // believed only when it has exactly the length the size asks for and
        // none of its clusters has been given to another file since.
        if found == count
            && matches!(end, ChainEnd::Marked)
            && runs.iter().all(|run| self.is_free(*run))
        {
            return Some((runs, true));
        }
        self.over_free(first, count)
            .or_else(|| straight.map(|run| vec![run]))
            .map(|runs| (runs, false))
    }

    /// The clusters of the folder at `index` in `dirs`.
    fn dir_runs(&mut self, index: usize) -> Vec<Run> {
        let Some(dir) = self.dirs.get(index) else {
            return Vec::new();
        };
        let (first, len, contiguous, deleted) = (dir.first, dir.len, dir.contiguous, dir.deleted);
        let follow_to_end = dir.parent.is_none() || (!contiguous && !deleted);
        let size = self.geometry.cluster_size;
        let max = MAX_DIR_BYTES.checked_div(size).unwrap_or(1).max(1);
        if follow_to_end {
            // The chain decides how long an existing folder is. Whatever
            // part of it can be followed is read.
            return self.walk(first, u32::try_from(max).unwrap_or(1)).0;
        }
        let count = u32::try_from(len.div_ceil(size).clamp(1, max)).unwrap_or(1);
        self.resolve(first, count, contiguous, deleted)
            .or_else(|| self.resolve(first, 1, contiguous, deleted))
            .map(|(runs, _)| runs)
            .unwrap_or_default()
    }

    /// The next entry of a directory: `Some(None)` for a stretch that cannot
    /// be read, `None` at the end.
    fn next_entry(&mut self, cursor: &mut Cursor) -> Option<Option<[u8; 32]>> {
        let mut run = *cursor.runs.get(cursor.run)?;
        if cursor.cluster >= run.len {
            cursor.run = cursor.run.checked_add(1)?;
            cursor.cluster = 0;
            run = *cursor.runs.get(cursor.run)?;
        }
        let cluster = run.start.checked_add(cursor.cluster)?;
        // A cluster read before means a loop, or two folders that claim the
        // same cluster. Either way it is not read twice.
        if cursor.offset == 0 && cursor.mark && !self.visited.insert(cluster) {
            return None;
        }
        self.entries_left = self.entries_left.checked_sub(1)?;
        let at = self.geometry.offset(cluster)?.checked_add(cursor.offset)?;
        let entry = self.data.get::<32>(at);
        // An unreadable entry means an unreadable page: go on after it.
        let step = match entry {
            Some(_) => ENTRY_SIZE,
            None => PAGE_BYTES.checked_sub(at.checked_rem(PAGE_BYTES)?)?,
        };
        cursor.offset = cursor.offset.checked_add(step)?;
        if cursor.offset >= self.geometry.cluster_size {
            cursor.offset = 0;
            cursor.cluster = cursor.cluster.checked_add(1)?;
        }
        Some(entry)
    }

    /// Finds the allocation bitmap (first cluster and length) and the volume
    /// label in the root directory.
    fn volume_entries(&mut self) -> (Option<(u32, u64)>, Option<String>) {
        let mut cursor = Cursor {
            runs: self.dir_runs(0),
            run: 0,
            cluster: 0,
            offset: 0,
            mark: false,
        };
        let (mut bitmap, mut label) = (None, None);
        while let Some(entry) = self.next_entry(&mut cursor) {
            let Some(entry) = entry else { continue };
            match entry[0] {
                0 => break,
                // A volume with two FATs has two bitmaps; the first FAT's is
                // the one whose flag bit is clear.
                TYPE_BITMAP if bitmap.is_none() || entry[1] & 1 == 0 => {
                    bitmap = Some((u32_at(&entry, 20), u64_at(&entry, 24)));
                }
                TYPE_LABEL if label.is_none() => {
                    let units = utf16_units(entry.get(2..24).unwrap_or_default());
                    label = text(&units, usize::from(entry[1].min(11)));
                }
                _ => {}
            }
        }
        (bitmap, label)
    }

    /// Builds the list of free clusters from the allocation bitmap. Clusters
    /// the bitmap does not cover, or all of them when there is no bitmap,
    /// count as free: for recovery it is safer to search too much.
    fn load_free(&mut self, bitmap: Option<(u32, u64)>) {
        let count = self.geometry.cluster_count;
        let size = self.geometry.cluster_size;
        let mut free = Vec::new();
        // The first cluster of the free run being built.
        let mut open: Option<u32> = None;
        // How many clusters have been decided.
        let mut index = 0u32;
        if let Some((first, len)) = bitmap {
            let bits = u32::try_from(len.saturating_mul(8).min(u64::from(count))).unwrap_or(count);
            let bytes = u64::from(bits).div_ceil(8);
            let clusters = u32::try_from(bytes.div_ceil(size)).unwrap_or(u32::MAX);
            let runs = self
                .resolve(first, clusters, false, false)
                .map(|(runs, _)| runs)
                .unwrap_or_default();
            'bitmap: for run in runs {
                for step in 0..run.len {
                    let cluster = run.start.saturating_add(step);
                    let Some(base) = self.geometry.offset(cluster) else {
                        break 'bitmap;
                    };
                    let mut offset = 0u64;
                    while offset < size {
                        if index >= bits || free.len().saturating_add(1) >= MAX_FREE_RUNS {
                            break 'bitmap;
                        }
                        // An unreadable part of the bitmap counts as free.
                        let word = self
                            .data
                            .get::<8>(base.saturating_add(offset))
                            .map_or(0, u64::from_le_bytes);
                        let width = bits.saturating_sub(index).min(64);
                        let nothing_changes =
                            (word == 0 && open.is_some()) || (word == u64::MAX && open.is_none());
                        for bit in 0..if nothing_changes { 0 } else { width } {
                            let cluster = index.saturating_add(bit).saturating_add(2);
                            let is_free = word.checked_shr(bit).unwrap_or(0) & 1 == 0;
                            match (is_free, open) {
                                (true, None) => open = Some(cluster),
                                (false, Some(start)) => {
                                    free.push(Run {
                                        start,
                                        len: cluster.saturating_sub(start),
                                    });
                                    open = None;
                                }
                                _ => {}
                            }
                        }
                        index = index.saturating_add(width);
                        offset = offset.saturating_add(8);
                    }
                }
            }
        }
        let start = open.unwrap_or(index.saturating_add(2));
        let end = count.saturating_add(2);
        if start < end {
            free.push(Run {
                start,
                len: end.saturating_sub(start),
            });
        }
        self.free = free;
    }

    /// The path of the folder at `index`, with `/` between its parts.
    fn path(&self, mut index: usize) -> String {
        let mut parts = Vec::new();
        while let Some(dir) = self.dirs.get(index)
            && let Some(parent) = dir.parent
        {
            parts.push(dir.name.as_str());
            index = parent;
        }
        parts.reverse();
        parts.join("/")
    }

    /// Reads the folder at `index`: reports its files and queues its folders.
    fn read_dir(&mut self, index: usize) {
        let Some(dir) = self.dirs.get(index) else {
            return;
        };
        let mut context = Context {
            folder: String::new(),
            index,
            depth: dir.depth,
            deleted: dir.deleted,
        };
        context.folder = self.path(index);
        let mut cursor = Cursor {
            runs: self.dir_runs(index),
            run: 0,
            cluster: 0,
            offset: 0,
            mark: true,
        };
        let mut pending: Option<EntrySet> = None;
        while let Some(entry) = self.next_entry(&mut cursor) {
            if let Some(entry) = entry
                && entry[0] & SECONDARY != 0
                && let Some(set) = pending.as_mut()
                && set.secondaries.len() < set.want
            {
                set.secondaries.push(entry);
                continue;
            }
            // Anything else ends the set before it, complete or not.
            if let Some(set) = pending.take() {
                self.finish(&set, &context);
            }
            match entry {
                Some(entry) if entry[0] & !IN_USE == TYPE_FILE => {
                    pending = Some(EntrySet {
                        primary: entry,
                        secondaries: Vec::new(),
                        want: usize::from(entry[1]),
                    });
                }
                // The end mark: no entry after it is in use, whatever its
                // type says. What follows can only be left over from before.
                Some(entry) if entry[0] == 0 => context.deleted = true,
                _ => {}
            }
        }
        if let Some(set) = pending.take() {
            self.finish(&set, &context);
        }
    }

    /// Turns an entry set into a reported file or a queued folder.
    fn finish(&mut self, set: &EntrySet, context: &Context) {
        let Some(stream) = set
            .secondaries
            .first()
            .filter(|entry| entry[0] & !IN_USE == TYPE_STREAM)
        else {
            return;
        };
        let deleted = context.deleted || set.primary[0] & IN_USE == 0;
        // A set that fails its checksum, or lost entries, is still reported:
        // on a damaged volume it may be the only trace of the file. It just
        // cannot be called certain.
        let sound = set.secondaries.len() == set.want && checksum(set) == u16_at(&set.primary, 2);
        let name = set_name(set.secondaries.get(1..).unwrap_or_default(), stream[3]);
        let contiguous = stream[1] & 2 != 0;
        let valid_len = u64_at(stream, 8);
        let first = u32_at(stream, 20);
        let size = u64_at(stream, 24);

        if u16_at(&set.primary, 4) & 0x10 != 0 {
            if context.depth < MAX_DEPTH && self.dirs.len() < MAX_DIRS && self.geometry.valid(first)
            {
                let index = self.dirs.len();
                self.dirs.push(Dir {
                    name: name.unwrap_or_else(|| "_".to_owned()),
                    parent: Some(context.index),
                    first,
                    len: size,
                    contiguous,
                    deleted,
                    depth: context.depth.saturating_add(1),
                });
                if deleted {
                    self.dead.push(index);
                } else {
                    self.live.push(index);
                }
            }
            return;
        }

        let (runs, certain) = if size == 0 {
            (Vec::new(), true)
        } else {
            // A size that does not fit the volume from the first cluster on
            // describes no file that could be read back.
            let Ok(count) = u32::try_from(size.div_ceil(self.geometry.cluster_size)) else {
                return;
            };
            let Some(found) = self.resolve(first, count, contiguous, deleted) else {
                return;
            };
            found
        };
        let extents = runs
            .iter()
            .filter_map(|run| self.geometry.extent(*run))
            .collect();
        let state = if deleted {
            State::Deleted
        } else {
            State::Existing
        };
        let mut item = FoundItem::new(size, extents, Origin::Filesystem, state);
        item.extents_certain = certain && sound && valid_len <= size;
        item.kind = name
            .as_deref()
            .and_then(|name| name.rsplit_once('.'))
            .map_or(Kind::Other, |(_, extension)| kind_of_extension(extension));
        let known = |value| Sourced::new(value, Provenance::Filesystem);
        item.created =
            timestamp(u32_at(&set.primary, 8), set.primary[20], set.primary[22]).map(known);
        item.modified =
            timestamp(u32_at(&set.primary, 12), set.primary[21], set.primary[23]).map(known);
        item.name = name.map(|name| Sourced::new(name, Provenance::Filesystem));
        item.folder = Some(Sourced::new(context.folder.clone(), Provenance::Filesystem));
        (self.sink)(item);
    }
}

/// The checksum the file entry of `set` should carry: every byte of the set
/// except the checksum itself. For a deleted set the in-use bits are put
/// back first, because the checksum was made when they were set.
fn checksum(set: &EntrySet) -> u16 {
    let restore = if set.primary[0] & IN_USE == 0 {
        IN_USE
    } else {
        0
    };
    let mut sum = 0u16;
    for (number, entry) in iter::once(&set.primary).chain(&set.secondaries).enumerate() {
        for (at, &byte) in entry.iter().enumerate() {
            if number == 0 && (at == 2 || at == 3) {
                continue;
            }
            let byte = if at == 0 { byte | restore } else { byte };
            sum = sum.rotate_right(1).wrapping_add(u16::from(byte));
        }
    }
    sum
}

/// The name held by the file name entries at the start of `entries`, cut to
/// the `declared` length. Shorter when entries are missing.
fn set_name(entries: &[[u8; 32]], declared: u8) -> Option<String> {
    let mut units = Vec::new();
    for entry in entries {
        if entry[0] & !IN_USE != TYPE_NAME {
            break;
        }
        units.extend(utf16_units(entry.get(2..).unwrap_or_default()));
    }
    text(&units, usize::from(declared))
}

/// The UTF-16 code units in `bytes`.
fn utf16_units(bytes: &[u8]) -> Vec<u16> {
    bytes.chunks_exact(2).map(|pair| u16_at(pair, 0)).collect()
}

/// At most `len` code units of `units` as text, ending at the first NUL.
/// Characters that would be read as part of a path are replaced: no valid
/// exFAT name has them.
fn text(units: &[u16], len: usize) -> Option<String> {
    let units = units.get(..len).unwrap_or(units);
    let end = units
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(units.len());
    let text: String = String::from_utf16_lossy(units.get(..end)?)
        .chars()
        .map(|c| {
            if c.is_control() || c == '/' || c == '\\' {
                '_'
            } else {
                c
            }
        })
        .collect();
    (!text.is_empty()).then_some(text)
}

/// An exFAT timestamp as seconds since 1970-01-01 UTC, or `None` when it is
/// not a real date.
///
/// `stamp` is local time to two seconds, `centis` adds 0 to 199 hundredths
/// of a second, and `zone` says how far local time is from UTC when its top
/// bit is set. Without it the time is read as UTC.
fn timestamp(stamp: u32, centis: u8, zone: u8) -> Option<i64> {
    /// Days before each month in a year that is not a leap year.
    const BEFORE: [u32; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let years = stamp >> 25;
    let month = (stamp >> 21) & 0xF;
    let day = (stamp >> 16) & 0x1F;
    let hour = (stamp >> 11) & 0x1F;
    let minute = (stamp >> 5) & 0x3F;
    let second = (stamp & 0x1F).saturating_mul(2);
    // Years count from 1980; of those exFAT can store, only 2100 is
    // divisible by four and not a leap year.
    let leap = years.is_multiple_of(4) && years != 120;
    let month_len = match month {
        2 => 28u32.saturating_add(u32::from(leap)),
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return None,
    };
    if day == 0 || day > month_len || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let leap_days = (years.saturating_add(3) / 4).saturating_sub(u32::from(years > 120));
    let days = years
        .saturating_mul(365)
        .saturating_add(leap_days)
        .saturating_add(*BEFORE.get(usize::try_from(month.checked_sub(1)?).ok()?)?)
        .saturating_add(u32::from(leap && month > 2))
        .saturating_add(day.checked_sub(1)?);
    let in_day = hour
        .saturating_mul(3600)
        .saturating_add(minute.saturating_mul(60))
        .saturating_add(second)
        .saturating_add(u32::from((100..200).contains(&centis)));
    let local = EPOCH_1980
        .saturating_add(i64::from(days).saturating_mul(86_400))
        .saturating_add(i64::from(in_day));
    // Seven bits, signed, in quarters of an hour east of UTC.
    let quarters = if zone & 0x80 == 0 {
        0
    } else {
        i64::from(i8::from_le_bytes([zone.wrapping_shl(1)]) >> 1)
    };
    Some(local.saturating_sub(quarters.saturating_mul(900)))
}

/// `N` bytes of `bytes` at `at`, or zeros when they are not there.
fn bytes_at<const N: usize>(bytes: &[u8], at: usize) -> [u8; N] {
    at.checked_add(N)
        .and_then(|end| bytes.get(at..end))
        .and_then(|found| found.try_into().ok())
        .unwrap_or([0; N])
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(bytes_at(bytes, at))
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes_at(bytes, at))
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes_at(bytes, at))
}

#[cfg(test)]
#[allow(clippy::arithmetic_side_effects)]
mod tests {
    use super::*;

    /// Packs a date and time the way exFAT stores it.
    fn stamp(year: u32, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> u32 {
        (year - 1980) << 25 | month << 21 | day << 16 | hour << 11 | minute << 5 | (second / 2)
    }

    #[test]
    fn timestamps_convert_to_unix_seconds() {
        assert_eq!(
            timestamp(stamp(1980, 1, 1, 0, 0, 0), 0, 0),
            Some(315_532_800)
        );
        assert_eq!(
            timestamp(stamp(2024, 2, 29, 12, 34, 56), 0, 0),
            Some(1_709_210_096)
        );
        assert_eq!(
            timestamp(stamp(2000, 3, 1, 0, 0, 0), 0, 0),
            Some(951_868_800)
        );
        // 2100 is not a leap year: 1 March follows 28 February.
        assert_eq!(
            timestamp(stamp(2100, 3, 1, 0, 0, 0), 0, 0),
            Some(4_107_542_400)
        );
        assert_eq!(
            timestamp(stamp(2107, 12, 31, 23, 59, 58), 0, 0),
            Some(4_354_819_198)
        );
    }

    #[test]
    fn hundredths_add_the_odd_second() {
        let base = stamp(2024, 2, 29, 12, 34, 56);
        assert_eq!(timestamp(base, 99, 0), Some(1_709_210_096));
        assert_eq!(timestamp(base, 100, 0), Some(1_709_210_097));
        assert_eq!(timestamp(base, 199, 0), Some(1_709_210_097));
        assert_eq!(timestamp(base, 200, 0), Some(1_709_210_096));
    }

    #[test]
    fn the_zone_moves_local_time_to_utc() {
        let base = stamp(2024, 2, 29, 12, 34, 56);
        // UTC+07:00 is 28 quarters of an hour east.
        assert_eq!(timestamp(base, 0, 0x80 | 28), Some(1_709_210_096 - 25_200));
        // UTC-05:00 is -20, which is 108 in seven bits.
        assert_eq!(timestamp(base, 0, 0x80 | 108), Some(1_709_210_096 + 18_000));
        // Without the valid bit the offset is ignored.
        assert_eq!(timestamp(base, 0, 28), Some(1_709_210_096));
    }

    #[test]
    fn impossible_dates_are_not_dates() {
        assert_eq!(timestamp(0, 0, 0), None);
        assert_eq!(timestamp(stamp(2023, 2, 29, 0, 0, 0), 0, 0), None);
        assert_eq!(timestamp(stamp(2100, 2, 29, 0, 0, 0), 0, 0), None);
        assert_eq!(timestamp(stamp(2024, 13, 1, 0, 0, 0), 0, 0), None);
        assert_eq!(timestamp(stamp(2024, 4, 31, 0, 0, 0), 0, 0), None);
        assert_eq!(timestamp(stamp(2024, 1, 1, 24, 0, 0), 0, 0), None);
        assert_eq!(timestamp(stamp(2024, 1, 1, 0, 60, 0), 0, 0), None);
        assert_eq!(timestamp(stamp(2024, 1, 1, 0, 0, 60), 0, 0), None);
        assert_eq!(timestamp(u32::MAX, 255, 255), None);
    }

    #[test]
    fn names_stop_at_the_declared_length_and_at_nul() {
        let units: Vec<u16> = "photo.jpg\0junk".encode_utf16().collect();
        assert_eq!(text(&units, 5).as_deref(), Some("photo"));
        assert_eq!(text(&units, 200).as_deref(), Some("photo.jpg"));
        assert_eq!(text(&units, 0), None);
        let units: Vec<u16> = "a/b\\c\n".encode_utf16().collect();
        assert_eq!(text(&units, 6).as_deref(), Some("a_b_c_"));
    }
}
