//! NTFS: the files its master file table describes, deleted ones included.
//!
//! Every file and folder on NTFS is a record in the master file table (the
//! MFT). Deleting a file clears the in-use flag of its record and frees its
//! clusters in `$Bitmap`; the record keeps the name, the dates, the size and
//! the list of clusters until another file takes it. So the scan walks the
//! whole MFT once and reads a deleted record the same way as a live one.
//! What cannot be known from the record is whether the clusters still hold
//! the file: when `$Bitmap` says one of them is in use again, the item is
//! reported with `extents_certain` off.
//!
//! Folders are read on demand, when a file names one as its parent. A file
//! whose chain of parents does not reach the root (a parent's record was
//! taken by something else, is unreadable, or the chain loops) is reported
//! under [`ORPHANS`], followed by as much of the path as is still known. A
//! record that has lost its name altogether is reported without a name,
//! directly in that folder.
//!
//! Known gaps, all skipped rather than reported with wrong bytes: files with
//! compressed or sparse parts inside their size, encrypted files, files
//! whose valid data is shorter than their size, and named streams.
//!
//! Every number here comes from the disk and may be wrong or crafted. Record
//! and attribute lengths are checked against the record, cluster runs
//! against the volume, parent chains against a depth and a list of the
//! records already seen, and reads outside the main walk against a budget.

use std::collections::HashMap;
use std::rc::Rc;

use ajian_io::ReadAt;
use ajian_model::{Extent, FoundItem, Kind, Origin, Provenance, Sourced, State, kind_of_extension};

use crate::{FsKind, Result, VolumeInfo};

/// The first path component of files whose folder can no longer be followed
/// up to the root.
const ORPHANS: &str = "$OrphanFiles";

/// How many MFT records one scan walks.
const MAX_RECORDS: u64 = 1 << 28;
/// How many separate runs of clusters one file may have.
const MAX_RUNS: usize = 1 << 20;
/// How many separate runs of free clusters are kept. Past this the rest of
/// the volume counts as free, which costs carving time but loses nothing.
const MAX_FREE_RUNS: usize = 1 << 22;
/// How many folders deep a path is followed.
const MAX_DEPTH: usize = 256;
/// How many folders are remembered.
const MAX_DIRS: usize = 1 << 20;
/// The largest attribute list that is read.
const MAX_LIST_BYTES: u64 = 1 << 20;
/// The largest cluster NTFS uses.
const MAX_CLUSTER_SIZE: u64 = 2 << 20;
/// How much of the MFT is read at a time during the walk.
const CHUNK: usize = 1 << 18;
/// [`CHUNK`] as an offset.
const CHUNK_BYTES: u64 = 1 << 18;
/// The update sequence array protects the last two bytes of every 512
/// bytes of a record, whatever the sector size of the disk is.
const STRIDE: usize = 512;

/// The record of the `$Volume` file, which holds the label.
const RECORD_VOLUME: u64 = 3;
/// The record of the root folder.
const RECORD_ROOT: u64 = 5;
/// The record of `$Bitmap`, one bit per cluster.
const RECORD_BITMAP: u64 = 6;
/// The record of the `$Extend` folder, which holds more metadata files.
const RECORD_EXTEND: u64 = 11;
/// The first record that is not reserved for the filesystem itself.
const FIRST_USER_RECORD: u64 = 24;
/// How many records `$MFTMirr` repeats.
const MIRRORED_RECORDS: u64 = 4;

/// The record number in a file reference; the top 16 bits are the sequence
/// number.
const REFERENCE_MASK: u64 = 0xFFFF_FFFF_FFFF;
/// Record flag: the record describes a file or folder that exists.
const FLAG_IN_USE: u16 = 0x0001;
/// Record flag: the record describes a folder.
const FLAG_DIRECTORY: u16 = 0x0002;
/// Attribute flag: the data is encrypted.
const ATTR_ENCRYPTED: u16 = 0x4000;

const TYPE_STANDARD_INFORMATION: u32 = 0x10;
const TYPE_ATTRIBUTE_LIST: u32 = 0x20;
const TYPE_FILE_NAME: u32 = 0x30;
const TYPE_VOLUME_NAME: u32 = 0x60;
const TYPE_DATA: u32 = 0x80;
const TYPE_END: u32 = 0xFFFF_FFFF;

/// Seconds from 1601-01-01, where NTFS times start, to 1970-01-01.
const EPOCH_1601: i64 = 11_644_473_600;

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
        source,
        geometry,
        mft: Map::default(),
        records: 0,
        chunk: Vec::new(),
        chunk_at: None,
        chunk_len: 0,
        free: Vec::new(),
        known: 0,
        dirs: HashMap::new(),
        budget: 0,
        sink,
    };
    // Without the MFT there is nothing this filesystem can describe: the
    // volume is then searched as raw data, like one with no filesystem.
    if !scanner.find_mft() {
        return Ok(None);
    }
    scanner.load_free();
    let label = scanner
        .read_record(RECORD_VOLUME)
        .and_then(|record| scanner.load(RECORD_VOLUME, &record))
        .and_then(|parsed| parsed.label);

    // The records before this one are the filesystem's own files.
    let mut record = vec![0u8; geometry.record_size];
    for number in FIRST_USER_RECORD..scanner.records {
        if scanner.walk_record(number, &mut record) && fixup(&mut record) {
            scanner.visit(number, &record);
        }
    }

    let unallocated = scanner
        .free
        .iter()
        .filter_map(|run| geometry.extent(run.start, run.len))
        .collect();
    Ok(Some(VolumeInfo {
        kind: FsKind::Ntfs,
        label,
        cluster_size: geometry.cluster_size,
        data_offset: 0,
        clusters: Extent::new(0, geometry.clusters.saturating_mul(geometry.cluster_size)),
        unallocated,
    }))
}

/// Where things are on the volume, from the boot sector.
#[derive(Debug, Clone, Copy)]
struct Geometry {
    /// Bytes per cluster.
    cluster_size: u64,
    /// How many clusters exist and lie inside the source.
    clusters: u64,
    /// Bytes per MFT record.
    record_size: usize,
    /// [`Geometry::record_size`] as an offset.
    record_bytes: u64,
    /// Byte offset of record 0 of the MFT.
    mft_offset: u64,
    /// Byte offset of the copy of the first records, when it is inside the
    /// volume.
    mirror_offset: Option<u64>,
}

impl Geometry {
    /// Reads the boot sector of a source of `size` bytes, or `None` when it
    /// is not a usable NTFS boot sector.
    fn parse(boot: &[u8; 512], size: u64) -> Option<Self> {
        if boot.get(3..11)? != b"NTFS    " || boot.get(510..)? != [0x55, 0xAA] {
            return None;
        }
        let sector = u64::from(u16_at(boot, 11));
        if !sector.is_power_of_two() || !(512..=4096).contains(&sector) {
            return None;
        }
        // Up to 128 sectors the count is stored as it is; larger clusters
        // are stored as the negative of their power of two.
        let cluster_size = match *boot.get(13)? {
            count @ 1..=128 if count.is_power_of_two() => sector.checked_mul(u64::from(count))?,
            code @ 244..=255 => sector.checked_shl(u32::from(code.wrapping_neg()))?,
            _ => return None,
        };
        if cluster_size > MAX_CLUSTER_SIZE {
            return None;
        }
        let record_bytes = unit_size(*boot.get(64)?, cluster_size)?;
        // The index record size is not used here, but a boot sector that
        // gets it wrong is not one to trust.
        unit_size(*boot.get(68)?, cluster_size)?;
        let volume = u64_at(boot, 40).checked_mul(sector)?;
        let declared = volume.checked_div(cluster_size)?;
        let mft = u64_at(boot, 48);
        if mft == 0 || mft >= declared {
            return None;
        }
        let mirror = u64_at(boot, 56);
        // Clusters past the end of the source cannot be read, so they do not
        // exist as far as the scan is concerned. This is what makes a
        // truncated image safe to walk.
        let clusters = volume.min(size).checked_div(cluster_size)?;
        if clusters == 0 {
            return None;
        }
        Some(Self {
            cluster_size,
            clusters,
            record_size: usize::try_from(record_bytes).ok()?,
            record_bytes,
            mft_offset: mft.checked_mul(cluster_size)?,
            mirror_offset: (mirror != 0 && mirror < declared)
                .then(|| mirror.checked_mul(cluster_size))
                .flatten(),
        })
    }

    /// The bytes of `len` clusters from cluster `start`.
    fn extent(&self, start: u64, len: u64) -> Option<Extent> {
        Some(Extent::new(
            start.checked_mul(self.cluster_size)?,
            len.checked_mul(self.cluster_size)?,
        ))
    }
}

/// The size of an MFT record or an index record from its boot sector byte:
/// a positive number counts clusters, a negative one is the power of two of
/// the size in bytes.
fn unit_size(code: u8, cluster_size: u64) -> Option<u64> {
    let size = match i8::from_le_bytes([code]) {
        clusters @ 1.. => cluster_size.checked_mul(u64::try_from(clusters).ok()?)?,
        power @ -16..=-9 => 1u64.checked_shl(u32::from(power.unsigned_abs()))?,
        _ => return None,
    };
    (size.is_power_of_two() && (512..=65_536).contains(&size)).then_some(size)
}

/// Clusters in a row that are free.
#[derive(Debug, Clone, Copy)]
struct Run {
    /// The first cluster.
    start: u64,
    /// How many clusters.
    len: u64,
}

/// One entry of a cluster run list.
#[derive(Debug, Clone, Copy)]
struct Span {
    /// The first cluster on the volume; `None` for a hole that takes no
    /// space on disk.
    lcn: Option<u64>,
    /// How many clusters.
    len: u64,
}

/// Decodes a run list into `out`. Each entry is a header byte with the
/// widths of the two numbers that follow: how many clusters, and how far the
/// run starts from the start of the run before, which may be negative. No
/// start means a hole. `None` when the list is malformed or leaves the
/// `clusters` of the volume.
fn decode_runs(mut bytes: &[u8], clusters: u64, out: &mut Vec<Span>) -> Option<()> {
    let mut position = 0i64;
    while let Some((&head, rest)) = bytes.split_first()
        && head != 0
    {
        let len_width = usize::from(head & 0x0F);
        let start_width = usize::from(head >> 4);
        if len_width == 0 || len_width > 8 || start_width > 8 {
            return None;
        }
        let len = u64::from_le_bytes(widened(rest.get(..len_width)?, 0));
        let rest = rest.get(len_width..)?;
        let delta = rest.get(..start_width)?;
        bytes = rest.get(start_width..)?;
        let lcn = match delta.last() {
            None => None,
            Some(&top) => {
                let fill = if top & 0x80 == 0 { 0 } else { 0xFF };
                position = position.checked_add(i64::from_le_bytes(widened(delta, fill)))?;
                let start = u64::try_from(position).ok()?;
                if start.checked_add(len)? > clusters {
                    return None;
                }
                Some(start)
            }
        };
        if len == 0 || out.len() >= MAX_RUNS {
            return None;
        }
        out.push(Span { lcn, len });
    }
    Some(())
}

/// Up to eight little-endian bytes widened to eight with `fill`.
fn widened(bytes: &[u8], fill: u8) -> [u8; 8] {
    let mut wide = [fill; 8];
    for (to, from) in wide.iter_mut().zip(bytes) {
        *to = *from;
    }
    wide
}

/// Adds `len` bytes at `offset` to `out`, joined to the last extent when
/// they follow it.
fn push_extent(out: &mut Vec<Extent>, offset: u64, len: u64) {
    if let Some(last) = out.last_mut()
        && last.end() == Some(offset)
        && let Some(joined) = last.len.checked_add(len)
    {
        last.len = joined;
    } else {
        out.push(Extent::new(offset, len));
    }
}

/// One piece of a [`Map`].
#[derive(Debug, Clone, Copy)]
struct Part {
    /// Where the piece starts in the stream.
    at: u64,
    /// Where it starts on the volume.
    disk: u64,
    /// How many bytes.
    len: u64,
}

/// Where the bytes of a stream that has no holes are on the volume. The MFT
/// itself is read through one, so that a fragmented MFT is followed.
#[derive(Debug, Default)]
struct Map {
    parts: Vec<Part>,
    /// The size of the stream: what the runs hold, or less.
    size: u64,
}

impl Map {
    /// The stream of `size` bytes stored in `spans`; `None` when it has a
    /// hole.
    fn new(spans: &[Span], cluster_size: u64, size: u64) -> Option<Self> {
        let mut parts = Vec::with_capacity(spans.len());
        let mut at = 0u64;
        for span in spans {
            let len = span.len.checked_mul(cluster_size)?;
            let disk = span.lcn?.checked_mul(cluster_size)?;
            parts.push(Part { at, disk, len });
            at = at.checked_add(len)?;
        }
        Some(Self {
            parts,
            size: size.min(at),
        })
    }

    /// Adds where `len` bytes at `offset` of the stream are to `out`.
    /// `false` when they are not all inside the stream.
    fn extents(&self, mut offset: u64, len: u64, out: &mut Vec<Extent>) -> bool {
        if offset.checked_add(len).is_none_or(|end| end > self.size) {
            return false;
        }
        let Some(mut index) = self
            .parts
            .partition_point(|part| part.at <= offset)
            .checked_sub(1)
        else {
            return len == 0;
        };
        let mut left = len;
        while left > 0 {
            let Some(part) = self.parts.get(index) else {
                return false;
            };
            let within = offset.saturating_sub(part.at);
            let take = part.len.saturating_sub(within).min(left);
            if take == 0 {
                return false;
            }
            push_extent(out, part.disk.saturating_add(within), take);
            offset = offset.saturating_add(take);
            left = left.saturating_sub(take);
            index = index.saturating_add(1);
        }
        true
    }
}

/// Fills `buf` from `extents`, one after the other. `false` when a read
/// fails or the extents hold fewer bytes than `buf`.
fn read_extents(source: &dyn ReadAt, extents: &[Extent], buf: &mut [u8]) -> bool {
    let mut done = 0usize;
    for extent in extents {
        let Some(part) = usize::try_from(extent.len)
            .ok()
            .and_then(|len| done.checked_add(len))
            .and_then(|end| buf.get_mut(done..end))
        else {
            return false;
        };
        if source.read_exact_at(extent.offset, part).is_err() {
            return false;
        }
        done = done.saturating_add(part.len());
    }
    done == buf.len()
}

/// Checks that `record` is a file record and puts back the bytes its update
/// sequence array protects. NTFS overwrites the last two bytes of every 512
/// with a number that changes on each write and keeps the real bytes in an
/// array in the header, so that a record written only in part shows.
/// `false` when the record is not a file record or one of the numbers does
/// not match.
fn fixup(record: &mut [u8]) -> bool {
    if record.get(..4) != Some(b"FILE") {
        return false;
    }
    let array = usize::from(u16_at(record, 4));
    let count = usize::from(u16_at(record, 6));
    let Some(sectors) = count.checked_sub(1) else {
        return false;
    };
    // The array must lie between the fixed header and the first place it
    // protects, and there must be one entry for every 512 bytes.
    if array < 40
        || sectors.saturating_mul(STRIDE) != record.len()
        || count.saturating_mul(2).saturating_add(array) > STRIDE.saturating_sub(2)
    {
        return false;
    }
    let number: [u8; 2] = bytes_at(record, array);
    let place = |sector: usize| {
        sector
            .saturating_add(1)
            .saturating_mul(STRIDE)
            .saturating_sub(2)
    };
    if (0..sectors).any(|sector| bytes_at::<2>(record, place(sector)) != number) {
        return false;
    }
    for sector in 0..sectors {
        let saved: [u8; 2] = bytes_at(
            record,
            sector
                .saturating_add(1)
                .saturating_mul(2)
                .saturating_add(array),
        );
        let at = place(sector);
        if let Some(end) = record.get_mut(at..at.saturating_add(2)) {
            end.copy_from_slice(&saved);
        }
    }
    true
}

/// The header of a file record.
#[derive(Debug, Clone, Copy)]
struct Header {
    /// How many times the record has been given to a new file.
    sequence: u16,
    flags: u16,
    /// The record this one continues; zero for a record of its own.
    base: u64,
}

impl Header {
    fn parse(record: &[u8]) -> Self {
        Self {
            sequence: u16_at(record, 0x10),
            flags: u16_at(record, 0x16),
            base: u64_at(record, 0x20) & REFERENCE_MASK,
        }
    }

    fn in_use(self) -> bool {
        self.flags & FLAG_IN_USE != 0
    }

    fn directory(self) -> bool {
        self.flags & FLAG_DIRECTORY != 0
    }
}

/// A name of a file, from one `$FILE_NAME` attribute.
#[derive(Debug)]
struct Name {
    /// The reference to the folder the name is in.
    parent: u64,
    text: String,
    /// How good the name is: a long name beats a POSIX name beats a DOS
    /// 8.3 name.
    rank: u8,
    created: u64,
    modified: u64,
}

/// A stream stored outside the record.
#[derive(Debug)]
struct Stored {
    /// The cluster this piece starts at, counted within the stream.
    first_vcn: u64,
    spans: Vec<Span>,
    flags: u16,
    /// The size of the stream in bytes.
    size: u64,
    /// How much of it has been written; the rest reads as zeros.
    valid: u64,
}

/// Bytes kept inside a record.
#[derive(Debug, Clone, Copy)]
struct Resident {
    /// The record the bytes are in.
    record: u64,
    /// Where that record keeps its update sequence array.
    array: usize,
    /// Where the bytes start in the record.
    offset: usize,
    len: usize,
}

/// One unnamed `$DATA` attribute. A file has one, or several when its run
/// list did not fit in one record.
#[derive(Debug)]
enum Piece {
    Resident(Resident),
    Stored(Stored),
}

/// An `$ATTRIBUTE_LIST`: which other records hold attributes of a file.
#[derive(Debug)]
enum List {
    Inline(Vec<u8>),
    Stored(Stored),
}

/// What the records of one file say about it.
#[derive(Debug, Default)]
struct Parsed {
    /// Creation and modification time from `$STANDARD_INFORMATION`.
    times: Option<(u64, u64)>,
    name: Option<Name>,
    list: Option<List>,
    data: Vec<Piece>,
    /// The text of a `$VOLUME_NAME` attribute.
    label: Option<String>,
    /// Set when part of the file's description could not be read, so that
    /// its data must not be trusted.
    broken: bool,
}

/// Puts the `$DATA` pieces of a file together. `None` when there are none
/// or they do not form one stream from its first cluster on.
fn assemble(mut pieces: Vec<Piece>) -> Option<Piece> {
    if pieces.len() == 1 {
        return pieces.pop();
    }
    pieces.sort_by_key(|piece| match piece {
        Piece::Resident(_) => 0,
        Piece::Stored(stored) => stored.first_vcn,
    });
    let mut whole: Option<Stored> = None;
    let mut next_vcn = 0u64;
    for piece in pieces {
        let Piece::Stored(stored) = piece else {
            return None;
        };
        if stored.first_vcn != next_vcn {
            return None;
        }
        for span in &stored.spans {
            next_vcn = next_vcn.checked_add(span.len)?;
        }
        match &mut whole {
            // The sizes and flags are those of the first piece.
            Some(whole) => {
                if whole.spans.len().saturating_add(stored.spans.len()) > MAX_RUNS {
                    return None;
                }
                whole.spans.extend(stored.spans);
            }
            None => whole = Some(stored),
        }
    }
    whole.map(Piece::Stored)
}

/// A folder, as far as paths need it.
#[derive(Debug)]
struct Dir {
    name: String,
    /// The reference to the folder it is in.
    parent: u64,
    sequence: u16,
    in_use: bool,
}

impl Dir {
    /// Whether a reference with `sequence` means this folder. Freeing a
    /// record adds one to its sequence number, so a deleted folder is one
    /// ahead of the references its files still carry.
    fn is_meant_by(&self, sequence: u16) -> bool {
        let freed = match sequence.wrapping_add(1) {
            0 => 1,
            next => next,
        };
        self.sequence == sequence || (!self.in_use && self.sequence == freed)
    }
}

struct Scanner<'a> {
    source: &'a dyn ReadAt,
    geometry: Geometry,
    /// Where the MFT is.
    mft: Map,
    /// How many records the MFT has.
    records: u64,
    /// The part of the MFT the walk holds in memory.
    chunk: Vec<u8>,
    /// Offset on the volume of the chunk held, if any.
    chunk_at: Option<u64>,
    /// How many bytes of the chunk could be read.
    chunk_len: usize,
    /// The free clusters, ascending.
    free: Vec<Run>,
    /// `$Bitmap` was read for the clusters below this one. Above it nothing
    /// is known, and `free` calls them free.
    known: u64,
    /// The folders looked up so far; `None` for records that are not one.
    dirs: HashMap<u64, Option<Rc<Dir>>>,
    /// How many more records may be read outside the walk. Hostile attribute
    /// lists and parent chains could otherwise ask for the same records over
    /// and over.
    budget: u64,
    sink: &'a mut dyn FnMut(FoundItem),
}

impl Scanner<'_> {
    /// Finds the MFT through its own record, or through the copy of that
    /// record in `$MFTMirr` when the first is unreadable or damaged.
    fn find_mft(&mut self) -> bool {
        let places = [Some(self.geometry.mft_offset), self.geometry.mirror_offset];
        for offset in places.into_iter().flatten() {
            let mut record = vec![0u8; self.geometry.record_size];
            if self.source.read_exact_at(offset, &mut record).is_err() || !fixup(&mut record) {
                continue;
            }
            // First the runs the record holds itself. A much fragmented MFT
            // has more in other records, which are inside those first runs.
            let mut parsed = Parsed::default();
            self.collect(0, &record, &mut parsed, false);
            if !self.set_mft(parsed) {
                continue;
            }
            let Some(parsed) = self.load(0, &record) else {
                continue;
            };
            if !parsed.broken && self.set_mft(parsed) {
                return true;
            }
        }
        false
    }

    /// Takes the MFT's place and size from its own `$DATA`.
    fn set_mft(&mut self, parsed: Parsed) -> bool {
        let Some(Piece::Stored(stored)) = assemble(parsed.data) else {
            return false;
        };
        let Some(map) = Map::new(&stored.spans, self.geometry.cluster_size, stored.size) else {
            return false;
        };
        let records = map
            .size
            .checked_div(self.geometry.record_bytes)
            .unwrap_or(0)
            .min(MAX_RECORDS);
        if records <= RECORD_ROOT {
            return false;
        }
        self.mft = map;
        self.records = records;
        self.budget = records.saturating_mul(4).saturating_add(1 << 16);
        true
    }

    /// Where record `number` is on the volume.
    fn record_extents(&self, number: u64) -> Option<Vec<Extent>> {
        if number >= self.records {
            return None;
        }
        let offset = number.checked_mul(self.geometry.record_bytes)?;
        let mut extents = Vec::new();
        self.mft
            .extents(offset, self.geometry.record_bytes, &mut extents)
            .then_some(extents)
    }

    /// Reads record `number` as it is on disk, for the walk over the whole
    /// MFT: through a large buffer, so that a million records do not turn
    /// into a million reads.
    fn walk_record(&mut self, number: u64, record: &mut [u8]) -> bool {
        let Some(extents) = self.record_extents(number) else {
            return false;
        };
        if let [only] = extents.as_slice()
            && self.copy_chunk(only.offset, record)
        {
            return true;
        }
        // A record in two pieces, across the edge of the buffer, or in an
        // area that reads badly: on a failing drive one bad sector must not
        // cost every record near it.
        read_extents(self.source, &extents, record)
    }

    /// Copies `out.len()` bytes at `offset` from the walk's buffer, reading
    /// the part of the volume around them first when it is not held.
    fn copy_chunk(&mut self, offset: u64, out: &mut [u8]) -> bool {
        let Some(within) = offset.checked_rem(CHUNK_BYTES) else {
            return false;
        };
        let base = offset.saturating_sub(within);
        if self.chunk_at != Some(base) {
            self.chunk.resize(CHUNK, 0);
            self.chunk_at = Some(base);
            self.chunk_len = 0;
            while let Some(rest) = self.chunk.get_mut(self.chunk_len..)
                && !rest.is_empty()
            {
                let Some(position) = u64::try_from(self.chunk_len)
                    .ok()
                    .and_then(|done| base.checked_add(done))
                else {
                    break;
                };
                match self.source.read_at(position, rest) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => self.chunk_len = self.chunk_len.saturating_add(n).min(CHUNK),
                }
            }
        }
        let found = usize::try_from(within).ok().and_then(|start| {
            self.chunk
                .get(..self.chunk_len)?
                .get(start..start.checked_add(out.len())?)
        });
        match found {
            Some(found) => {
                out.copy_from_slice(found);
                true
            }
            None => false,
        }
    }

    /// Reads record `number` on its own and repairs its protected bytes.
    /// The first records come from `$MFTMirr` when the MFT's own are bad.
    fn read_record(&self, number: u64) -> Option<Vec<u8>> {
        let mut record = vec![0u8; self.geometry.record_size];
        if let Some(extents) = self.record_extents(number)
            && read_extents(self.source, &extents, &mut record)
            && fixup(&mut record)
        {
            return Some(record);
        }
        if number >= MIRRORED_RECORDS {
            return None;
        }
        let offset = self
            .geometry
            .mirror_offset?
            .checked_add(number.checked_mul(self.geometry.record_bytes)?)?;
        self.source.read_exact_at(offset, &mut record).ok()?;
        fixup(&mut record).then_some(record)
    }

    /// Takes one read from the budget. `false` when it is used up.
    fn spend(&mut self) -> bool {
        match self.budget.checked_sub(1) {
            Some(left) => {
                self.budget = left;
                true
            }
            None => false,
        }
    }

    /// Everything the scan uses about the file in record `number`, whose
    /// bytes are `record`: its own attributes and, when it has an attribute
    /// list, those of the records the list names.
    fn load(&mut self, number: u64, record: &[u8]) -> Option<Parsed> {
        let header = Header::parse(record);
        let mut parsed = Parsed::default();
        self.collect(number, record, &mut parsed, true);
        let Some(list) = parsed.list.take() else {
            return Some(parsed);
        };
        let Some(list) = self.list_bytes(list) else {
            parsed.broken = true;
            return Some(parsed);
        };
        for other in listed_records(&list, number) {
            if !self.spend() {
                return None;
            }
            // A record that belongs to another file now, or cannot be read,
            // leaves a hole in this file's description.
            let Some(extension) = self.read_record(other) else {
                parsed.broken = true;
                continue;
            };
            let its = Header::parse(&extension);
            if its.base != number || its.in_use() != header.in_use() {
                parsed.broken = true;
                continue;
            }
            self.collect(other, &extension, &mut parsed, false);
        }
        Some(parsed)
    }

    /// The bytes of an attribute list.
    fn list_bytes(&self, list: List) -> Option<Vec<u8>> {
        let stored = match list {
            List::Inline(bytes) => return Some(bytes),
            List::Stored(stored) => stored,
        };
        if stored.first_vcn != 0 || stored.size > MAX_LIST_BYTES || stored.valid < stored.size {
            return None;
        }
        let map = Map::new(&stored.spans, self.geometry.cluster_size, stored.size)?;
        let mut extents = Vec::new();
        if map.size != stored.size || !map.extents(0, map.size, &mut extents) {
            return None;
        }
        let mut bytes = vec![0u8; usize::try_from(map.size).ok()?];
        read_extents(self.source, &extents, &mut bytes).then_some(bytes)
    }

    /// Adds what the attributes of `record` say to `parsed`. Stops at the
    /// first attribute that does not fit in the record. Only a `base`
    /// record's attribute list counts.
    fn collect(&self, number: u64, record: &[u8], parsed: &mut Parsed, base: bool) {
        let used = usize::try_from(u32_at(record, 0x18)).unwrap_or(usize::MAX);
        let Some(body) = record.get(..used.min(record.len())) else {
            return;
        };
        let array = usize::from(u16_at(record, 4));
        let mut at = usize::from(u16_at(record, 0x14));
        // Every attribute is at least 24 bytes, so this ends.
        while let Some(rest) = body.get(at..)
            && rest.len() >= 24
            && u32_at(rest, 0) != TYPE_END
        {
            let len = usize::try_from(u32_at(rest, 4)).unwrap_or(usize::MAX);
            let Some(attribute) = rest.get(..len) else {
                // It claims to run past the end of the record.
                parsed.broken = true;
                return;
            };
            if len < 24 || !len.is_multiple_of(8) {
                parsed.broken = true;
                return;
            }
            self.attribute(number, array, at, attribute, parsed, base);
            at = at.saturating_add(len);
        }
    }

    /// Adds what one attribute, found at byte `at` of its record, says to
    /// `parsed`.
    fn attribute(
        &self,
        number: u64,
        array: usize,
        at: usize,
        attribute: &[u8],
        parsed: &mut Parsed,
        base: bool,
    ) {
        let kind = u32_at(attribute, 0);
        let resident = attribute.get(8) == Some(&0);
        let unnamed = attribute.get(9) == Some(&0);
        // Where a resident attribute's value is in the attribute.
        let value_at = usize::from(u16_at(attribute, 20));
        let value = || {
            let len = usize::try_from(u32_at(attribute, 16)).ok()?;
            let end = value_at.checked_add(len)?;
            (resident && value_at >= 24).then(|| attribute.get(value_at..end))?
        };
        let stored = || {
            let runs = usize::from(u16_at(attribute, 32));
            if resident || runs < 64 {
                return None;
            }
            let mut spans = Vec::new();
            decode_runs(attribute.get(runs..)?, self.geometry.clusters, &mut spans)?;
            Some(Stored {
                first_vcn: u64_at(attribute, 16),
                spans,
                flags: u16_at(attribute, 12),
                size: u64_at(attribute, 48),
                valid: u64_at(attribute, 56),
            })
        };
        match kind {
            TYPE_STANDARD_INFORMATION => {
                if parsed.times.is_none()
                    && let Some(value) = value()
                    && value.len() >= 16
                {
                    parsed.times = Some((u64_at(value, 0), u64_at(value, 8)));
                }
            }
            TYPE_ATTRIBUTE_LIST if base && parsed.list.is_none() => {
                parsed.list = match value() {
                    Some(value) => Some(List::Inline(value.to_vec())),
                    None => stored().map(List::Stored),
                };
                parsed.broken |= parsed.list.is_none();
            }
            TYPE_FILE_NAME => {
                if let Some(name) = value().and_then(file_name)
                    && parsed.name.as_ref().is_none_or(|old| name.rank > old.rank)
                {
                    parsed.name = Some(name);
                }
            }
            TYPE_VOLUME_NAME => {
                if let Some(value) = value() {
                    parsed.label = text(value);
                }
            }
            TYPE_DATA if unnamed => {
                let piece = match value() {
                    Some(value) => at.checked_add(value_at).map(|offset| {
                        Piece::Resident(Resident {
                            record: number,
                            array,
                            offset,
                            len: value.len(),
                        })
                    }),
                    None => stored().map(Piece::Stored),
                };
                match piece {
                    Some(piece) => parsed.data.push(piece),
                    None => parsed.broken = true,
                }
            }
            _ => {}
        }
    }

    /// Reads `$Bitmap` into the list of free clusters. Clusters the bitmap
    /// does not cover, or all of them when it cannot be read, count as free:
    /// for recovery it is safer to search too much.
    fn load_free(&mut self) {
        let count = self.geometry.clusters;
        let map = self
            .read_record(RECORD_BITMAP)
            .and_then(|record| self.load(RECORD_BITMAP, &record))
            .filter(|parsed| !parsed.broken)
            .and_then(|parsed| match assemble(parsed.data)? {
                Piece::Stored(stored) => {
                    Map::new(&stored.spans, self.geometry.cluster_size, stored.size)
                }
                Piece::Resident(_) => None,
            })
            .unwrap_or_default();
        let bits = map.size.saturating_mul(8).min(count);
        let mut free = Vec::new();
        // The first cluster of the free run being built.
        let mut open: Option<u64> = None;
        // How many clusters have been decided.
        let mut index = 0u64;
        let mut buf = vec![0u8; 1 << 16];
        'bitmap: while index < bits {
            let want = usize::try_from(bits.saturating_sub(index).div_ceil(8))
                .unwrap_or(usize::MAX)
                .min(buf.len());
            let Some(bytes) = buf.get_mut(..want) else {
                break;
            };
            let mut extents = Vec::new();
            let len = u64::try_from(want).unwrap_or(u64::MAX);
            if !map.extents(index.checked_div(8).unwrap_or(0), len, &mut extents)
                || !read_extents(self.source, &extents, bytes)
            {
                // What cannot be read is not known; it counts as free below.
                break;
            }
            for &byte in bytes.iter() {
                let width = bits.saturating_sub(index).min(8);
                let nothing_changes =
                    (byte == 0 && open.is_some()) || (byte == 0xFF && open.is_none() && width == 8);
                for bit in 0..if nothing_changes { 0 } else { width } {
                    let cluster = index.saturating_add(bit);
                    let is_free = (u64::from(byte) >> bit) & 1 == 0;
                    match (is_free, open) {
                        (true, None) => open = Some(cluster),
                        (false, Some(start)) => {
                            free.push(Run {
                                start,
                                len: cluster.saturating_sub(start),
                            });
                            open = None;
                            if free.len().saturating_add(1) >= MAX_FREE_RUNS {
                                // Too fragmented to list: call the rest
                                // free, so that carving looks at too much
                                // rather than too little.
                                index = cluster;
                                break 'bitmap;
                            }
                        }
                        _ => {}
                    }
                }
                index = index.saturating_add(width);
            }
        }
        self.known = index;
        let start = open.unwrap_or(index);
        if start < count {
            free.push(Run {
                start,
                len: count.saturating_sub(start),
            });
        }
        self.free = free;
    }

    /// Whether `$Bitmap` says every byte of `extent` is free.
    fn is_free(&self, extent: &Extent) -> bool {
        let size = self.geometry.cluster_size;
        let (Some(first), Some(end)) = (
            extent.offset.checked_div(size),
            extent.end().map(|end| end.div_ceil(size)),
        ) else {
            return false;
        };
        if end > self.known {
            return false;
        }
        self.free
            .partition_point(|run| run.start <= first)
            .checked_sub(1)
            .and_then(|index| self.free.get(index))
            .is_some_and(|run| run.start.saturating_add(run.len) >= end)
    }

    /// The folder in record `number`, or `None` when that record does not
    /// hold a folder with a name.
    fn dir(&mut self, number: u64) -> Option<Rc<Dir>> {
        if let Some(known) = self.dirs.get(&number) {
            return known.clone();
        }
        if !self.spend() {
            return None;
        }
        let dir = self.read_dir(number).map(Rc::new);
        if self.dirs.len() < MAX_DIRS {
            self.dirs.insert(number, dir.clone());
        }
        dir
    }

    fn read_dir(&mut self, number: u64) -> Option<Dir> {
        let record = self.read_record(number)?;
        let header = Header::parse(&record);
        if !header.directory() || header.base != 0 {
            return None;
        }
        let name = self.load(number, &record)?.name?;
        Some(Dir {
            name: name.text,
            parent: name.parent,
            sequence: header.sequence,
            in_use: header.in_use(),
        })
    }

    /// The path of the folder that `parent` refers to, or `None` when it is
    /// inside `$Extend`, where the filesystem keeps files of its own.
    fn folder(&mut self, parent: u64) -> Option<String> {
        let mut parts: Vec<Rc<Dir>> = Vec::new();
        let mut seen: Vec<u64> = Vec::new();
        let mut reference = parent;
        let reaches_root = loop {
            let number = reference & REFERENCE_MASK;
            if number == RECORD_ROOT {
                break true;
            }
            if number == RECORD_EXTEND {
                return None;
            }
            // Too deep, or a folder that is inside itself.
            if seen.len() >= MAX_DEPTH || seen.contains(&number) {
                break false;
            }
            seen.push(number);
            let sequence = u16::try_from(reference >> 48).unwrap_or(0);
            let Some(dir) = self.dir(number).filter(|dir| dir.is_meant_by(sequence)) else {
                break false;
            };
            reference = dir.parent;
            parts.push(dir);
        };
        let first = (!reaches_root).then_some(ORPHANS);
        let path: Vec<&str> = first
            .into_iter()
            .chain(parts.iter().rev().map(|dir| dir.name.as_str()))
            .collect();
        Some(path.join("/"))
    }

    /// Reports the file in record `number`, if it is one a person would
    /// call a file and its bytes can be given as they were.
    fn visit(&mut self, number: u64, record: &[u8]) {
        let header = Header::parse(record);
        // Folders are not items, and a record that continues another is
        // read when its base record is.
        if header.directory() || header.base != 0 {
            return;
        }
        let Some(parsed) = self.load(number, record) else {
            return;
        };
        if parsed.broken {
            return;
        }
        let folder = match &parsed.name {
            Some(name) => {
                // The filesystem's own files in the root are named `$...`.
                if name.parent & REFERENCE_MASK == RECORD_ROOT && name.text.starts_with('$') {
                    return;
                }
                let Some(folder) = self.folder(name.parent) else {
                    return;
                };
                folder
            }
            None => ORPHANS.to_owned(),
        };
        let deleted = !header.in_use();
        let Some((size, extents, certain)) = self.locate(assemble(parsed.data), deleted) else {
            return;
        };
        let state = if deleted {
            State::Deleted
        } else {
            State::Existing
        };
        let mut item = FoundItem::new(size, extents, Origin::Filesystem, state);
        item.extents_certain = certain;
        item.kind = parsed
            .name
            .as_ref()
            .and_then(|name| name.text.rsplit_once('.'))
            .map_or(Kind::Other, |(_, extension)| kind_of_extension(extension));
        let known = |value| Sourced::new(value, Provenance::Filesystem);
        let fallback = parsed
            .name
            .as_ref()
            .map(|name| (name.created, name.modified));
        let created = |times: (u64, u64)| unix_time(times.0);
        let modified = |times: (u64, u64)| unix_time(times.1);
        item.created = parsed
            .times
            .and_then(created)
            .or_else(|| fallback.and_then(created))
            .map(known);
        item.modified = parsed
            .times
            .and_then(modified)
            .or_else(|| fallback.and_then(modified))
            .map(known);
        item.name = parsed
            .name
            .map(|name| Sourced::new(name.text, Provenance::Filesystem));
        item.folder = Some(Sourced::new(folder, Provenance::Filesystem));
        (self.sink)(item);
    }

    /// The size and place of a file's content, and whether the place is
    /// certain. `None` when the bytes on disk are not the file's bytes.
    fn locate(&self, content: Option<Piece>, deleted: bool) -> Option<(u64, Vec<Extent>, bool)> {
        let stored = match content? {
            Piece::Resident(resident) => {
                // The record is the file: nothing else can have taken its
                // place without taking the record too.
                let extents = self.resident_extents(resident)?;
                return Some((u64::try_from(resident.len).ok()?, extents, true));
            }
            Piece::Stored(stored) => stored,
        };
        if stored.flags & ATTR_ENCRYPTED != 0 || stored.valid < stored.size {
            return None;
        }
        // Compressed and sparse files have holes in their run list. A file
        // flagged as either but without a hole inside its size is stored as
        // plain bytes; one with a hole cannot be given as extents.
        let size = self.geometry.cluster_size;
        let mut need = stored.size.div_ceil(size);
        let mut extents = Vec::new();
        for span in &stored.spans {
            if need == 0 {
                break;
            }
            let take = span.len.min(need);
            push_extent(
                &mut extents,
                span.lcn?.checked_mul(size)?,
                take.checked_mul(size)?,
            );
            need = need.saturating_sub(take);
        }
        if need > 0 || overlap(&extents) {
            return None;
        }
        let certain = !deleted || extents.iter().all(|extent| self.is_free(extent));
        Some((stored.size, extents, certain))
    }

    /// Where bytes kept in a record are on the volume. The last two of
    /// every 512 bytes of a record are not where they seem to be: the real
    /// ones are in the record's update sequence array.
    fn resident_extents(&self, resident: Resident) -> Option<Vec<Extent>> {
        let base = resident.record.checked_mul(self.geometry.record_bytes)?;
        let protected = STRIDE.checked_sub(2)?;
        let end = resident.offset.checked_add(resident.len)?;
        let mut extents = Vec::new();
        let mut at = resident.offset;
        while at < end {
            let sector = at.checked_div(STRIDE)?;
            let within = at.checked_rem(STRIDE)?;
            let left = end.checked_sub(at)?;
            let (from, take) = match within.checked_sub(protected) {
                Some(byte) => (
                    sector
                        .checked_add(1)?
                        .checked_mul(2)?
                        .checked_add(resident.array)?
                        .checked_add(byte)?,
                    STRIDE.checked_sub(within)?.min(left),
                ),
                None => (at, protected.checked_sub(within)?.min(left)),
            };
            let from = base.checked_add(u64::try_from(from).ok()?)?;
            if !self
                .mft
                .extents(from, u64::try_from(take).ok()?, &mut extents)
            {
                return None;
            }
            at = at.checked_add(take)?;
        }
        Some(extents)
    }
}

/// Whether any byte is in `extents` more than once. No real file uses a
/// cluster twice; a crafted one could claim a huge size on a small disk.
fn overlap(extents: &[Extent]) -> bool {
    let mut sorted = extents.to_vec();
    sorted.sort_unstable_by_key(|extent| extent.offset);
    sorted
        .iter()
        .zip(sorted.iter().skip(1))
        .any(|(extent, next)| extent.end().is_none_or(|end| end > next.offset))
}

/// The records, other than `own`, that an attribute list names as holding
/// a file name or unnamed data. Each one once, in the order of the list.
fn listed_records(list: &[u8], own: u64) -> Vec<u64> {
    let mut records = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut at = 0usize;
    // Every entry is at least 26 bytes, so this ends.
    while let Some(entry) = list.get(at..)
        && entry.len() >= 26
    {
        let len = usize::from(u16_at(entry, 4));
        if len < 26 || len > entry.len() {
            break;
        }
        let kind = u32_at(entry, 0);
        let unnamed = entry.get(6) == Some(&0);
        let record = u64_at(entry, 16) & REFERENCE_MASK;
        if (kind == TYPE_FILE_NAME || (kind == TYPE_DATA && unnamed))
            && record != own
            && seen.insert(record)
        {
            records.push(record);
        }
        at = at.saturating_add(len);
    }
    records
}

/// Reads the value of a `$FILE_NAME` attribute.
fn file_name(value: &[u8]) -> Option<Name> {
    let units = usize::from(*value.get(64)?);
    let rank = match *value.get(65)? {
        // Win32, and Win32 that is also a valid DOS name.
        1 | 3 => 3,
        // POSIX: any characters, case matters.
        0 => 2,
        // The DOS 8.3 alias of a long name.
        2 => 1,
        _ => return None,
    };
    let name = value.get(66..units.checked_mul(2)?.checked_add(66)?)?;
    Some(Name {
        parent: u64_at(value, 0),
        text: text(name)?,
        rank,
        created: u64_at(value, 8),
        modified: u64_at(value, 16),
    })
}

/// UTF-16 `bytes` as text. Characters that would be read as part of a path
/// are replaced, and so are the names `.` and `..`: no valid NTFS name has
/// them, and a crafted one must not lead a restore out of its folder.
fn text(bytes: &[u8]) -> Option<String> {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| u16_at(pair, 0))
        .take_while(|&unit| unit != 0)
        .collect();
    let text: String = String::from_utf16_lossy(&units)
        .chars()
        .map(|c| {
            if c.is_control() || c == '/' || c == '\\' {
                '_'
            } else {
                c
            }
        })
        .collect();
    match text.as_str() {
        "" => None,
        "." | ".." => Some(text.replace('.', "_")),
        _ => Some(text),
    }
}

/// An NTFS time, which counts 100 nanoseconds from 1601-01-01 UTC, as
/// seconds since 1970-01-01 UTC. `None` for a time that was never set.
fn unix_time(time: u64) -> Option<i64> {
    if time == 0 {
        return None;
    }
    i64::try_from(time.checked_div(10_000_000)?)
        .ok()?
        .checked_sub(EPOCH_1601)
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
mod tests {
    use super::*;

    fn runs(bytes: &[u8], clusters: u64) -> Option<Vec<(Option<u64>, u64)>> {
        let mut spans = Vec::new();
        decode_runs(bytes, clusters, &mut spans)?;
        Some(spans.iter().map(|span| (span.lcn, span.len)).collect())
    }

    #[test]
    fn run_lists_decode_with_negative_steps_and_holes() {
        // 0x30 clusters at 0x1000, 4 clusters 0x20 before that, a hole of
        // 8, then 2 clusters 0x100 further.
        let list = [
            0x21, 0x30, 0x00, 0x10, 0x11, 0x04, 0xE0, 0x01, 0x08, 0x21, 0x02, 0x00, 0x01, 0x00,
        ];
        assert_eq!(
            runs(&list, 0x2000),
            Some(vec![
                (Some(0x1000), 0x30),
                (Some(0x0FE0), 4),
                (None, 8),
                (Some(0x10E0), 2)
            ])
        );
    }

    #[test]
    fn run_lists_that_leave_the_volume_are_refused() {
        let one = [0x11, 0x10, 0x08, 0x00];
        assert_eq!(runs(&one, 0x18), Some(vec![(Some(8), 0x10)]));
        assert_eq!(runs(&one, 0x17), None);
        // A step back past cluster 0.
        assert_eq!(runs(&[0x11, 0x01, 0x05, 0x11, 0x01, 0xF0, 0x00], 100), None);
        // Zero clusters, widths that cannot be, a list cut short.
        assert_eq!(runs(&[0x11, 0x00, 0x05, 0x00], 100), None);
        assert_eq!(runs(&[0x19, 0x01, 0x05, 0x00], 100), None);
        assert_eq!(runs(&[0x90, 0x01, 0x05, 0x00], 100), None);
        assert_eq!(runs(&[0x22, 0x01], 100), None);
        // The largest numbers the format can hold.
        let mut huge = vec![0x88];
        huge.extend([0xFF; 8]);
        huge.extend([1, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(runs(&huge, u64::MAX), None);
    }

    #[test]
    fn times_convert_to_unix_seconds() {
        assert_eq!(unix_time(0), None);
        assert_eq!(unix_time(116_444_736_000_000_000), Some(0));
        assert_eq!(unix_time(10_000_000), Some(1 - EPOCH_1601));
        assert_eq!(unix_time(u64::MAX), Some(1_844_674_407_370 - EPOCH_1601));
    }

    #[test]
    fn record_and_cluster_sizes_decode_at_their_extremes() {
        assert_eq!(unit_size(0xF6, 4096), Some(1024));
        assert_eq!(unit_size(0xF7, 4096), Some(512));
        assert_eq!(unit_size(0xF0, 4096), Some(65_536));
        assert_eq!(unit_size(0xEF, 4096), None);
        assert_eq!(unit_size(0xF8, 4096), None);
        assert_eq!(unit_size(1, 4096), Some(4096));
        assert_eq!(unit_size(2, 512), Some(1024));
        assert_eq!(unit_size(3, 512), None);
        assert_eq!(unit_size(0, 512), None);
        assert_eq!(unit_size(1, 2 << 20), None);
        assert_eq!(unit_size(0x80, 512), None);
    }

    #[test]
    fn names_cannot_carry_path_parts() {
        let utf16 = |s: &str| -> Vec<u8> { s.encode_utf16().flat_map(u16::to_le_bytes).collect() };
        assert_eq!(text(&utf16("a/b\\c")), Some("a_b_c".to_owned()));
        assert_eq!(text(&utf16("..")), Some("__".to_owned()));
        assert_eq!(text(&utf16("")), None);
        assert_eq!(
            text(&utf16("Foto Bali é 日本.JPG")),
            Some("Foto Bali é 日本.JPG".to_owned())
        );
    }
}
