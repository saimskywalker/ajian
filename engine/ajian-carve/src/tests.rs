//! Scans of small disks built in memory, with formats made up for the tests.

use std::io;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use ajian_formats::{Format, Measure, Signature};
use ajian_io::{MemSource, ReadAt};
use ajian_model::{Extent, FoundItem, Kind, Origin, State};

use super::*;

const MIB: usize = 1 << 20;

/// A format whose every byte is fixed by its position, so that foreign data
/// in the middle of a file is noticed where it starts:
/// `AAAA`, the length of the whole file, the pattern, `ZZZZ`.
#[derive(Default)]
struct Pat {
    calls: AtomicUsize,
    /// When not zero, a break is noticed late, as by a format that checks
    /// its data piece by piece: at the next multiple of this many bytes.
    late: usize,
}

fn pat_byte(i: usize) -> u8 {
    (i * 7 + 3) as u8
}

fn pat_file(len: usize) -> Vec<u8> {
    let mut file: Vec<u8> = (0..len).map(pat_byte).collect();
    file[..4].copy_from_slice(b"AAAA");
    file[4..8].copy_from_slice(&(len as u32).to_le_bytes());
    file[len - 4..].copy_from_slice(b"ZZZZ");
    file
}

impl Format for Pat {
    fn extension(&self) -> &'static str {
        "pat"
    }

    fn kind(&self) -> Kind {
        Kind::Photo
    }

    fn signatures(&self) -> &'static [Signature] {
        &[Signature {
            offset: 0,
            bytes: b"AAAA",
        }]
    }

    fn measure(&self, source: &dyn ReadAt, start: u64, limit: u64) -> Measure {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let mut head = [0u8; 8];
        if source.read_exact_at(start, &mut head).is_err() || &head[..4] != b"AAAA" {
            return Measure::NoMatch;
        }
        let len = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
        if len < 12 {
            return Measure::NoMatch;
        }
        let mut buf = [0u8; 4096];
        let mut at = 8usize;
        while at < len {
            if at as u64 >= limit {
                return Measure::Truncated { valid: limit };
            }
            let want = buf.len().min(len - at).min((limit - at as u64) as usize);
            let n = source
                .read_at(start + at as u64, &mut buf[..want])
                .unwrap_or(0);
            if n == 0 {
                return Measure::Truncated { valid: at as u64 };
            }
            for (i, &byte) in buf[..n].iter().enumerate() {
                let pos = at + i;
                let expected = if pos >= len - 4 { b'Z' } else { pat_byte(pos) };
                if byte != expected {
                    let noticed = if self.late == 0 {
                        pos
                    } else {
                        pos.next_multiple_of(self.late)
                    };
                    return Measure::Truncated {
                        valid: (noticed.min(len) as u64).min(limit),
                    };
                }
            }
            at += n;
        }
        Measure::Complete { len: len as u64 }
    }
}

/// A format that believes the length in its header: a signature, and a
/// 32-bit length of the whole file at `len_at`.
struct Blob {
    signatures: &'static [Signature],
    len_at: u64,
}

const BLOB: Blob = Blob {
    signatures: &[Signature {
        offset: 0,
        bytes: b"BBBB",
    }],
    len_at: 4,
};

/// Like [`BLOB`], with the signature after the length, as in MP4.
const LATE: Blob = Blob {
    signatures: &[
        Signature {
            offset: 4,
            bytes: b"LATE",
        },
        Signature {
            offset: 4,
            bytes: b"late",
        },
    ],
    len_at: 0,
};

fn blob_file(len: usize) -> Vec<u8> {
    let mut file = vec![0x11u8; len];
    file[..4].copy_from_slice(b"BBBB");
    file[4..8].copy_from_slice(&(len as u32).to_le_bytes());
    file
}

fn late_file(len: usize) -> Vec<u8> {
    let mut file = vec![0x22u8; len];
    file[..4].copy_from_slice(&(len as u32).to_le_bytes());
    file[4..8].copy_from_slice(b"LATE");
    file
}

impl Format for Blob {
    fn extension(&self) -> &'static str {
        "blob"
    }

    fn kind(&self) -> Kind {
        Kind::Archive
    }

    fn signatures(&self) -> &'static [Signature] {
        self.signatures
    }

    fn measure(&self, source: &dyn ReadAt, start: u64, limit: u64) -> Measure {
        let mut field = [0u8; 4];
        if source
            .read_exact_at(start + self.len_at, &mut field)
            .is_err()
        {
            return Measure::NoMatch;
        }
        match u64::from(u32::from_le_bytes(field)) {
            len if len < 8 => Measure::NoMatch,
            len if len > limit => Measure::Truncated { valid: limit },
            len => Measure::Complete { len },
        }
    }
}

/// A format that answers the same thing whatever the data is.
struct Hostile {
    answer: Measure,
    calls: AtomicUsize,
}

impl Hostile {
    fn new(answer: Measure) -> Self {
        Self {
            answer,
            calls: AtomicUsize::new(0),
        }
    }
}

impl Format for Hostile {
    fn extension(&self) -> &'static str {
        "bad"
    }

    fn kind(&self) -> Kind {
        Kind::Other
    }

    fn signatures(&self) -> &'static [Signature] {
        &[Signature {
            offset: 0,
            bytes: b"HHHH",
        }]
    }

    fn measure(&self, _source: &dyn ReadAt, _start: u64, _limit: u64) -> Measure {
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.answer
    }
}

/// A source with an area that cannot be read.
struct Failing {
    inner: MemSource,
    bad: Range<u64>,
}

impl ReadAt for Failing {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> ajian_io::Result<usize> {
        if offset < self.bad.end && offset + buf.len() as u64 > self.bad.start {
            return Err(ajian_io::Error::Read {
                offset,
                source: io::Error::other("bad sector"),
            });
        }
        self.inner.read_at(offset, buf)
    }

    fn size(&self) -> u64 {
        self.inner.size()
    }
}

/// A disk full of bytes that belong to no format.
fn disk(len: usize) -> Vec<u8> {
    vec![0xEE; len]
}

fn put(disk: &mut [u8], offset: usize, bytes: &[u8]) {
    disk[offset..offset + bytes.len()].copy_from_slice(bytes);
}

fn options() -> Options {
    Options::default()
}

fn whole(len: usize) -> [Extent; 1] {
    [Extent::new(0, len as u64)]
}

fn scan(
    formats: &[&dyn Format],
    options: Options,
    source: &dyn ReadAt,
    regions: &[Extent],
) -> (Vec<FoundItem>, Stats) {
    let mut items = Vec::new();
    let stats = Carver::new(formats, options)
        .scan(source, regions, &mut |_| Flow::Continue, &mut |item| {
            items.push(item)
        })
        .unwrap();
    (items, stats)
}

fn scan_all(formats: &[&dyn Format], options: Options, data: Vec<u8>) -> (Vec<FoundItem>, Stats) {
    let regions = whole(data.len());
    scan(formats, options, &MemSource::new(data), &regions)
}

/// Offset and size of every item, in the order they were reported.
fn places(items: &[FoundItem]) -> Vec<(u64, u64)> {
    items
        .iter()
        .map(|item| (item.extents[0].offset, item.size))
        .collect()
}

#[test]
fn files_at_block_starts_are_found_with_their_exact_sizes() {
    let mut data = disk(64 * 1024);
    put(&mut data, 0, &pat_file(1000));
    put(&mut data, 1024, &blob_file(700));
    put(&mut data, 4096, &pat_file(5000));
    put(&mut data, 16384, &late_file(512));
    let (items, stats) = scan_all(&[&Pat::default(), &BLOB, &LATE], options(), data);

    assert_eq!(
        places(&items),
        [(0, 1000), (1024, 700), (4096, 5000), (16384, 512)]
    );
    let first = &items[0];
    assert_eq!(first.extents, [Extent::new(0, 1000)]);
    assert!(first.extents_certain);
    assert_eq!(first.origin, Origin::Carved);
    assert_eq!(first.state, State::Deleted);
    assert_eq!(first.kind, Kind::Photo);
    assert_eq!(first.format.as_deref(), Some("pat"));
    assert_eq!(
        (&first.name, &first.modified, &first.created),
        (&None, &None, &None)
    );
    assert_eq!(items[1].kind, Kind::Archive);
    assert_eq!(stats.files_whole, 4);
    assert_eq!(stats.files_truncated + stats.files_reassembled, 0);
    assert_eq!(stats.bytes_scanned, 64 * 1024);
    assert!(!stats.stopped);
}

#[test]
fn signatures_off_the_block_grid_are_ignored() {
    let mut data = disk(16 * 1024);
    put(&mut data, 100, &blob_file(300));
    put(&mut data, 1025, &pat_file(600));
    put(&mut data, 4096 + 256, &late_file(600));
    let (items, _) = scan_all(&[&Pat::default(), &BLOB, &LATE], options(), data);
    assert!(items.is_empty());
}

#[test]
fn the_grid_starts_at_the_data_offset() {
    let mut data = disk(16 * 1024);
    put(&mut data, 100, &blob_file(300));
    put(&mut data, 100 + 3 * 512, &pat_file(600));
    put(&mut data, 4096, &blob_file(300));
    let opts = Options {
        data_offset: 100 + 512 * 1000,
        ..options()
    };
    let (items, _) = scan_all(&[&Pat::default(), &BLOB], opts, data);
    assert_eq!(places(&items), [(100, 300), (1636, 600)]);
}

#[test]
fn a_block_size_that_does_not_divide_the_chunk_keeps_its_grid() {
    let mut data = disk(3 * MIB);
    // The last block of the first chunk, with a file that runs into the
    // second, and the first block after that file.
    put(&mut data, 100 + 3000 * 348, &pat_file(5000));
    put(&mut data, 100 + 3000 * 350, &blob_file(100));
    put(&mut data, 100 + 3000 * 700, &blob_file(100));
    put(&mut data, 2 * MIB, &blob_file(100));
    let opts = Options {
        block_size: 3000,
        data_offset: 100,
        ..options()
    };
    let (items, _) = scan_all(&[&Pat::default(), &BLOB], opts, data);
    assert_eq!(
        places(&items),
        [(1_044_100, 5000), (1_050_100, 100), (2_100_100, 100)]
    );
}

#[test]
fn blocks_larger_than_a_chunk_are_searched_by_their_heads() {
    let mut data = disk(5 * MIB);
    put(&mut data, 0, &blob_file(100));
    put(&mut data, MIB, &blob_file(100));
    put(&mut data, 2 * MIB, &pat_file(3000));
    put(&mut data, 4 * MIB, &late_file(100));
    let opts = Options {
        block_size: 2 * MIB as u64,
        ..options()
    };
    let (items, stats) = scan_all(&[&Pat::default(), &BLOB, &LATE], opts, data);
    assert_eq!(
        places(&items),
        [(0, 100), (2 * MIB as u64, 3000), (4 * MIB as u64, 100)]
    );
    assert_eq!(stats.bytes_scanned, 5 * MIB as u64);
}

#[test]
fn a_file_inside_a_whole_file_is_not_reported() {
    let mut data = disk(16 * 1024);
    let mut outer = blob_file(4096);
    put(&mut outer, 1024, &blob_file(512));
    put(&mut outer, 2048, &pat_file(1000));
    put(&mut data, 1024, &outer);
    put(&mut data, 1024 + 4096, &pat_file(800));
    let (items, stats) = scan_all(&[&Pat::default(), &BLOB], options(), data);
    assert_eq!(places(&items), [(1024, 4096), (5120, 800)]);
    assert_eq!(stats.files_whole, 2);
}

#[test]
fn a_file_cut_short_is_reported_up_to_the_break() {
    let mut data = disk(16 * 1024);
    put(&mut data, 1024, &pat_file(3000)[..1500]);
    // What follows the break may be another file.
    put(&mut data, 1024 + 2048, &blob_file(600));
    // Too little of this one is sound to be worth reporting.
    put(&mut data, 8192, &pat_file(3000)[..100]);
    let (items, stats) = scan_all(&[&Pat::default(), &BLOB], options(), data);

    assert_eq!(places(&items), [(3072, 600), (1024, 1500)]);
    let cut = &items[1];
    assert_eq!(cut.extents, [Extent::new(1024, 1500)]);
    assert!(!cut.extents_certain);
    assert_eq!(cut.format.as_deref(), Some("pat"));
    assert_eq!(
        (
            stats.files_whole,
            stats.files_truncated,
            stats.files_reassembled
        ),
        (1, 1, 0)
    );
}

#[test]
fn no_file_is_followed_past_the_size_limit_or_the_end_of_the_source() {
    let mut data = disk(8 * 1024);
    put(&mut data, 0, &pat_file(3000));
    let tail = pat_file(3000);
    put(&mut data, 7168, &tail[..1024]);
    let opts = Options {
        max_file_size: 2048,
        ..options()
    };
    let (items, _) = scan_all(&[&Pat::default()], opts, data);
    assert_eq!(places(&items), [(0, 2048), (7168, 1024)]);
    assert!(items.iter().all(|item| !item.extents_certain));
}

/// A file of 5000 bytes whose first 2048 are at 1024 and whose rest is at
/// `second`, with `gap` written in between.
fn fragmented(second: usize, gap: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let original = pat_file(5000);
    let mut data = disk(64 * 1024);
    put(&mut data, 1024, &original[..2048]);
    put(&mut data, 3072, gap);
    put(&mut data, second, &original[2048..]);
    (data, original)
}

fn read_item(source: &MemSource, item: &FoundItem) -> Vec<u8> {
    let reader = ExtentReader::new(source, &item.extents, item.size);
    let mut bytes = vec![0u8; item.size as usize];
    reader.read_exact_at(0, &mut bytes).unwrap();
    bytes
}

#[test]
fn a_file_in_two_fragments_is_put_together() {
    // The gap holds a whole file of another format and a block of nothing.
    let (data, original) = fragmented(4608, &blob_file(1024));
    let source = MemSource::new(data);
    let pat = Pat::default();
    let (items, stats) = scan(&[&pat, &BLOB], options(), &source, &whole(64 * 1024));

    assert_eq!(places(&items), [(3072, 1024), (1024, 5000)]);
    let item = &items[1];
    assert_eq!(
        item.extents,
        [Extent::new(1024, 2048), Extent::new(4608, 2952)]
    );
    assert!(!item.extents_certain);
    assert_eq!(read_item(&source, item), original);
    assert_eq!(
        (
            stats.files_whole,
            stats.files_truncated,
            stats.files_reassembled
        ),
        (1, 0, 1)
    );
    // The first look, the empty block and the right one: the blocks of the
    // other file were not tried.
    assert_eq!(pat.calls.load(Ordering::Relaxed), 3);
}

#[test]
fn a_break_noticed_late_is_traced_back_to_the_block_boundary() {
    // The format reports the break at byte 3000 of the file, 952 bytes and
    // so more than a block after the first fragment really ends.
    let (data, original) = fragmented(4608, &[]);
    let source = MemSource::new(data);
    let pat = Pat {
        late: 1500,
        ..Pat::default()
    };
    let (items, stats) = scan(&[&pat], options(), &source, &whole(64 * 1024));

    assert_eq!(items.len(), 1);
    assert_eq!(
        items[0].extents,
        [Extent::new(1024, 2048), Extent::new(4608, 2952)]
    );
    assert_eq!(read_item(&source, &items[0]), original);
    assert_eq!(stats.files_reassembled, 1);
}

#[test]
fn the_second_fragment_is_only_looked_for_where_allowed() {
    let cut = [(1024, 2048)];

    // Not at all when gap carving is off.
    let (data, _) = fragmented(4608, &[]);
    let pat = Pat::default();
    let opts = Options {
        gap_carving: false,
        ..options()
    };
    let (items, stats) = scan_all(&[&pat], opts, data.clone());
    assert_eq!(places(&items), cut);
    assert_eq!(stats.files_truncated, 1);
    assert_eq!(pat.calls.load(Ordering::Relaxed), 1);

    // Not further away than the largest gap.
    let opts = Options {
        max_gap: 1024,
        ..options()
    };
    let (items, _) = scan_all(&[&Pat::default()], opts, data.clone());
    assert_eq!(places(&items), cut);

    // Not outside the regions.
    let source = MemSource::new(data.clone());
    let regions = [Extent::new(0, 4096), Extent::new(8192, 4096)];
    let (items, _) = scan(&[&Pat::default()], options(), &source, &regions);
    assert_eq!(places(&items), cut);

    // Not with more tries than allowed.
    let pat = Pat::default();
    let opts = Options {
        max_gap_tries: 2,
        ..options()
    };
    let (items, _) = scan_all(&[&pat], opts, data.clone());
    assert_eq!(places(&items), cut);
    assert_eq!(pat.calls.load(Ordering::Relaxed), 3);

    // And the same disk does give the file when nothing forbids it.
    let (items, stats) = scan_all(&[&Pat::default()], options(), data);
    assert_eq!(places(&items), [(1024, 5000)]);
    assert_eq!(stats.files_reassembled, 1);
}

#[test]
fn one_second_fragment_is_not_given_to_two_files() {
    // Two copies of the same first fragment, one second fragment.
    let (mut data, original) = fragmented(8192, &[]);
    put(&mut data, 4096, &original[..2048]);
    let (items, stats) = scan_all(&[&Pat::default()], options(), data);
    assert_eq!(places(&items), [(1024, 5000), (4096, 2048)]);
    assert_eq!((stats.files_reassembled, stats.files_truncated), (1, 1));
}

#[test]
fn only_the_regions_are_searched() {
    let mut data = disk(16 * 1024);
    put(&mut data, 512, &pat_file(1000));
    // Starts inside a region and ends outside: taken as it is.
    put(&mut data, 3584, &pat_file(2000));
    put(&mut data, 6144, &blob_file(600));
    put(&mut data, 8192, &blob_file(600));
    let source = MemSource::new(data);
    // Out of order, overlapping, and partly or wholly outside the source.
    let regions = [
        Extent::new(8192, 4096),
        Extent::new(0, 4096),
        Extent::new(1024, 1024),
        Extent::new(15 * 1024, u64::MAX),
        Extent::new(u64::MAX - 5, 100),
        Extent::new(1 << 40, 0),
    ];
    let mut last = None;
    let mut items = Vec::new();
    let carver_formats: [&dyn Format; 2] = [&Pat::default(), &BLOB];
    let stats = Carver::new(&carver_formats, options())
        .scan(
            &source,
            &regions,
            &mut |progress| {
                last = Some(progress);
                Flow::Continue
            },
            &mut |item| items.push(item),
        )
        .unwrap();

    assert_eq!(places(&items), [(512, 1000), (3584, 2000), (8192, 600)]);
    assert!(items.iter().all(|item| item.extents_certain));
    let total = 4096 + 4096 + 1024;
    assert_eq!(
        last,
        Some(Progress {
            scanned: total,
            total,
            unreadable: 0,
        })
    );
    assert_eq!(stats.bytes_scanned, total);
}

#[test]
fn files_known_from_the_filesystem_are_not_reported_again() {
    let mut data = disk(16 * 1024);
    put(&mut data, 512, &pat_file(1000));
    put(&mut data, 2048, &blob_file(600));
    put(&mut data, 4096, &pat_file(1000));
    let opts = Options {
        known_starts: vec![4096, 9999, 512],
        ..options()
    };
    let (items, stats) = scan_all(&[&Pat::default(), &BLOB], opts, data);
    assert_eq!(places(&items), [(2048, 600)]);
    assert_eq!(stats.files_whole, 1);
}

#[test]
fn a_chunk_that_cannot_be_read_is_skipped() {
    let mut data = disk(4 * MIB);
    put(&mut data, 512, &pat_file(1000));
    // In the piece with the bad area, and in the ones next to it.
    put(&mut data, MIB + 4096, &pat_file(1000));
    put(&mut data, MIB + (64 << 10), &pat_file(700));
    put(&mut data, 2 * MIB - 512, &blob_file(600));
    put(&mut data, 3 * MIB, &blob_file(600));
    let source = Failing {
        inner: MemSource::new(data),
        bad: (MIB + 100) as u64..(MIB + 200) as u64,
    };
    let (items, stats) = scan(
        &[&Pat::default(), &BLOB],
        options(),
        &source,
        &whole(4 * MIB),
    );
    assert_eq!(
        places(&items),
        [
            (512, 1000),
            (MIB as u64 + (64 << 10), 700),
            (2 * MIB as u64 - 512, 600),
            (3 * MIB as u64, 600)
        ]
    );
    assert_eq!(stats.read_errors, 1);
    assert_eq!(stats.bytes_unreadable, 64 << 10);
    assert_eq!(stats.bytes_scanned, 4 * MIB as u64);
}

#[test]
fn a_source_that_fails_everywhere_gives_an_empty_result() {
    let source = Failing {
        inner: MemSource::new(disk(3 * MIB)),
        bad: 0..u64::MAX,
    };
    let (items, stats) = scan(&[&Pat::default()], options(), &source, &whole(3 * MIB));
    assert!(items.is_empty());
    assert_eq!(stats.read_errors, 3);
    assert_eq!(stats.bytes_unreadable, 3 * MIB as u64);
}

#[test]
fn the_progress_callback_can_stop_the_scan() {
    let mut data = disk(4 * MIB);
    put(&mut data, 0, &blob_file(600));
    put(&mut data, 4096, &pat_file(3000)[..1500]);
    put(&mut data, 3 * MIB, &blob_file(600));
    let source = MemSource::new(data);
    let formats: [&dyn Format; 2] = [&Pat::default(), &BLOB];
    let mut seen = Vec::new();
    let mut items = Vec::new();
    let stats = Carver::new(&formats, options())
        .scan(
            &source,
            &whole(4 * MIB),
            &mut |progress| {
                seen.push(progress.scanned);
                if seen.len() == 3 {
                    Flow::Stop
                } else {
                    Flow::Continue
                }
            },
            &mut |item| items.push(item),
        )
        .unwrap();

    assert_eq!(seen, [0, MIB as u64, 2 * MIB as u64]);
    assert!(stats.stopped);
    assert_eq!(stats.bytes_scanned, 2 * MIB as u64);
    // The broken file that was waiting for its gap search is not lost.
    assert_eq!(places(&items), [(0, 600), (4096, 1500)]);
    assert_eq!((stats.files_whole, stats.files_truncated), (1, 1));
}

/// A source that refuses every read once something reads at `trigger`, as in
/// a scan that is told to stop, until the progress callback has answered.
struct Stopping {
    inner: MemSource,
    trigger: u64,
    stopping: AtomicBool,
    answered: AtomicBool,
}

impl Stopping {
    fn new(data: Vec<u8>, trigger: u64) -> Self {
        Self {
            inner: MemSource::new(data),
            trigger,
            stopping: AtomicBool::new(false),
            answered: AtomicBool::new(false),
        }
    }

    fn answer(&self) -> Flow {
        if self.stopping.load(Ordering::Relaxed) {
            self.answered.store(true, Ordering::Relaxed);
            Flow::Stop
        } else {
            Flow::Continue
        }
    }
}

impl ReadAt for Stopping {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> ajian_io::Result<usize> {
        // Chunks are read from the start of a MiB; only a format reads from
        // where the tests put the trigger.
        if offset == self.trigger {
            self.stopping.store(true, Ordering::Relaxed);
        }
        if self.stopping.load(Ordering::Relaxed) && !self.answered.load(Ordering::Relaxed) {
            return Err(ajian_io::Error::Read {
                offset,
                source: io::Error::other("stopped"),
            });
        }
        self.inner.read_at(offset, buf)
    }

    fn size(&self) -> u64 {
        self.inner.size()
    }
}

#[test]
fn the_file_being_measured_when_the_scan_stops_is_left_out() {
    let mut data = disk(4 * MIB);
    put(&mut data, 0, &blob_file(600));
    // Broken for real, and waiting for its rest when the scan stops.
    put(&mut data, 4096, &pat_file(3000)[..1500]);
    // Whole, but reading it ends in the middle.
    put(&mut data, 64 * 1024, &pat_file(100_000));
    put(&mut data, 512 * 1024, &blob_file(600));
    for gap_carving in [true, false] {
        let source = Stopping::new(data.clone(), 64 * 1024 + 8 + 4096 * 10);
        let formats: [&dyn Format; 2] = [&Pat::default(), &BLOB];
        let mut items = Vec::new();
        let stats = Carver::new(
            &formats,
            Options {
                gap_carving,
                ..options()
            },
        )
        .scan(
            &source,
            &whole(4 * MIB),
            &mut |_| source.answer(),
            &mut |item| items.push(item),
        )
        .unwrap();
        assert!(stats.stopped);
        assert_eq!(places(&items), [(0, 600), (4096, 1500)]);
        assert_eq!(items[1].format.as_deref(), Some("pat"));
    }
}

/// Takes every file of [`Pat`] for a whole one, without reading it.
struct Blind;

impl Format for Blind {
    fn extension(&self) -> &'static str {
        "blind"
    }

    fn kind(&self) -> Kind {
        Kind::Other
    }

    fn signatures(&self) -> &'static [Signature] {
        &[Signature {
            offset: 0,
            bytes: b"AAAA",
        }]
    }

    fn measure(&self, _source: &dyn ReadAt, _start: u64, _limit: u64) -> Measure {
        Measure::Complete { len: 600 }
    }
}

/// Asking whether to stop lets the source read again. What was measured
/// before that must not count then, whichever format measured it.
#[test]
fn a_cut_off_file_is_not_kept_because_the_source_reads_again() {
    let mut data = disk(MIB);
    put(&mut data, 64 * 1024, &pat_file(100_000));
    let source = Stopping::new(data, 64 * 1024 + 8 + 4096 * 10);
    let formats: [&dyn Format; 2] = [&Pat::default(), &Blind];
    let mut items = Vec::new();
    let stats = Carver::new(&formats, options())
        .scan(
            &source,
            &whole(MIB),
            &mut |_| source.answer(),
            &mut |item| items.push(item),
        )
        .unwrap();
    assert!(stats.stopped);
    assert_eq!(places(&items), []);
}

/// A drive that now and then fails to read one byte.
struct Flaky(MemSource);

impl ReadAt for Flaky {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> ajian_io::Result<usize> {
        if buf.len() == 1 {
            return Err(ajian_io::Error::Read {
                offset,
                source: io::Error::other("flaky"),
            });
        }
        self.0.read_at(offset, buf)
    }

    fn size(&self) -> u64 {
        self.0.size()
    }
}

#[test]
fn a_drive_that_fails_now_and_then_costs_no_file() {
    let mut data = disk(MIB);
    put(&mut data, 0, &blob_file(600));
    put(&mut data, 4096, &pat_file(3000)[..1500]);
    let formats: [&dyn Format; 2] = [&Pat::default(), &BLOB];
    for gap_carving in [true, false] {
        let mut items = Vec::new();
        let options = Options {
            gap_carving,
            ..options()
        };
        let stats = Carver::new(&formats, options)
            .scan(
                &Flaky(MemSource::new(data.clone())),
                &whole(MIB),
                &mut |_| Flow::Continue,
                &mut |item| items.push(item),
            )
            .unwrap();
        assert!(!stats.stopped);
        assert_eq!(places(&items), [(0, 600), (4096, 1500)]);
    }
}

#[test]
fn a_format_that_answers_nonsense_finds_nothing_and_ends() {
    let mut data = disk(64 * 512);
    for block in 0..64 {
        put(&mut data, block * 512, b"HHHH");
    }
    for answer in [
        Measure::Complete { len: 0 },
        Measure::Complete { len: 64 * 512 + 1 },
        Measure::Complete { len: u64::MAX },
        Measure::Truncated { valid: 0 },
        Measure::Truncated { valid: 511 },
        Measure::Truncated { valid: u64::MAX },
        Measure::NoMatch,
    ] {
        let hostile = Hostile::new(answer);
        let opts = Options {
            data_offset: u64::MAX - 511,
            max_file_size: u64::MAX,
            max_gap: u64::MAX,
            ..options()
        };
        let (items, stats) = scan_all(&[&hostile], opts, data.clone());
        assert!(items.is_empty(), "{answer:?}");
        assert_eq!(stats.bytes_scanned, 64 * 512);
        assert_eq!(hostile.calls.load(Ordering::Relaxed), 64);
    }
}

#[test]
fn a_format_that_always_sees_a_broken_file_costs_a_bounded_number_of_tries() {
    let mut data = disk(64 * 512);
    for block in 0..64 {
        put(&mut data, block * 512, b"HHHH");
    }
    let hostile = Hostile::new(Measure::Truncated { valid: 1024 });
    let opts = Options {
        max_gap_tries: 16,
        ..options()
    };
    let (items, stats) = scan_all(&[&hostile], opts, data.clone());
    // The last block has fewer than 1024 bytes left.
    assert_eq!(items.len(), 63);
    assert_eq!(stats.files_truncated, 63);
    assert!(hostile.calls.load(Ordering::Relaxed) <= 64 + 63 * 16);

    // Tiny files at every block: each is taken, none twice.
    let hostile = Hostile::new(Measure::Complete { len: 1 });
    let (items, stats) = scan_all(&[&hostile], options(), data);
    assert_eq!(items.len(), 64);
    assert_eq!(stats.files_whole, 64);
}

#[test]
fn odd_options_are_refused_or_harmless() {
    let source = MemSource::new(blob_file(4096));
    let zero = Options {
        block_size: 0,
        ..options()
    };
    let result = Carver::new(&[&BLOB], zero).scan(
        &source,
        &whole(4096),
        &mut |_| Flow::Continue,
        &mut |_| {},
    );
    assert_eq!(result, Err(Error::ZeroBlockSize));

    // A block size beyond anything real: only offset 0 is on the grid.
    let huge = Options {
        block_size: u64::MAX,
        max_gap_tries: 0,
        ..options()
    };
    let (items, _) = scan(&[&BLOB], huge, &source, &whole(4096));
    assert_eq!(places(&items), [(0, 4096)]);

    // No formats, no regions, an empty source.
    let (items, stats) = scan(&[], options(), &source, &whole(4096));
    assert!(items.is_empty());
    assert_eq!(stats.bytes_scanned, 4096);
    let (items, stats) = scan(&[&BLOB], options(), &source, &[]);
    assert!(items.is_empty());
    assert_eq!(stats.bytes_scanned, 0);
    let (items, _) = scan(
        &[&BLOB],
        options(),
        &MemSource::new(Vec::new()),
        &whole(4096),
    );
    assert!(items.is_empty());
}

#[test]
fn the_formats_of_the_engine_can_be_given_as_they_are() {
    let (items, stats) = scan_all(ajian_formats::all(), options(), disk(8192));
    assert!(items.is_empty());
    assert_eq!(stats.bytes_scanned, 8192);
}

/// Zeros without end, to time the search itself.
struct Zeros(u64);

impl ReadAt for Zeros {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> ajian_io::Result<usize> {
        let n = (self.0.saturating_sub(offset)).min(buf.len() as u64) as usize;
        buf[..n].fill(0);
        Ok(n)
    }

    fn size(&self) -> u64 {
        self.0
    }
}

/// A format whose signature starts like empty space does, so the prefilter
/// has to compare the whole signature at every block.
struct ZeroStart;

impl Format for ZeroStart {
    fn extension(&self) -> &'static str {
        "zero"
    }

    fn kind(&self) -> Kind {
        Kind::Other
    }

    fn signatures(&self) -> &'static [Signature] {
        &[Signature {
            offset: 0,
            bytes: &[0, 0, 0, 1],
        }]
    }

    fn measure(&self, _source: &dyn ReadAt, _start: u64, _limit: u64) -> Measure {
        Measure::NoMatch
    }
}

/// Run with `cargo test --release -p ajian-carve -- --ignored --nocapture`.
#[test]
#[ignore = "timing, not a check"]
fn throughput_on_empty_space() {
    let size = 256u64 << 20;
    let formats: [&dyn Format; 4] = [&Pat::default(), &BLOB, &LATE, &ZeroStart];
    let started = std::time::Instant::now();
    let (items, stats) = scan(&formats, options(), &Zeros(size), &[Extent::new(0, size)]);
    let seconds = started.elapsed().as_secs_f64();
    assert!(items.is_empty());
    assert_eq!(stats.bytes_scanned, size);
    println!(
        "256 MiB of zeros, 512-byte blocks: {seconds:.3} s, {:.0} MiB/s",
        256.0 / seconds
    );
}

/// Fixed-size files whose ninth byte says what they are, as an Office
/// document says it inside its ZIP archive.
struct Tagged;

const TAGGED_LEN: usize = 600;

fn tagged_file(tag: u8) -> Vec<u8> {
    let mut file = vec![0x11; TAGGED_LEN];
    file[..4].copy_from_slice(b"TTTT");
    file[8] = tag;
    file
}

impl Format for Tagged {
    fn extension(&self) -> &'static str {
        "tag"
    }

    fn kind(&self) -> Kind {
        Kind::Archive
    }

    fn signatures(&self) -> &'static [Signature] {
        &[Signature {
            offset: 0,
            bytes: b"TTTT",
        }]
    }

    fn measure(&self, _source: &dyn ReadAt, _start: u64, limit: u64) -> Measure {
        if limit < TAGGED_LEN as u64 {
            return Measure::NoMatch;
        }
        Measure::Complete {
            len: TAGGED_LEN as u64,
        }
    }

    fn identify(&self, source: &dyn ReadAt, start: u64, len: u64) -> (&'static str, Kind) {
        let mut tag = [0u8; 1];
        let found = len == TAGGED_LEN as u64 && source.read_exact_at(start + 8, &mut tag).is_ok();
        match (found, tag[0]) {
            (true, b'D') => ("doc", Kind::Document),
            _ => (self.extension(), self.kind()),
        }
    }
}

#[test]
fn a_found_file_is_named_by_what_it_says_it_is() {
    let mut data = disk(16 * 1024);
    put(&mut data, 0, &tagged_file(b'D'));
    put(&mut data, 4096, &tagged_file(b'x'));
    let (items, _) = scan_all(&[&Tagged], options(), data);

    assert_eq!(places(&items), [(0, 600), (4096, 600)]);
    assert_eq!(
        (items[0].format.as_deref(), items[0].kind),
        (Some("doc"), Kind::Document)
    );
    assert_eq!(
        (items[1].format.as_deref(), items[1].kind),
        (Some("tag"), Kind::Archive)
    );
}
