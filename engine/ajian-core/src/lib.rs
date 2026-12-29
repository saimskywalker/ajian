//! The engine's pipeline: scan a source, restore what was found.
//!
//! [`scan`] runs every stage that can find files on a source and reports
//! them as they turn up: first what the filesystem still describes, then
//! what the deep scan finds in free space. [`restore`] copies a found file to another disk and
//! reads it back to prove the copy is what the source holds.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

use ajian_carve::{Carver, ExtentReader};
pub use ajian_carve::{Flow, Progress, Stats as DeepStats};
use ajian_formats::{Format, Measure};
use ajian_io::{ReadAt, Window};
use ajian_model::{Extent, FoundItem, Kind, Provenance, Sourced, State};

mod names;
pub mod restore;
mod volumes;

pub use names::Namer;
pub use volumes::Volume;
use volumes::{Search, Table};

/// The result type of this crate.
pub type Result<T> = std::result::Result<T, Error>;

/// What can go wrong in a scan or a restore.
#[derive(Debug)]
pub enum Error {
    /// The source could not be read.
    Io(ajian_io::Error),
    /// A filesystem on the source could not be read.
    Fs(ajian_fs::Error),
    /// The destination could not be written.
    Write {
        /// The file or folder that failed.
        path: PathBuf,
        /// What the system said.
        error: std::io::Error,
    },
    /// The deep scan could not start.
    Carve(ajian_carve::Error),
    /// The item points outside the source or covers fewer bytes than its
    /// size.
    BadExtents,
    /// The file would be on another volume than the one that was checked:
    /// the destination was replaced meanwhile.
    OtherVolume {
        /// The file that was not written.
        path: PathBuf,
    },
    /// The copy on the destination differs from the source.
    VerifyFailed {
        /// The file that differs.
        path: PathBuf,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "{error}"),
            Self::Fs(error) => write!(f, "{error}"),
            Self::Carve(error) => write!(f, "{error}"),
            Self::Write { path, error } => write!(f, "cannot write {}: {error}", path.display()),
            Self::BadExtents => write!(f, "the file's location on the source is not valid"),
            Self::OtherVolume { path } => {
                write!(f, "{} is on another volume than before", path.display())
            }
            Self::VerifyFailed { path } => {
                write!(
                    f,
                    "{} differs from the source after writing",
                    path.display()
                )
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Fs(error) => Some(error),
            Self::Carve(error) => Some(error),
            Self::Write { error, .. } => Some(error),
            Self::BadExtents | Self::OtherVolume { .. } | Self::VerifyFailed { .. } => None,
        }
    }
}

impl From<ajian_io::Error> for Error {
    fn from(error: ajian_io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<ajian_fs::Error> for Error {
    fn from(error: ajian_fs::Error) -> Self {
        Self::Fs(error)
    }
}

/// What a scan should do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanOptions {
    /// Whether to search free space for files the filesystem has forgotten.
    pub deep: bool,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self { deep: true }
    }
}

/// What a scan learned about the source as a whole.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanSummary {
    /// The filesystems found on the source, one per partition.
    pub volumes: Vec<Volume>,
    /// How many items were reported.
    pub items: u64,
    /// What the deep scan did, when it ran.
    pub deep: Option<DeepStats>,
    /// Bytes nobody looked at, because no known filesystem describes them
    /// and there was no deep scan. Then files may be there that the result
    /// says nothing about.
    pub unsearched: u64,
}

/// Scans `source` and reports every file found to `sink`.
///
/// The filesystems' files come first: those of every partition when the
/// source has a partition table, or of the source as one volume. A deleted
/// file whose location the filesystem can only guess is checked against its
/// own structure; when the guess does not hold, the deep scan gets the
/// chance to find the file properly, and the name, folder and dates the
/// filesystem knew are then given to what the deep scan found at the same
/// place.
///
/// Extents always count from the start of `source`. On a source with more
/// than one volume, folders start with the volume's name.
///
/// A table or a filesystem that cannot be read is not an error for the
/// scan: that part of the source is then searched as raw data. `progress`
/// reports the deep scan and can stop it.
pub fn scan(
    source: &dyn ReadAt,
    options: ScanOptions,
    progress: &mut dyn FnMut(Progress) -> Flow,
    sink: &mut dyn FnMut(FoundItem),
) -> Result<ScanSummary> {
    let mut scan = Scan {
        source,
        deep: options.deep,
        sink,
        items: 0,
        doubtful: BTreeMap::new(),
        known_starts: Vec::new(),
        claimed: Vec::new(),
    };
    let mut table = Table::read(source);
    let mut found = scan.describe_all(&table);
    if found.is_empty() {
        let large = Table::read_large_sectors(source);
        found = scan.describe_all(&large);
        if !found.is_empty() {
            table = large;
        }
    }
    if found.is_empty() {
        match scan.describe(Extent::new(0, source.size()), None) {
            Ok(volume) => found.extend(volume),
            // A failing drive may have lost just the sectors that describe
            // the filesystem; the deep scan can still search the rest.
            Err(Error::Io(error)) if !options.deep => return Err(Error::Io(error)),
            Err(_) => {}
        }
    }

    let (mut deep, mut unsearched) = (None, 0);
    if options.deep {
        let total = source.size();
        let go_on = &mut || {
            progress(Progress {
                scanned: 0,
                total,
                unreadable: 0,
            }) == Flow::Continue
        };
        deep = Some(match volumes::searches(total, &found, go_on) {
            Some(searches) => scan.search_all(&searches, progress)?,
            None => DeepStats {
                stopped: true,
                ..DeepStats::default()
            },
        });
    } else {
        unsearched = volumes::unsearched(source.size(), &table, &found);
    }
    // What the deep scan could not improve on is still worth showing.
    for item in std::mem::take(&mut scan.doubtful).into_values() {
        scan.report(item);
    }
    Ok(ScanSummary {
        volumes: found,
        items: scan.items,
        deep,
        unsearched,
    })
}

/// A scan under way. Every offset counts from the start of the source.
struct Scan<'a> {
    source: &'a dyn ReadAt,
    deep: bool,
    sink: &'a mut dyn FnMut(FoundItem),
    items: u64,
    /// Deleted files whose guessed location failed the structure check, by
    /// the offset they start at.
    doubtful: BTreeMap<u64, FoundItem>,
    known_starts: Vec<u64>,
    /// Space that deleted files known for sure take.
    claimed: Vec<Extent>,
}

impl Scan<'_> {
    fn report(&mut self, item: FoundItem) {
        self.items = self.items.saturating_add(1);
        (self.sink)(item);
    }

    /// Reads every partition of `table`. One bad partition does not keep the
    /// others from being read.
    fn describe_all(&mut self, table: &Table) -> Vec<Volume> {
        let candidates = table.candidates.iter();
        candidates
            .filter_map(|c| self.describe(c.range, c.folder.as_deref()).ok().flatten())
            .collect()
    }

    /// Reads what the filesystem in `range` still describes. `None` when
    /// none is recognised there.
    fn describe(&mut self, range: Extent, folder: Option<&str>) -> Result<Option<Volume>> {
        let window = Window::new(self.source, range.offset, range.len)?;
        let info = ajian_fs::scan(&window, &mut |mut item| {
            volumes::place(&mut item, range, folder);
            self.keep_described(item);
        });
        match info {
            Ok(info) => Ok(info.map(|info| Volume { range, info })),
            Err(ajian_fs::Error::Io(error)) => Err(Error::Io(error)),
            Err(ajian_fs::Error::Corrupt(_)) => Ok(None),
        }
    }

    fn keep_described(&mut self, mut item: FoundItem) {
        if is_apple_double(&item) {
            item.kind = Kind::Other;
        }
        let start = item.extents.first().map(|extent| extent.offset);
        if let Some(start) = start
            && self.deep
            && item.state == State::Deleted
            && !item.extents_certain
            && !self.doubtful.contains_key(&start)
            && !structure_holds(self.source, &item)
            // Not when the source gives nothing at all any more, as when
            // the scan is stopped.
            && self.source.read_at(start, &mut [0u8; 1]).is_ok()
        {
            self.doubtful.insert(start, item);
            return;
        }
        if let Some(start) = start
            && item.size > 0
        {
            self.known_starts.push(start);
        }
        if item.state == State::Deleted && item.extents_certain {
            self.claimed.extend(item.extents.iter().copied());
        }
        self.report(item);
    }

    /// Runs the deep scan over every part, as one piece of work with one
    /// progress.
    fn search_all(
        &mut self,
        searches: &[Search],
        progress: &mut dyn FnMut(Progress) -> Flow,
    ) -> Result<DeepStats> {
        let mut stats = DeepStats::default();
        let mut left = searches
            .iter()
            .fold(0u64, |sum, search| sum.saturating_add(search.len()));
        for search in searches {
            left = left.saturating_sub(search.len());
            let (before, lost) = (stats.bytes_scanned, stats.bytes_unreadable);
            let part = self.search(search, &mut |part| {
                progress(Progress {
                    scanned: before.saturating_add(part.scanned),
                    total: before.saturating_add(part.total).saturating_add(left),
                    unreadable: lost.saturating_add(part.unreadable),
                })
            })?;
            stats = add(stats, part);
            if stats.stopped {
                break;
            }
        }
        Ok(stats)
    }

    /// Searches one part for files the filesystem has forgotten.
    fn search(
        &mut self,
        search: &Search,
        progress: &mut dyn FnMut(Progress) -> Flow,
    ) -> Result<DeepStats> {
        let formats = ajian_formats::all();
        let base = search.range.offset;
        let end = search.range.end().unwrap_or(u64::MAX);
        // Through a window, so that no file goes on in another partition.
        let window = Window::new(self.source, base, search.range.len)?;
        let regions: Vec<Extent> = search
            .regions
            .iter()
            .map(|r| Extent::new(r.offset.saturating_sub(base), r.len))
            .collect();
        let carver = Carver::new(
            formats,
            ajian_carve::Options {
                block_size: search.block_size,
                data_offset: search.data_offset.saturating_sub(base),
                known_starts: self
                    .known_starts
                    .iter()
                    .filter(|start| (base..end).contains(start))
                    .map(|start| start.saturating_sub(base))
                    .collect(),
                ..ajian_carve::Options::default()
            },
        );
        // Videos in pieces that wait for the rebuild, with the size the
        // filesystem gave them.
        let mut videos: Vec<(FoundItem, Option<u64>)> = Vec::new();
        let mut from_raw_data = |mut item: FoundItem| {
            volumes::place(&mut item, search.range, None);
            let start = item.extents.first().map(|extent| extent.offset);
            let mut size_known = None;
            match start.and_then(|start| self.doubtful.remove(&start)) {
                Some(described) => {
                    size_known = Some(described.size);
                    item.name = described.name;
                    item.folder = described.folder;
                    item.modified = described.modified;
                    item.created = described.created;
                    item.deleted_at = described.deleted_at;
                }
                None => date_from_content(self.source, formats, &mut item),
            }
            if !item.extents_certain && is_video_container(&item) {
                videos.push((item, size_known));
                return;
            }
            if item.extents_certain {
                self.claimed.extend(item.extents.iter().copied());
            }
            self.report(item);
        };
        let stats = carver
            .scan(&window, &regions, progress, &mut from_raw_data)
            .map_err(Error::Carve)?;

        // Videos the filesystem and the deep scan could only find cut off
        // may lie in many pieces; their own index can put them back.
        let leftovers: Vec<u64> = self
            .doubtful
            .range(base..end)
            .filter(|(_, item)| is_video_container(item))
            .map(|(start, _)| *start)
            .collect();
        for start in leftovers {
            if let Some(item) = self.doubtful.remove(&start) {
                let size = item.size;
                videos.push((item, Some(size)));
            }
        }
        if !videos.is_empty() && !stats.stopped {
            let free = without(&search.regions, self.claimed.clone());
            rebuild_videos(
                self.source,
                &mut videos,
                &free,
                search.block_size,
                search.data_offset,
            );
        }
        for (item, _) in videos {
            self.report(item);
        }
        Ok(stats)
    }
}

/// What two parts of a deep scan did together.
fn add(a: DeepStats, b: DeepStats) -> DeepStats {
    DeepStats {
        bytes_scanned: a.bytes_scanned.saturating_add(b.bytes_scanned),
        bytes_unreadable: a.bytes_unreadable.saturating_add(b.bytes_unreadable),
        read_errors: a.read_errors.saturating_add(b.read_errors),
        files_whole: a.files_whole.saturating_add(b.files_whole),
        files_truncated: a.files_truncated.saturating_add(b.files_truncated),
        files_reassembled: a.files_reassembled.saturating_add(b.files_reassembled),
        stopped: a.stopped || b.stopped,
    }
}

/// Whether the item is a `._name` file that macOS writes next to every file
/// on a FAT or exFAT volume to keep its extended attributes. It carries the
/// extension of the real file but holds no picture or video.
fn is_apple_double(item: &FoundItem) -> bool {
    item.name
        .as_ref()
        .is_some_and(|name| name.value.starts_with("._"))
}

/// Whether `item` is an MP4 or QuickTime video, by its format or, for a
/// filesystem entry, by its name.
fn is_video_container(item: &FoundItem) -> bool {
    if is_apple_double(item) {
        return false;
    }
    let extension = match &item.format {
        Some(format) => format.as_str(),
        None => item
            .name
            .as_ref()
            .and_then(|name| name.value.rsplit_once('.'))
            .map_or("", |(_, extension)| extension),
    };
    ["mp4", "mov", "m4v"]
        .iter()
        .any(|known| extension.eq_ignore_ascii_case(known))
}

/// Tries to put the videos back from the pieces they lie in, all together
/// because recordings written at the same time share their clusters. A
/// video takes the result only when its structure is whole and has the
/// length its boxes give, which is also the size the filesystem knew.
fn rebuild_videos(
    source: &dyn ReadAt,
    videos: &mut [(FoundItem, Option<u64>)],
    free: &[Extent],
    cluster_size: u64,
    data_offset: u64,
) {
    let Some(mp4) = ajian_formats::all()
        .iter()
        .find(|format| format.extension() == "mp4")
    else {
        return;
    };
    let starts: Vec<u64> = videos
        .iter()
        .map(|(item, _)| {
            item.extents
                .first()
                .map_or(u64::MAX, |extent| extent.offset)
        })
        .collect();
    let limits = ajian_rebuild::Limits::default();
    let rebuilt =
        ajian_rebuild::rebuild_mp4(source, &starts, cluster_size, data_offset, free, &limits);
    for ((item, size_known), rebuilt) in videos.iter_mut().zip(rebuilt) {
        let Some(rebuilt) = rebuilt.filter(|r| size_known.is_none_or(|size| size == r.len)) else {
            continue;
        };
        let reader = ExtentReader::new(source, &rebuilt.extents, rebuilt.len);
        if mp4.measure(&reader, 0, rebuilt.len) == (Measure::Complete { len: rebuilt.len }) {
            item.size = rebuilt.len;
            item.extents = rebuilt.extents;
        }
    }
}

/// `regions` without the parts `taken` covers.
fn without(regions: &[Extent], taken: Vec<Extent>) -> Vec<Extent> {
    cut(regions, &merged(taken))
}

/// `extents` in order and without overlaps, so that the ends are in order as
/// well.
fn merged(mut extents: Vec<Extent>) -> Vec<Extent> {
    // Stable, because that is fast for lists that are in order already.
    extents.sort_by_key(|extent| extent.offset);
    let mut merged: Vec<Extent> = Vec::with_capacity(extents.len());
    for extent in extents {
        let end = extent.end().unwrap_or(u64::MAX);
        match merged.last_mut() {
            Some(last) if extent.offset <= last.end().unwrap_or(u64::MAX) => {
                last.len = last.len.max(end.saturating_sub(last.offset));
            }
            _ => merged.push(extent),
        }
    }
    merged
}

/// `regions` without the parts `taken` covers, which are [`merged`].
fn cut(regions: &[Extent], taken: &[Extent]) -> Vec<Extent> {
    let mut out = Vec::new();
    for region in regions {
        let mut from = region.offset;
        let end = region.end().unwrap_or(u64::MAX);
        let first = taken.partition_point(|t| t.end().is_some_and(|e| e <= from));
        for cut in taken.get(first..).unwrap_or_default() {
            if cut.offset >= end {
                break;
            }
            if cut.offset > from {
                out.push(Extent::new(from, cut.offset.saturating_sub(from)));
            }
            from = from.max(cut.end().unwrap_or(u64::MAX));
        }
        if from < end {
            out.push(Extent::new(from, end.saturating_sub(from)));
        }
    }
    out
}

/// What a file's own structure says about it. Nothing is decoded: a
/// picture whose structure is whole can still show wrong colours, which only
/// the full check can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Structure {
    /// The structure is whole from the first byte to the last.
    Whole,
    /// The file starts like a known format and then breaks off.
    Cut,
    /// No known format starts here, so there is nothing to check.
    Unknown,
}

/// Follows the structure of `item` at the place the scan found it.
#[must_use]
pub fn structure(source: &dyn ReadAt, item: &FoundItem) -> Structure {
    let reader = ExtentReader::new(source, &item.extents, item.size);
    let mut verdict = Structure::Unknown;
    for format in ajian_formats::all() {
        if !starts_like(&reader, *format) {
            continue;
        }
        if let Measure::Complete { len } = format.measure(&reader, 0, item.size)
            && len <= item.size
        {
            return Structure::Whole;
        }
        verdict = Structure::Cut;
    }
    verdict
}

/// Whether the bytes at the item's guessed location form a whole file.
///
/// True as well when no known format starts there: then there is nothing to
/// check the guess against, and the filesystem's word stands.
fn structure_holds(source: &dyn ReadAt, item: &FoundItem) -> bool {
    structure(source, item) != Structure::Cut
}

/// Whether one of the format's signatures is at the start of `reader`.
fn starts_like(reader: &dyn ReadAt, format: &dyn Format) -> bool {
    format.signatures().iter().any(|signature| {
        let mut found = vec![0u8; signature.bytes.len()];
        !signature.bytes.is_empty()
            && reader.read_exact_at(signature.offset, &mut found).is_ok()
            && found == signature.bytes
    })
}

/// Gives a carved file the date it records about itself, so that it sorts
/// and restores with the day the photo or video was taken.
fn date_from_content(source: &dyn ReadAt, formats: &[&dyn Format], item: &mut FoundItem) {
    let reader = ExtentReader::new(source, &item.extents, item.size);
    // The recorded extension may be a more specific one (`docx` from a ZIP
    // archive), so the format is found by how the file starts.
    let Some(format) = formats.iter().find(|format| starts_like(&reader, **format)) else {
        return;
    };
    if let Some(taken) = format.metadata(&reader, 0, item.size).taken {
        item.modified = Some(Sourced::new(taken, Provenance::Content));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(name: &str) -> FoundItem {
        let mut item = FoundItem::new(
            4096,
            vec![Extent::new(0, 4096)],
            ajian_model::Origin::Filesystem,
            State::Deleted,
        );
        item.name = Some(Sourced::new(name.to_owned(), Provenance::Filesystem));
        item
    }

    #[test]
    fn macos_metadata_files_are_recognised_by_name() {
        assert!(is_apple_double(&named("._foto1.jpg")));
        assert!(!is_apple_double(&named("foto1.jpg")));
        assert!(!is_apple_double(&named("_oto1.jpg")));
        assert!(!is_apple_double(&FoundItem::new(
            0,
            vec![],
            ajian_model::Origin::Carved,
            State::Deleted
        )));
    }
}
