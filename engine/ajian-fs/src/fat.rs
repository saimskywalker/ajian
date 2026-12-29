//! FAT12, FAT16 and FAT32.
//!
//! The scan walks the directory tree from the root and reports every regular
//! file, deleted ones included. Deleting a file on FAT overwrites the first
//! byte of its directory entry with `0xE5` and clears its cluster chain; the
//! rest of the entry (name, size, dates, first cluster) and the data stay
//! until something reuses them. A deleted file is therefore reported with a
//! guess: it starts at its first cluster and continues through the clusters
//! that are free now.

use std::collections::HashSet;
use std::ops::Range;

use ajian_io::ReadAt;
use ajian_model::{Extent, FoundItem, Origin, Provenance, Sourced, State, kind_of_extension};

use crate::{FsKind, Result, VolumeInfo};

/// The size of a directory entry in bytes.
const ENTRY_SIZE: usize = 32;
/// How deep the walk follows folders. Paths on FAT are at most 260
/// characters, so a real tree is far shallower.
const MAX_DEPTH: u32 = 64;
/// How many directory entries one scan looks at before it stops.
const MAX_ENTRIES: u64 = 8_000_000;
/// How many clusters a deleted folder is followed through free space after
/// its first one.
const MAX_GUESSED_DIR_CLUSTERS: u32 = 256;
/// How many runs of free space are listed one by one. A volume more
/// fragmented than this gets the rest of its space reported as one run.
const MAX_FREE_RUNS: usize = 1 << 20;
/// How much of the allocation table is held in memory at a time.
const FAT_WINDOW: u64 = 64 * 1024;
/// The most entries a long name can span (255 characters, 13 per entry).
const MAX_LFN_ENTRIES: usize = 20;

const ATTR_VOLUME: u8 = 0x08;
const ATTR_DIRECTORY: u8 = 0x10;
const ATTR_LFN: u8 = 0x0F;
const DELETED: u8 = 0xE5;

/// Scans `source` if it holds this filesystem; `Ok(None)` if it does not.
pub(crate) fn scan(
    source: &dyn ReadAt,
    sink: &mut dyn FnMut(FoundItem),
) -> Result<Option<VolumeInfo>> {
    let mut boot = [0u8; 512];
    if source.size() < 512 {
        return Ok(None);
    }
    source.read_exact_at(0, &mut boot)?;
    let Some(geo) = parse_boot(&boot, source.size()) else {
        return Ok(None);
    };

    let clusters = u64::from(geo.end_cluster.saturating_sub(2));
    let mut scanner = Scanner {
        fat: Fat {
            source,
            window: Vec::new(),
            window_start: u64::MAX,
            // A sound volume needs one lookup per cluster in use. Deleted
            // files and cross-linked chains add to that, so allow a
            // generous multiple before giving up.
            budget: clusters.saturating_mul(32).saturating_add(1 << 20),
            geo,
        },
        sink,
        visited: HashSet::new(),
        existing: Vec::new(),
        deleted: Vec::new(),
        entries_left: MAX_ENTRIES,
        label: None,
    };
    scanner.walk();

    let unallocated = scanner.fat.unallocated();
    let geo = &scanner.fat.geo;
    Ok(Some(VolumeInfo {
        kind: geo.kind,
        label: scanner.label.or_else(|| geo.boot_label.clone()),
        cluster_size: geo.cluster_size,
        data_offset: geo.data_offset,
        clusters: Extent::new(geo.data_offset, clusters.saturating_mul(geo.cluster_size)),
        unallocated,
    }))
}

/// Where things are on the volume, in bytes from its start.
#[derive(Debug)]
struct Geometry {
    kind: FsKind,
    fat_offset: u64,
    /// The length of one copy of the allocation table.
    fat_len: u64,
    fat_copies: u8,
    /// The fixed root directory of FAT12 and FAT16.
    root_offset: u64,
    root_len: u64,
    /// The first cluster of the root directory of FAT32.
    root_cluster: u32,
    /// The byte offset of cluster 2, the first one.
    data_offset: u64,
    sector_size: u64,
    cluster_size: u64,
    /// One past the last usable cluster number. Never beyond what the
    /// allocation table can describe or what the source holds.
    end_cluster: u32,
    /// The label in the boot sector, used when the root has none.
    boot_label: Option<String>,
}

fn le16(bytes: &[u8], at: usize) -> u16 {
    bytes
        .get(at..)
        .and_then(|rest| rest.first_chunk::<2>())
        .map_or(0, |chunk| u16::from_le_bytes(*chunk))
}

fn le32(bytes: &[u8], at: usize) -> u32 {
    bytes
        .get(at..)
        .and_then(|rest| rest.first_chunk::<4>())
        .map_or(0, |chunk| u32::from_le_bytes(*chunk))
}

/// Reads the BIOS parameter block. `None` when the sector is not the boot
/// sector of a FAT volume.
fn parse_boot(boot: &[u8; 512], source_size: u64) -> Option<Geometry> {
    if boot[510] != 0x55 || boot[511] != 0xAA || !matches!(boot[0], 0xEB | 0xE9) {
        return None;
    }
    // exFAT and NTFS boot sectors share the signature and the jump.
    if matches!(&boot[3..11], b"EXFAT   " | b"NTFS    ") {
        return None;
    }
    let sector = u64::from(le16(boot, 11));
    if !matches!(sector, 512 | 1024 | 2048 | 4096) {
        return None;
    }
    let sectors_per_cluster = u64::from(boot[13]);
    if !sectors_per_cluster.is_power_of_two() {
        return None;
    }
    let reserved = u64::from(le16(boot, 14));
    let fat_copies = boot[16];
    let media = boot[21];
    if reserved == 0 || !(1..=2).contains(&fat_copies) || (media != 0xF0 && media < 0xF8) {
        return None;
    }
    let root_entries = u64::from(le16(boot, 17));
    let total_sectors = match le16(boot, 19) {
        0 => u64::from(le32(boot, 32)),
        n => u64::from(n),
    };
    let fat_sectors_16 = u64::from(le16(boot, 22));
    let fat_sectors = match fat_sectors_16 {
        0 => u64::from(le32(boot, 36)),
        n => n,
    };
    if total_sectors == 0 || fat_sectors == 0 {
        return None;
    }

    let root_len = root_entries.checked_mul(32)?;
    let root_sectors = root_len.div_ceil(sector);
    let fat_area = fat_sectors.checked_mul(u64::from(fat_copies))?;
    let root_sector = reserved.checked_add(fat_area)?;
    let data_sector = root_sector.checked_add(root_sectors)?;
    let data_sectors = total_sectors.checked_sub(data_sector)?;
    let clusters = data_sectors.checked_div(sectors_per_cluster)?;
    if clusters == 0 {
        return None;
    }
    // The cluster count alone decides the variant; these limits are from
    // the specification.
    let kind = match clusters {
        0..4085 => FsKind::Fat12,
        4085..65525 => FsKind::Fat16,
        _ => FsKind::Fat32,
    };
    let root_cluster = le32(boot, 44);
    let fields_fit = match kind {
        FsKind::Fat32 => fat_sectors_16 == 0 && root_entries == 0 && root_cluster >= 2,
        _ => fat_sectors_16 != 0 && root_entries != 0,
    };
    if !fields_fit {
        return None;
    }

    let fat_len = fat_sectors.checked_mul(sector)?;
    let cluster_size = sectors_per_cluster.checked_mul(sector)?;
    let data_offset = data_sector.checked_mul(sector)?;
    let entry_bits: u64 = match kind {
        FsKind::Fat12 => 12,
        FsKind::Fat16 => 16,
        _ => 32,
    };
    let described_by_fat = fat_len.checked_mul(8)?.checked_div(entry_bits)?;
    let held_by_source = source_size
        .saturating_sub(data_offset)
        .checked_div(cluster_size)?
        .saturating_add(2);
    let end_cluster = clusters
        .saturating_add(2)
        .min(described_by_fat)
        .min(held_by_source)
        .min(0x0FFF_FFF7);

    let label_at: usize = if kind == FsKind::Fat32 { 71 } else { 43 };
    let has_label = boot.get(label_at.checked_sub(5)?) == Some(&0x29);
    let boot_label = boot
        .get(label_at..label_at.checked_add(11)?)
        .filter(|_| has_label)
        .map(label_text)
        .filter(|label| !label.is_empty() && label != "NO NAME");

    Some(Geometry {
        kind,
        fat_offset: reserved.checked_mul(sector)?,
        fat_len,
        fat_copies,
        root_offset: root_sector.checked_mul(sector)?,
        root_len,
        root_cluster,
        data_offset,
        sector_size: sector,
        cluster_size,
        end_cluster: u32::try_from(end_cluster).ok()?,
        boot_label,
    })
}

/// Reads until `buf` is full, the source ends or a read fails, and returns
/// how many bytes arrived.
fn read_some(source: &dyn ReadAt, offset: u64, buf: &mut [u8]) -> usize {
    let mut done = 0usize;
    while let Some(rest) = buf.get_mut(done..).filter(|rest| !rest.is_empty()) {
        let Ok(count) = u64::try_from(done) else {
            break;
        };
        let Some(pos) = offset.checked_add(count) else {
            break;
        };
        match source.read_at(pos, rest) {
            Ok(n) if n > 0 => done = done.saturating_add(n),
            _ => break,
        }
    }
    done.min(buf.len())
}

/// Reads directory data into `buf` and returns the parts that arrived, in
/// order. Only when the whole does not read is it read sector by sector, so
/// that a bad sector costs the entries in it and not the rest.
fn read_parts(source: &dyn ReadAt, offset: u64, sector: u64, buf: &mut [u8]) -> Vec<Range<usize>> {
    let whole = 0..buf.len();
    if source.read_exact_at(offset, buf).is_ok() {
        return vec![whole];
    }
    // Nothing of what was in the buffer before may pass for an entry.
    buf.fill(0);
    let mut parts: Vec<Range<usize>> = Vec::new();
    let mut at = 0usize;
    let step = usize::try_from(sector).unwrap_or(0).max(ENTRY_SIZE);
    for piece in buf.chunks_mut(step) {
        let got = u64::try_from(at)
            .ok()
            .and_then(|skip| offset.checked_add(skip))
            .map_or(0, |pos| read_some(source, pos, piece));
        let end = at.saturating_add(got);
        match parts.last_mut() {
            Some(last) if last.end == at => last.end = end,
            _ if got > 0 => parts.push(at..end),
            _ => {}
        }
        at = at.saturating_add(piece.len());
    }
    parts
}

/// What the allocation table says about a cluster.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Link {
    /// Not in use.
    Free,
    /// In use; the chain continues at this cluster.
    Next(u32),
    /// In use and the last of its chain, marked bad, or pointing nowhere.
    End,
}

/// The allocation table, read through a small window so that a table of any
/// size costs the same memory.
struct Fat<'s> {
    source: &'s dyn ReadAt,
    geo: Geometry,
    window: Vec<u8>,
    window_start: u64,
    /// How many more chain steps the scan may take. Keeps a crafted volume,
    /// where every entry claims the whole disk, from running for days.
    budget: u64,
}

impl Fat<'_> {
    fn in_range(&self, cluster: u32) -> bool {
        (2..self.geo.end_cluster).contains(&cluster)
    }

    /// Takes one step from the budget; `false` when it is used up.
    fn spend(&mut self) -> bool {
        match self.budget.checked_sub(1) {
            Some(left) => {
                self.budget = left;
                true
            }
            None => false,
        }
    }

    fn link(&mut self, cluster: u32) -> Link {
        if !self.in_range(cluster) {
            return Link::End;
        }
        let n = u64::from(cluster);
        let raw = match self.geo.kind {
            FsKind::Fat12 => {
                // Entries are 12 bits, packed two to three bytes.
                let pair = le16(&self.table_bytes(n.saturating_add(n / 2)), 0);
                u32::from(if cluster % 2 == 1 {
                    pair >> 4
                } else {
                    pair & 0x0FFF
                })
            }
            FsKind::Fat16 => u32::from(le16(&self.table_bytes(n.saturating_mul(2)), 0)),
            _ => le32(&self.table_bytes(n.saturating_mul(4)), 0) & 0x0FFF_FFFF,
        };
        match raw {
            0 => Link::Free,
            next if self.in_range(next) => Link::Next(next),
            // End-of-chain and bad-cluster marks are all above the range.
            _ => Link::End,
        }
    }

    /// Four bytes of the table at `pos`, zero where the table cannot be read.
    fn table_bytes(&mut self, pos: u64) -> [u8; 4] {
        let start = pos.saturating_sub(pos % FAT_WINDOW);
        if start != self.window_start {
            self.load_window(start);
        }
        let mut out = [0u8; 4];
        let at = usize::try_from(pos.saturating_sub(start)).unwrap_or(usize::MAX);
        if let Some(found) = self.window.get(at..) {
            for (to, from) in out.iter_mut().zip(found) {
                *to = *from;
            }
        }
        out
    }

    /// Loads the window that starts at `start`, from the first copy of the
    /// table that reads completely. Unreadable parts stay zero, which reads
    /// as free space.
    fn load_window(&mut self, start: u64) {
        // Four bytes more than the step, so an entry that straddles two
        // windows is whole in the first.
        let want = self
            .geo
            .fat_len
            .saturating_sub(start)
            .min(FAT_WINDOW.saturating_add(4));
        let want = usize::try_from(want).unwrap_or(0);
        self.window_start = start;
        self.window.clear();
        self.window.resize(want, 0);
        for copy in 0..u64::from(self.geo.fat_copies) {
            let offset = copy
                .checked_mul(self.geo.fat_len)
                .and_then(|skip| skip.checked_add(self.geo.fat_offset))
                .and_then(|base| base.checked_add(start));
            let Some(offset) = offset else {
                break;
            };
            if read_some(self.source, offset, &mut self.window) == want {
                return;
            }
            self.window.fill(0);
        }
        // No copy is whole: keep what the first one gives.
        if let Some(offset) = self.geo.fat_offset.checked_add(start) {
            read_some(self.source, offset, &mut self.window);
        }
    }

    fn cluster_offset(&self, cluster: u32) -> Option<u64> {
        if !self.in_range(cluster) {
            return None;
        }
        u64::from(cluster)
            .checked_sub(2)?
            .checked_mul(self.geo.cluster_size)?
            .checked_add(self.geo.data_offset)
    }

    /// Appends `cluster` to `runs`, growing the last run when it is adjacent.
    fn push_cluster(&self, runs: &mut Vec<Extent>, cluster: u32) -> Option<()> {
        let offset = self.cluster_offset(cluster)?;
        match runs.last_mut() {
            Some(last) if last.end() == Some(offset) => {
                last.len = last.len.checked_add(self.geo.cluster_size)?;
            }
            _ => runs.push(Extent::new(offset, self.geo.cluster_size)),
        }
        Some(())
    }

    /// The first `need` clusters of the chain that starts at `start`.
    /// `None` when the chain is shorter, loops or leaves the volume.
    fn chain(&mut self, start: u32, need: u64) -> Option<Vec<Extent>> {
        let mut runs = Vec::new();
        let mut cluster = start;
        // Brent's cycle detection: `mark` trails behind and is moved up
        // after 1, 2, 4, ... steps; meeting it again means a loop.
        let (mut mark, mut steps, mut limit) = (start, 0u64, 1u64);
        for taken in 1..=need {
            if !self.spend() {
                return None;
            }
            self.push_cluster(&mut runs, cluster)?;
            if taken == need {
                break;
            }
            let Link::Next(next) = self.link(cluster) else {
                return None;
            };
            if next == mark {
                return None;
            }
            steps = steps.saturating_add(1);
            if steps == limit {
                (mark, steps, limit) = (next, 0, limit.saturating_mul(2));
            }
            cluster = next;
        }
        Some(runs)
    }

    /// Where a deleted file of `need` clusters most likely is: `start` and
    /// the free clusters after it, stepping over clusters that other files
    /// hold. `None` when `start` itself is in use again (the file is
    /// overwritten) or the volume ends first.
    fn guess(&mut self, start: u32, need: u64) -> Option<Vec<Extent>> {
        let mut runs = Vec::new();
        let mut cluster = start;
        let mut taken = 0u64;
        while taken < need {
            if !self.in_range(cluster) || !self.spend() {
                return None;
            }
            if self.link(cluster) == Link::Free {
                self.push_cluster(&mut runs, cluster)?;
                taken = taken.saturating_add(1);
            } else if taken == 0 {
                return None;
            }
            cluster = cluster.checked_add(1)?;
        }
        Some(runs)
    }

    /// The first free cluster after `cluster`.
    fn next_free(&mut self, cluster: u32) -> Option<u32> {
        let mut candidate = cluster.checked_add(1)?;
        while self.in_range(candidate) && self.spend() {
            if self.link(candidate) == Link::Free {
                return Some(candidate);
            }
            candidate = candidate.checked_add(1)?;
        }
        None
    }

    /// The free space of the volume as byte runs, ascending and merged.
    fn unallocated(&mut self) -> Vec<Extent> {
        let mut runs = Vec::new();
        let mut run_start = None;
        let end = self.geo.end_cluster;
        for cluster in 2..end {
            let free = self.link(cluster) == Link::Free;
            match (free, run_start) {
                (true, None) => run_start = Some(cluster),
                (false, Some(first)) => {
                    self.push_run(&mut runs, first, cluster);
                    run_start = None;
                    if runs.len() >= MAX_FREE_RUNS {
                        // Too fragmented to list: call the rest free, so
                        // that carving looks at too much rather than too
                        // little.
                        run_start = Some(cluster);
                        break;
                    }
                }
                _ => {}
            }
        }
        if let Some(first) = run_start {
            self.push_run(&mut runs, first, end);
        }
        runs
    }

    /// Appends the clusters `first..end` to `runs` as one byte run.
    fn push_run(&self, runs: &mut Vec<Extent>, first: u32, end: u32) {
        let len = u64::from(end.saturating_sub(first)).checked_mul(self.geo.cluster_size);
        if let (Some(offset), Some(len)) = (self.cluster_offset(first), len) {
            runs.push(Extent::new(offset, len));
        }
    }
}

/// Where a directory's entries are.
#[derive(Debug, Clone, Copy)]
enum Place {
    /// The fixed root directory of FAT12 and FAT16.
    FixedRoot,
    /// A cluster chain that starts here.
    Chain(u32),
}

/// A directory waiting to be read.
#[derive(Debug)]
struct Dir {
    place: Place,
    /// The folder path of the entries inside; empty for the root.
    path: String,
    depth: u32,
    /// The directory itself, or one above it, is deleted.
    deleted: bool,
}

struct Scanner<'s, 'k> {
    fat: Fat<'s>,
    sink: &'k mut dyn FnMut(FoundItem),
    /// Clusters already read as directory data. Stops loops, and keeps two
    /// entries that point at the same directory from reporting it twice.
    visited: HashSet<u32>,
    /// Directories found but not read yet. Existing ones are all read
    /// before the first deleted one, so that a deleted directory whose
    /// cluster was reused by a new one is not read in its place.
    existing: Vec<Dir>,
    deleted: Vec<Dir>,
    entries_left: u64,
    label: Option<String>,
}

impl Scanner<'_, '_> {
    fn walk(&mut self) {
        let place = if self.fat.geo.kind == FsKind::Fat32 {
            Place::Chain(self.fat.geo.root_cluster)
        } else {
            Place::FixedRoot
        };
        self.existing.push(Dir {
            place,
            path: String::new(),
            depth: 0,
            deleted: false,
        });
        while let Some(dir) = self.existing.pop().or_else(|| self.deleted.pop()) {
            if self.entries_left == 0 {
                break;
            }
            self.read_dir(&dir);
        }
    }

    fn read_dir(&mut self, dir: &Dir) {
        let mut pending = Vec::new();
        let start = match dir.place {
            Place::Chain(start) => start,
            Place::FixedRoot => {
                let len = usize::try_from(self.fat.geo.root_len).unwrap_or(0);
                let mut buf = vec![0u8; len];
                let geo = &self.fat.geo;
                let parts = read_parts(self.fat.source, geo.root_offset, geo.sector_size, &mut buf);
                self.read_all_entries(&buf, &parts, dir, 0, &mut pending);
                return;
            }
        };

        let Ok(cluster_len) = usize::try_from(self.fat.geo.cluster_size) else {
            return;
        };
        let mut buf = vec![0u8; cluster_len];
        let mut cluster = start;
        let mut guessed = 0u32;
        // Set while looking through free space for the next cluster of a
        // deleted directory, whose chain is gone.
        let mut guessing = false;
        loop {
            let parts = self.load_dir_cluster(cluster, &mut buf);
            let usable = parts.as_ref().is_some_and(|parts| {
                if guessing {
                    // With a part missing it could be anything.
                    parts.first() == Some(&(0..cluster_len)) && continues_directory(&buf)
                } else {
                    // The first cluster of a deleted directory may hold
                    // another file's data by now. A directory starts with
                    // its own "." entry.
                    !dir.deleted || cluster != start || starts_with_dot_entry(&buf, cluster)
                }
            });
            if usable {
                self.visited.insert(cluster);
                let parts = parts.unwrap_or_default();
                if self.read_all_entries(&buf, &parts, dir, start, &mut pending) {
                    return;
                }
                guessing = false;
            } else if !guessing {
                return;
            }
            let next = match self.fat.link(cluster) {
                Link::Next(next) if !guessing => Some(next),
                Link::Free if dir.deleted && guessed < MAX_GUESSED_DIR_CLUSTERS => {
                    guessed = guessed.saturating_add(1);
                    guessing = true;
                    self.fat.next_free(cluster)
                }
                _ => None,
            };
            let Some(next) = next else {
                return;
            };
            cluster = next;
        }
    }

    /// Reads a cluster that was not read as directory data before and returns
    /// the parts of it that arrived. `None` when there is no such cluster:
    /// that ends the directory, not the scan.
    fn load_dir_cluster(&self, cluster: u32, buf: &mut [u8]) -> Option<Vec<Range<usize>>> {
        if self.visited.contains(&cluster) {
            return None;
        }
        let offset = self.fat.cluster_offset(cluster)?;
        Some(read_parts(
            self.fat.source,
            offset,
            self.fat.geo.sector_size,
            buf,
        ))
    }

    /// As [`Self::read_entries`], for the `parts` of `buf` that could be
    /// read. What is missing hides entries but does not end the directory.
    fn read_all_entries(
        &mut self,
        buf: &[u8],
        parts: &[Range<usize>],
        dir: &Dir,
        dir_cluster: u32,
        pending: &mut Vec<[u8; ENTRY_SIZE]>,
    ) -> bool {
        let mut at = 0;
        for part in parts {
            if part.start != at {
                // The rest of a long name is in the gap.
                pending.clear();
            }
            at = part.end;
            let bytes = buf.get(part.clone()).unwrap_or_default();
            if self.read_entries(bytes, dir, dir_cluster, pending) {
                return true;
            }
        }
        if at != buf.len() {
            pending.clear();
        }
        false
    }

    /// Reads the entries in `buf`. Returns `true` when the directory ends
    /// here. `pending` holds the long-name entries seen since the last
    /// short entry; a long name may continue from one cluster to the next.
    fn read_entries(
        &mut self,
        buf: &[u8],
        dir: &Dir,
        dir_cluster: u32,
        pending: &mut Vec<[u8; ENTRY_SIZE]>,
    ) -> bool {
        for entry in buf.chunks_exact(ENTRY_SIZE) {
            let Ok(entry) = <&[u8; ENTRY_SIZE]>::try_from(entry) else {
                return true;
            };
            let Some(left) = self.entries_left.checked_sub(1) else {
                return true;
            };
            self.entries_left = left;
            // Zero marks the end: nothing after it was ever used.
            if entry[0] == 0 {
                return true;
            }
            let attributes = entry[11];
            if attributes & 0x3F == ATTR_LFN {
                // The entry that carries the end of a name comes first and
                // starts a new name.
                let starts_name = entry[0] != DELETED && entry[0] & 0x40 != 0;
                if starts_name || pending.len() >= MAX_LFN_ENTRIES {
                    pending.clear();
                }
                pending.push(*entry);
                continue;
            }
            let long_parts = std::mem::take(pending);
            if !plausible(entry) {
                continue;
            }
            let entry_deleted = entry[0] == DELETED;
            if attributes & ATTR_VOLUME != 0 {
                if !entry_deleted && dir.depth == 0 && self.label.is_none() {
                    self.label = Some(label_text(&entry[..11])).filter(|label| !label.is_empty());
                }
                continue;
            }
            // "." and "..": short names cannot start with a dot otherwise.
            if entry[0] == b'.' {
                continue;
            }
            let name = long_name(&long_parts, entry).unwrap_or_else(|| short_name(entry));
            let deleted = entry_deleted || dir.deleted;
            if attributes & ATTR_DIRECTORY != 0 {
                self.queue_dir(dir, &name, self.start_cluster(entry), deleted);
            } else {
                self.report_file(dir, dir_cluster, name, entry, deleted);
            }
        }
        false
    }

    /// The first cluster an entry names.
    fn start_cluster(&self, entry: &[u8; ENTRY_SIZE]) -> u32 {
        let low = u32::from(le16(entry, 26));
        if self.fat.geo.kind == FsKind::Fat32 {
            u32::from(le16(entry, 20)) << 16 | low
        } else {
            // On FAT12 and FAT16 the upper field holds other data.
            low
        }
    }

    fn queue_dir(&mut self, parent: &Dir, name: &str, cluster: u32, deleted: bool) {
        if parent.depth >= MAX_DEPTH || !self.fat.in_range(cluster) {
            return;
        }
        let dir = Dir {
            place: Place::Chain(cluster),
            path: join(&parent.path, name),
            depth: parent.depth.saturating_add(1),
            deleted,
        };
        if deleted {
            self.deleted.push(dir);
        } else {
            self.existing.push(dir);
        }
    }

    fn report_file(
        &mut self,
        dir: &Dir,
        dir_cluster: u32,
        name: String,
        entry: &[u8; ENTRY_SIZE],
        deleted: bool,
    ) {
        let size = u64::from(le32(entry, 28));
        let need = size.div_ceil(self.fat.geo.cluster_size.max(1));
        let mut start = self.start_cluster(entry);
        let extents = if need == 0 {
            Some(Vec::new())
        } else if deleted {
            // Some systems zero the upper half of the first cluster number
            // when they delete a file on FAT32. If what is left cannot be
            // right, try the upper half of the folder's own cluster: files
            // are usually allocated near their folder.
            if self.fat.geo.kind == FsKind::Fat32
                && start <= 0xFFFF
                && self.fat.link(start) != Link::Free
            {
                let nearby = dir_cluster & 0xFFFF_0000 | start;
                if self.fat.link(nearby) == Link::Free {
                    start = nearby;
                }
            }
            self.fat.guess(start, need)
        } else {
            self.fat.chain(start, need)
        };
        // Without all of its clusters the file cannot be read back; an
        // entry like that is not reported.
        let Some(extents) = extents else {
            return;
        };

        let state = if deleted {
            State::Deleted
        } else {
            State::Existing
        };
        let from = Provenance::Filesystem;
        let mut item = FoundItem::new(size, extents, Origin::Filesystem, state);
        // One cluster cannot be out of order; more are a guess once the
        // chain is gone.
        item.extents_certain = !deleted || need <= 1;
        item.kind = name
            .rsplit_once('.')
            .map_or(ajian_model::Kind::Other, |(_, ext)| kind_of_extension(ext));
        item.name = Some(Sourced::new(name, from));
        item.folder = Some(Sourced::new(dir.path.clone(), from));
        item.modified =
            unix_time(le16(entry, 24), le16(entry, 22), 0).map(|time| Sourced::new(time, from));
        item.created = unix_time(le16(entry, 16), le16(entry, 14), entry[13])
            .map(|time| Sourced::new(time, from));
        (self.sink)(item);
    }
}

fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_owned()
    } else {
        format!("{folder}/{name}")
    }
}

/// Whether `buf` starts with the "." entry of the directory at `cluster`.
fn starts_with_dot_entry(buf: &[u8], cluster: u32) -> bool {
    let Some(entry) = buf.first_chunk::<ENTRY_SIZE>() else {
        return false;
    };
    &entry[..11] == b".          "
        && entry[11] & ATTR_DIRECTORY != 0
        && u32::from(le16(entry, 26)) == cluster & 0xFFFF
}

/// Whether a free cluster looks like a later cluster of a directory: it
/// holds entries, does not start a directory of its own, and everything up
/// to the end mark is a sound entry.
fn continues_directory(buf: &[u8]) -> bool {
    let mut entries = buf
        .chunks_exact(ENTRY_SIZE)
        .filter_map(|entry| <&[u8; ENTRY_SIZE]>::try_from(entry).ok())
        .take_while(|entry| entry[0] != 0)
        .peekable();
    entries
        .peek()
        .is_some_and(|first| &first[..11] != b".          ")
        && entries.all(|entry| {
            if entry[11] & 0x3F == ATTR_LFN {
                // Long-name entries have no type and no first cluster.
                entry[11] == ATTR_LFN && entry[12] == 0 && le16(entry, 26) == 0
            } else {
                // Stricter than `plausible`: file data must not pass. Only
                // two bits of byte 12 are in use, and every system writes
                // the modification date.
                plausible(entry)
                    && entry[11] & ATTR_VOLUME == 0
                    && entry[12] & !0x18 == 0
                    && unix_time(le16(entry, 24), le16(entry, 22), 0).is_some()
            }
        })
}

/// Whether a byte can be part of a short name. Lenient on purpose: other
/// systems write characters the specification does not allow.
fn name_byte(byte: u8) -> bool {
    byte >= 0x20 && byte != 0x7F && !br#""*/:<>?\|"#.contains(&byte)
}

/// Whether an entry looks like a directory entry at all. Stale clusters and
/// damaged directories hold arbitrary bytes.
fn plausible(entry: &[u8; ENTRY_SIZE]) -> bool {
    let first_ok = match entry[0] {
        // 0x05 stands for a real first byte of 0xE5.
        DELETED | 0x05 => true,
        b' ' => false,
        other => name_byte(other),
    };
    first_ok && entry[11] & 0xC0 == 0 && entry[1..11].iter().all(|byte| name_byte(*byte))
}

/// Text from the single-byte fields of an entry. The code page is not
/// known; bytes above ASCII are read as Latin-1.
fn text(bytes: &[u8], lower: bool) -> String {
    let text: String = bytes.iter().map(|byte| char::from(*byte)).collect();
    let text = text.trim_end_matches(' ');
    if lower {
        text.to_ascii_lowercase()
    } else {
        text.to_owned()
    }
}

fn label_text(bytes: &[u8]) -> String {
    text(bytes, false).trim().to_owned()
}

/// The 8.3 name of an entry. The first character of a deleted entry is
/// lost and shown as `_`.
fn short_name(entry: &[u8; ENTRY_SIZE]) -> String {
    let mut base = [0u8; 8];
    base.copy_from_slice(&entry[..8]);
    base[0] = match base[0] {
        DELETED => b'_',
        0x05 => 0xE5,
        other => other,
    };
    // Windows stores an all-lower-case name or extension as a flag
    // instead of a long name.
    let flags = entry[12];
    let mut name = text(&base, flags & 0x08 != 0);
    let extension = text(&entry[8..11], flags & 0x10 != 0);
    if !extension.is_empty() {
        name.push('.');
        name.push_str(&extension);
    }
    name
}

/// The checksum that ties long-name entries to their short entry.
fn checksum(short: &[u8]) -> u8 {
    short
        .iter()
        .fold(0u8, |sum, byte| sum.rotate_right(1).wrapping_add(*byte))
}

/// The first byte a short name must have had for its checksum to be `sum`,
/// given the ten bytes after it: the checksum run backwards.
fn first_byte_for(sum: u8, rest: &[u8]) -> u8 {
    rest.iter()
        .rev()
        .fold(sum, |sum, byte| sum.wrapping_sub(*byte).rotate_left(1))
}

/// The long name that `parts` (in the order they are on disk) give to the
/// short entry `short`, when they belong to it.
fn long_name(parts: &[[u8; ENTRY_SIZE]], short: &[u8; ENTRY_SIZE]) -> Option<String> {
    let sum = parts.last()?[13];
    let parts = if short[0] == DELETED {
        // The sequence numbers are overwritten and the short name has lost
        // its first byte. Take the entries right before the short one that
        // share a checksum, and accept them when some sensible first byte
        // gives the short name that checksum.
        let stale = parts
            .iter()
            .rposition(|part| part[0] != DELETED || part[13] != sum)
            .map_or(0, |at| at.saturating_add(1));
        let parts = parts.get(stale..)?;
        let first = first_byte_for(sum, &short[1..11]);
        if !name_byte(first) || first == b' ' {
            return None;
        }
        parts
    } else {
        // Numbered from the count down to one, the first flagged as last.
        let count = u8::try_from(parts.len()).ok()?;
        let numbered = parts.iter().zip((1..=count).rev()).all(|(part, number)| {
            let flag = if number == count { 0x40 } else { 0 };
            part[0] == number | flag && part[13] == sum
        });
        if !numbered || sum != checksum(&short[..11]) {
            return None;
        }
        parts
    };

    let mut units = Vec::new();
    for part in parts.iter().rev() {
        for pair in part[1..11]
            .chunks_exact(2)
            .chain(part[14..26].chunks_exact(2))
            .chain(part[28..32].chunks_exact(2))
        {
            units.push(le16(pair, 0));
        }
    }
    // The name ends at a zero; the rest of the last entry is padding.
    let len = units
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(units.len());
    let name: String = char::decode_utf16(units.into_iter().take(len))
        .map(|unit| match unit {
            // A name must stay one path component.
            Ok(c) if c.is_control() || c == '/' || c == '\\' => '_',
            Ok(c) => c,
            Err(_) => char::REPLACEMENT_CHARACTER,
        })
        .collect();
    (!name.is_empty() && name != "." && name != "..").then_some(name)
}

/// A FAT date and time as seconds since 1970, read as if it were UTC.
/// `centiseconds` is the creation time's extra field, 0 to 199. `None` for
/// an empty or impossible date.
fn unix_time(date: u16, time: u16, centiseconds: u8) -> Option<i64> {
    const DAYS_BEFORE_MONTH: [i64; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    const DAYS_IN_MONTH: [i64; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

    let day = i64::from(date & 0x1F);
    let month = usize::from((date >> 5) & 0x0F);
    let year = i64::from(date >> 9).checked_add(1980)?;
    let second = i64::from(time & 0x1F).checked_mul(2)?;
    let minute = i64::from((time >> 5) & 0x3F);
    let hour = i64::from(time >> 11);

    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let month_index = month.checked_sub(1)?;
    let leap_day = i64::from(leap && month == 2);
    let month_len = DAYS_IN_MONTH.get(month_index)?.checked_add(leap_day)?;
    if day < 1 || day > month_len || hour > 23 || minute > 59 || second > 59 {
        return None;
    }

    // Leap years before `year`, counted from 1970.
    let before = year.checked_sub(1)?;
    let leaps = (before / 4)
        .checked_sub(before / 100)?
        .checked_add(before / 400)?
        .checked_sub(477)?;
    let days = year
        .checked_sub(1970)?
        .checked_mul(365)?
        .checked_add(leaps)?
        .checked_add(*DAYS_BEFORE_MONTH.get(month_index)?)?
        .checked_add(i64::from(leap && month > 2))?
        .checked_add(day)?
        .checked_sub(1)?;
    days.checked_mul(86_400)?
        .checked_add(hour.checked_mul(3600)?)?
        .checked_add(minute.checked_mul(60)?)?
        .checked_add(second)?
        .checked_add(i64::from(centiseconds / 100))
}

#[cfg(test)]
#[allow(clippy::arithmetic_side_effects)]
mod tests {
    use super::*;

    fn date(year: u16, month: u16, day: u16) -> u16 {
        (year - 1980) << 9 | month << 5 | day
    }

    fn time(hour: u16, minute: u16, second: u16) -> u16 {
        hour << 11 | minute << 5 | (second / 2)
    }

    #[test]
    fn dates_convert_to_unix_seconds() {
        assert_eq!(unix_time(date(1980, 1, 1), 0, 0), Some(315_532_800));
        assert_eq!(unix_time(date(2000, 3, 1), 0, 0), Some(951_868_800));
        assert_eq!(
            unix_time(date(2024, 2, 29), time(12, 34, 56), 0),
            Some(1_709_210_096)
        );
        assert_eq!(
            unix_time(date(2023, 12, 31), time(23, 59, 58), 150),
            Some(1_704_067_199)
        );
        // 2100 is not a leap year.
        assert_eq!(unix_time(date(2100, 3, 1), 0, 0), Some(4_107_542_400));
        assert_eq!(
            unix_time(date(2107, 12, 31), time(23, 59, 58), 0),
            Some(4_354_819_198)
        );
    }

    #[test]
    fn impossible_dates_are_none() {
        assert_eq!(unix_time(0, 0, 0), None);
        assert_eq!(unix_time(date(2023, 2, 29), 0, 0), None);
        assert_eq!(unix_time(date(2100, 2, 29), 0, 0), None);
        assert_eq!(unix_time(date(2024, 13, 1), 0, 0), None);
        assert_eq!(unix_time(date(2024, 4, 31), 0, 0), None);
        assert_eq!(unix_time(date(2024, 1, 1), time(24, 0, 0), 0), None);
        assert_eq!(unix_time(date(2024, 1, 1), time(0, 60, 0), 0), None);
        assert_eq!(unix_time(date(2024, 1, 1), 30, 0), None);
    }

    #[test]
    fn the_checksum_runs_backwards_to_the_first_byte() {
        let short = *b"REPORT~1TXT";
        let sum = checksum(&short);
        assert_eq!(first_byte_for(sum, &short[1..]), b'R');
        for first in 0..=255u8 {
            let mut name = short;
            name[0] = first;
            assert_eq!(first_byte_for(checksum(&name), &name[1..]), first);
        }
    }

    #[test]
    fn short_names_honour_the_case_flags() {
        let mut entry = [b' '; ENTRY_SIZE];
        entry[..11].copy_from_slice(b"README  TXT");
        entry[12] = 0;
        assert_eq!(short_name(&entry), "README.TXT");
        entry[12] = 0x18;
        assert_eq!(short_name(&entry), "readme.txt");
        entry[12] = 0x10;
        assert_eq!(short_name(&entry), "README.txt");
        entry[0] = DELETED;
        assert_eq!(short_name(&entry), "_EADME.txt");
        entry[8..11].copy_from_slice(b"   ");
        assert_eq!(short_name(&entry), "_EADME");
    }
}
