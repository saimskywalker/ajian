//! MP4 and QuickTime video (ISO base media file format).
//!
//! A file is a row of boxes: a 32-bit size, a four-byte type, then the body.
//! Size 1 means a 64-bit size follows the type; size 0 means the box runs to
//! the end of the data. `moov` holds the index (tracks, times, where every
//! chunk of media lies) and `mdat` holds the media itself. Cameras write
//! `mdat` first and `moov` last; files prepared for streaming have `moov`
//! first; fragmented files have a short `moov` and then `moof`/`mdat` pairs.
//! HEIC pictures use the same boxes with `meta` in place of `moov`.
//!
//! # What `measure` checks
//!
//! It walks the top-level boxes and reads only box headers and the small
//! tables inside `moov`; the contents of `mdat` are never read.
//!
//! - The first box must be `ftyp` (16 to 4096 bytes) or one of the QuickTime
//!   starts `moov`, `mdat`, `wide`, `free`, `skip`.
//! - The walk stops at the first thing that is not a known top-level box, at
//!   a second `ftyp` or `moov` (the next file), or at an `mdat` that follows
//!   a whole unfragmented movie and that the `moov` does not point into (the
//!   next file, when that one has no `ftyp`).
//! - A whole `moov` must contain `mvhd`, `trak`, `mvex` or `cmov`, otherwise
//!   it is not taken as a box. A `moov` over 64 MiB is accepted unread.
//! - `Complete` needs an index (`moov`, `moof`, or `meta` in a HEIC file) and
//!   an `mdat`. When the `moov` was read, the end of the media it points to
//!   must lie inside the measured length. That end is taken per track from
//!   the first and last entry of `stco`/`co64`, plus the size of the last
//!   chunk from the last `stsc` entry and the last sample sizes in `stsz`
//!   (at most 1024 samples; more makes the bound lower, never higher). The
//!   entries in between are not read.
//! - `Truncated { valid }`: `valid` is how many of the available bytes the
//!   structure accounts for. When the walk ends between boxes this is the end
//!   of the last whole box. When a `moov`, `mdat` or `moof` claims more bytes
//!   than are available, the data breaks off inside it and `valid` is all the
//!   bytes available (the limit).
//! - An `mdat` of size 0 has no end of its own. With a `moov` before it, the
//!   file ends where the media the `moov` points to ends; without one it is
//!   `Truncated` at the limit.
//! - Nothing but `ftyp`, padding or other side boxes is `NoMatch`. So is a
//!   file without `ftyp` in which no whole `moov` was found: `mdat` or `free`
//!   at offset 4 is too weak a sign to report a cut-off video on.
//!
//! A fragmented file that lost whole fragments at its end still measures as
//! `Complete`: nothing in the file says how many fragments there were.

use ajian_io::ReadAt;
use ajian_model::{Kind, kind_of_extension};

use crate::{Format, Measure, Metadata, Signature};

/// The largest `ftyp` box taken as real. Real ones are a few dozen bytes.
const MAX_FTYP: u64 = 4096;
/// How many top-level boxes are walked. Fragmented recordings have two per
/// fragment, so this is generous.
const MAX_TOP_BOXES: u32 = 1 << 20;
/// How many boxes are looked at inside one container.
const MAX_KIDS: u32 = 4096;
/// A `moov` larger than this is not read.
const MAX_MOOV: u64 = 64 * 1024 * 1024;
/// The longest make or model text that is read.
const MAX_TEXT: usize = 128;
/// How many entries of a `keys` box are read.
const MAX_KEYS: u32 = 256;
/// The longest key name that can be one this module knows.
const MAX_KEY_NAME: usize = 64;
/// How many sample sizes are added up for the last chunk of a track.
const MAX_CHUNK_SAMPLES: u32 = 1024;
/// Seconds from 1904-01-01, where QuickTime counts from, to 1970-01-01.
const EPOCH_1904: u64 = 2_082_844_800;

/// The QuickTime user data type for the camera maker.
const MAK: [u8; 4] = [0xA9, b'm', b'a', b'k'];
/// The QuickTime user data type for the camera model.
const MOD: [u8; 4] = [0xA9, b'm', b'o', b'd'];

/// Box types that may stand at the top level of a file.
const TOP_LEVEL: [&[u8; 4]; 16] = [
    b"ftyp", b"moov", b"mdat", b"free", b"skip", b"wide", b"uuid", b"meta", b"moof", b"mfra",
    b"sidx", b"styp", b"pnot", b"udta", b"emsg", b"prft",
];

/// Box types a file may start with.
const STARTS: [&[u8; 4]; 6] = [b"ftyp", b"moov", b"mdat", b"wide", b"free", b"skip"];

/// MP4 and QuickTime video.
pub(crate) struct Mp4;

impl Format for Mp4 {
    fn extension(&self) -> &'static str {
        "mp4"
    }

    fn kind(&self) -> Kind {
        Kind::Video
    }

    fn signatures(&self) -> &'static [Signature] {
        // Only `ftyp` is a strong sign. The others are how QuickTime files
        // without `ftyp` start; `measure` decides whether they are real.
        &[
            Signature {
                offset: 4,
                bytes: b"ftyp",
            },
            Signature {
                offset: 4,
                bytes: b"moov",
            },
            Signature {
                offset: 4,
                bytes: b"mdat",
            },
            Signature {
                offset: 4,
                bytes: b"wide",
            },
            Signature {
                offset: 4,
                bytes: b"free",
            },
            Signature {
                offset: 4,
                bytes: b"skip",
            },
        ]
    }

    fn identify(&self, source: &dyn ReadAt, start: u64, len: u64) -> (&'static str, Kind) {
        // The major brand in `ftyp` says what the file is; without `ftyp` it
        // is an old QuickTime movie.
        let mut head = [0u8; 12];
        let major = (len >= 12 && source.read_exact_at(start, &mut head).is_ok())
            .then(|| head.get(4..8) == Some(b"ftyp".as_slice()))
            .and_then(|has_ftyp| if has_ftyp { head.get(8..12) } else { None })
            .and_then(|brand| <[u8; 4]>::try_from(brand).ok());
        let extension = brand_extension(major);
        (extension, kind_of_extension(extension))
    }

    fn measure(&self, source: &dyn ReadAt, start: u64, limit: u64) -> Measure {
        let view = View::new(source, start, limit);
        let walk = walk(view);
        // The starts without `ftyp` are four common letters and prove little.
        if !(walk.ftyp || walk.moov_seen) {
            return Measure::NoMatch;
        }
        if walk.cut {
            return Measure::Truncated { valid: view.limit };
        }
        let media_end = walk.moov.as_ref().and_then(|moov| moov.media_end);
        if let Some(body) = walk.open_mdat {
            // The last box has no end of its own; only the index can give one.
            return match media_end {
                Some(end) if end >= body && end <= view.limit => Measure::Complete { len: end },
                _ => Measure::Truncated { valid: view.limit },
            };
        }
        let index = walk.moov_seen || walk.moof || (walk.meta && walk.extension == "heic");
        if !(walk.moov_seen || walk.moof || walk.mdat) {
            Measure::NoMatch
        } else if index && walk.mdat && media_end.is_none_or(|end| end <= walk.valid) {
            Measure::Complete { len: walk.valid }
        } else {
            Measure::Truncated { valid: walk.valid }
        }
    }

    fn metadata(&self, source: &dyn ReadAt, start: u64, len: u64) -> Metadata {
        let Some(moov) = walk(View::new(source, start, len)).moov else {
            return Metadata::default();
        };
        let (width, height) = moov.video.or(moov.any_size).unzip();
        Metadata {
            taken: moov.taken,
            device: device(moov.make, moov.model),
            duration_ms: moov.duration_ms,
            width,
            height,
            ..Metadata::default()
        }
    }
}

/// The extension that fits a file's major brand; `None` is a file without
/// `ftyp`, which is how old QuickTime files look.
///
/// The [`Format`] trait has one extension per format, so for now this only
/// decides whether a file is a HEIC picture.
fn brand_extension(major: Option<[u8; 4]>) -> &'static str {
    let Some(major) = major else {
        return "mov";
    };
    match &major {
        b"qt  " => "mov",
        b"M4V " | b"M4VH" | b"M4VP" => "m4v",
        b"M4A " | b"M4B " | b"M4P " => "m4a",
        b"heic" | b"heix" | b"heim" | b"heis" | b"mif1" | b"msf1" => "heic",
        _ if major.starts_with(b"3g") => "3gp",
        _ => "mp4",
    }
}

/// A window on the source: the file being looked at starts at `start`, and
/// offsets are counted from there. Nothing at or past `limit` is ever read.
#[derive(Clone, Copy)]
struct View<'a> {
    source: &'a dyn ReadAt,
    start: u64,
    limit: u64,
}

/// A box header.
struct Head {
    kind: [u8; 4],
    /// Where the body starts.
    body: u64,
    /// The size of the whole box; 0 means it runs to the end of what holds it.
    size: u64,
}

/// A box inside a container.
struct Child {
    kind: [u8; 4],
    /// Where the body starts.
    body: u64,
    /// Where the box ends.
    end: u64,
}

impl<'a> View<'a> {
    fn new(source: &'a dyn ReadAt, start: u64, limit: u64) -> Self {
        let limit = limit.min(source.size().saturating_sub(start));
        Self {
            source,
            start,
            limit,
        }
    }

    /// The same view, cut off at `end`, so that reads stay inside one box.
    fn within(self, end: u64) -> Self {
        Self {
            limit: self.limit.min(end),
            ..self
        }
    }

    fn read(self, base: u64, delta: u64, buf: &mut [u8]) -> Option<()> {
        let offset = base.checked_add(delta)?;
        let end = offset.checked_add(u64::try_from(buf.len()).ok()?)?;
        if end > self.limit {
            return None;
        }
        self.source
            .read_exact_at(self.start.checked_add(offset)?, buf)
            .ok()
    }

    fn bytes<const N: usize>(self, base: u64, delta: u64) -> Option<[u8; N]> {
        let mut buf = [0u8; N];
        self.read(base, delta, &mut buf)?;
        Some(buf)
    }

    fn u16(self, base: u64, delta: u64) -> Option<u16> {
        self.bytes(base, delta).map(u16::from_be_bytes)
    }

    fn u32(self, base: u64, delta: u64) -> Option<u32> {
        self.bytes(base, delta).map(u32::from_be_bytes)
    }

    fn u64(self, base: u64, delta: u64) -> Option<u64> {
        self.bytes(base, delta).map(u64::from_be_bytes)
    }

    /// Reads the box header at `pos`. `None` when it cannot be read or its
    /// size is smaller than the header itself.
    fn head(self, pos: u64) -> Option<Head> {
        let [s0, s1, s2, s3, k0, k1, k2, k3] = self.bytes(pos, 0)?;
        let kind = [k0, k1, k2, k3];
        let (header, size) = match u32::from_be_bytes([s0, s1, s2, s3]) {
            0 => (8, 0),
            1 => (16, self.u64(pos, 8).filter(|large| *large >= 16)?),
            2..=7 => return None,
            size => (8, u64::from(size)),
        };
        Some(Head {
            kind,
            body: pos.checked_add(header)?,
            size,
        })
    }

    /// The boxes between `body` and `end`, as far as they are sound.
    fn kids(self, body: u64, end: u64) -> Kids<'a> {
        Kids {
            view: self,
            pos: body,
            end: end.min(self.limit),
            left: MAX_KIDS,
        }
    }

    /// The first box of type `kind` between `body` and `end`.
    fn find(self, body: u64, end: u64, kind: &[u8; 4]) -> Option<Child> {
        self.kids(body, end).find(|child| &child.kind == kind)
    }
}

/// Walks the boxes inside a container. Stops at the first box that does not
/// fit, and after [`MAX_KIDS`] boxes.
struct Kids<'a> {
    view: View<'a>,
    pos: u64,
    end: u64,
    left: u32,
}

impl Iterator for Kids<'_> {
    type Item = Child;

    fn next(&mut self) -> Option<Child> {
        self.left = self.left.checked_sub(1)?;
        let head = self.view.head(self.pos)?;
        let end = match head.size {
            0 => self.end,
            size => self.pos.checked_add(size)?,
        };
        if end > self.end || head.body > end {
            return None;
        }
        self.pos = end;
        Some(Child {
            kind: head.kind,
            body: head.body,
            end,
        })
    }
}

/// What the walk over the top-level boxes found.
struct Walk {
    /// The file starts with a sound `ftyp`.
    ftyp: bool,
    /// How many bytes whole boxes cover.
    valid: u64,
    /// A `moov`, `mdat` or `moof` claims more bytes than are available.
    cut: bool,
    /// Where the body of an `mdat` of size 0 starts.
    open_mdat: Option<u64>,
    /// A whole `moov` was passed.
    moov_seen: bool,
    /// The `moov`, when it was small enough to read.
    moov: Option<Moov>,
    mdat: bool,
    moof: bool,
    meta: bool,
    /// The extension that fits the major brand.
    extension: &'static str,
}

fn walk(view: View<'_>) -> Walk {
    let mut walk = Walk {
        ftyp: false,
        valid: 0,
        cut: false,
        open_mdat: None,
        moov_seen: false,
        moov: None,
        mdat: false,
        moof: false,
        meta: false,
        extension: brand_extension(None),
    };
    let mut pos = 0u64;
    // Where a `wide` box directly before the current box starts. QuickTime
    // writes one in front of `mdat`, so the two belong to the same file.
    let mut wide_before = None;
    for _ in 0..MAX_TOP_BOXES {
        let Some(head) = view.head(pos) else { break };
        let kind = &head.kind;
        let known = if pos == 0 {
            STARTS.as_slice()
        } else {
            TOP_LEVEL.as_slice()
        };
        if !known.contains(&kind) {
            break;
        }
        if kind == b"ftyp" {
            // A second `ftyp` is the next file; an oversized one is not ours.
            if pos != 0 || head.size < 16 || head.size > MAX_FTYP {
                break;
            }
            walk.ftyp = true;
            walk.extension = brand_extension(view.bytes(head.body, 0));
        }
        if kind == b"wide" && head.size != 8 {
            break;
        }
        if head.size == 0 {
            if kind == b"mdat" {
                walk.mdat = true;
                walk.open_mdat = Some(head.body);
            }
            break;
        }
        // A size that overflows is past the limit like any other.
        let Some(end) = pos.checked_add(head.size).filter(|end| *end <= view.limit) else {
            walk.cut = matches!(kind, b"moov" | b"mdat" | b"moof");
            break;
        };
        match kind {
            b"moov" => {
                if walk.moov_seen {
                    break;
                }
                if head.size <= MAX_MOOV {
                    let Some(moov) = read_moov(view, head.body, end) else {
                        break;
                    };
                    walk.moov = Some(moov);
                }
                walk.moov_seen = true;
            }
            b"mdat" => {
                let next_file = walk.mdat
                    && !walk.moof
                    && walk.moov.as_ref().is_some_and(|moov| {
                        !moov.fragmented && moov.media_end.is_some_and(|media| media <= pos)
                    });
                if next_file {
                    walk.valid = wide_before.unwrap_or(pos);
                    break;
                }
                walk.mdat = true;
            }
            b"moof" => walk.moof = true,
            b"meta" => walk.meta = true,
            _ => {}
        }
        wide_before = (kind == b"wide").then_some(pos);
        pos = end;
        walk.valid = end;
    }
    walk
}

/// What a `moov` box says.
#[derive(Default)]
struct Moov {
    /// The movie continues in `moof` fragments.
    fragmented: bool,
    /// Where the media the tracks point to ends, counted from the file start.
    media_end: Option<u64>,
    taken: Option<i64>,
    duration_ms: Option<u64>,
    /// Width and height of the first video track.
    video: Option<(u32, u32)>,
    /// Width and height of the first track that has any.
    any_size: Option<(u32, u32)>,
    make: Option<String>,
    model: Option<String>,
}

/// Reads the `moov` between `body` and `end`. `None` when it holds none of
/// the boxes a movie header must have, which means it is not a `moov`.
fn read_moov(view: View<'_>, body: u64, end: u64) -> Option<Moov> {
    let mut moov = Moov::default();
    let mut plausible = false;
    for child in view.kids(body, end) {
        match &child.kind {
            b"mvhd" => {
                plausible = true;
                read_mvhd(view.within(child.end), child.body, &mut moov);
            }
            b"trak" => {
                plausible = true;
                read_trak(view, &child, &mut moov);
            }
            b"mvex" => {
                plausible = true;
                moov.fragmented = true;
            }
            b"cmov" => plausible = true,
            b"udta" => read_udta(view, &child, &mut moov),
            b"meta" => read_meta(view, &child, &mut moov),
            _ => {}
        }
    }
    plausible.then_some(moov)
}

/// Creation time and duration from the movie header.
fn read_mvhd(view: View<'_>, body: u64, moov: &mut Moov) -> Option<()> {
    let [version] = view.bytes(body, 0)?;
    let (created, timescale, duration) = match version {
        0 => (
            u64::from(view.u32(body, 4)?),
            view.u32(body, 12)?,
            Some(view.u32(body, 16)?)
                .filter(|d| *d != u32::MAX)
                .map(u64::from),
        ),
        1 => (
            view.u64(body, 4)?,
            view.u32(body, 20)?,
            Some(view.u64(body, 24)?).filter(|d| *d != u64::MAX),
        ),
        _ => return None,
    };
    // Zero means the writer had no clock. A time before 1970 means the writer
    // did not count from 1904; such a value cannot be trusted either.
    moov.taken = created
        .checked_sub(EPOCH_1904)
        .filter(|_| created != 0)
        .and_then(|unix| i64::try_from(unix).ok());
    moov.duration_ms = duration
        .filter(|d| *d != 0)
        .and_then(|d| u128::from(d).checked_mul(1000))
        .and_then(|ms| ms.checked_div(u128::from(timescale)))
        .and_then(|ms| u64::try_from(ms).ok());
    Some(())
}

/// Picture size and media end of one track.
fn read_trak(view: View<'_>, trak: &Child, moov: &mut Moov) {
    let mut size = None;
    let mut video = false;
    for child in view.kids(trak.body, trak.end) {
        match &child.kind {
            b"tkhd" => size = read_tkhd(view.within(child.end), child.body),
            b"mdia" => {
                for part in view.kids(child.body, child.end) {
                    match &part.kind {
                        b"hdlr" => {
                            video = view.within(part.end).bytes(part.body, 8) == Some(*b"vide");
                        }
                        b"minf" => {
                            if let Some(stbl) = view.find(part.body, part.end, b"stbl") {
                                moov.media_end = moov.media_end.max(media_end(view, &stbl));
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    if video && moov.video.is_none() {
        moov.video = size;
    }
    if moov.any_size.is_none() {
        moov.any_size = size;
    }
}

/// Width and height from a track header, where they are 16.16 fixed point.
/// Sound tracks have zero here and give `None`.
fn read_tkhd(view: View<'_>, body: u64) -> Option<(u32, u32)> {
    let [version] = view.bytes(body, 0)?;
    let (at_width, at_height) = match version {
        0 => (76, 80),
        1 => (88, 92),
        _ => return None,
    };
    let width = view.u32(body, at_width)? >> 16;
    let height = view.u32(body, at_height)? >> 16;
    (width != 0 && height != 0).then_some((width, height))
}

/// Where the media of one track ends, from its sample table: the highest of
/// the first and last chunk offset, plus the size of the last chunk when the
/// last chunk is that highest one.
fn media_end(view: View<'_>, stbl: &Child) -> Option<u64> {
    // (number of chunks, first offset, last offset)
    let mut chunks = None;
    // (first chunk it applies to, samples per chunk) of the last run
    let mut run = None;
    let mut sizes = None;
    for child in view.kids(stbl.body, stbl.end) {
        let inside = view.within(child.end);
        // All three tables start with version, flags and an entry count.
        let count = inside.u32(child.body, 4).filter(|count| *count != 0);
        let last = count.and_then(|count| count.checked_sub(1)).map(u64::from);
        match &child.kind {
            b"stco" => {
                chunks = (|| {
                    let at = last?.checked_mul(4)?.checked_add(8)?;
                    let first = u64::from(inside.u32(child.body, 8)?);
                    Some((count?, first, u64::from(inside.u32(child.body, at)?)))
                })();
            }
            b"co64" => {
                chunks = (|| {
                    let at = last?.checked_mul(8)?.checked_add(8)?;
                    let first = inside.u64(child.body, 8)?;
                    Some((count?, first, inside.u64(child.body, at)?))
                })();
            }
            b"stsc" => {
                run = (|| {
                    let at = last?.checked_mul(12)?.checked_add(8)?;
                    let per_chunk = inside.u32(child.body, at.checked_add(4)?)?;
                    Some((inside.u32(child.body, at)?, per_chunk))
                })();
            }
            b"stsz" => sizes = Some(child),
            _ => {}
        }
    }
    let (count, first, last) = chunks?;
    let mut end = first.max(last);
    if last >= first
        && let Some((from, per_chunk)) = run
        && from <= count
        && let Some(sizes) = sizes
    {
        let size = last_chunk_size(view.within(sizes.end), sizes.body, per_chunk).unwrap_or(0);
        end = end.saturating_add(size);
    }
    Some(end)
}

/// Adds up the sizes of the last `per_chunk` samples in an `stsz` body. With
/// more than [`MAX_CHUNK_SAMPLES`] in the chunk the result is too low, which
/// only makes the completeness check more lenient.
fn last_chunk_size(view: View<'_>, body: u64, per_chunk: u32) -> Option<u64> {
    let uniform = view.u32(body, 4)?;
    let count = view.u32(body, 8)?;
    let samples = per_chunk.min(count).min(MAX_CHUNK_SAMPLES);
    if uniform != 0 {
        return u64::from(uniform).checked_mul(u64::from(samples));
    }
    let mut buf = [0u8; 4096];
    let wanted = usize::try_from(samples).ok()?.checked_mul(4)?;
    let table = buf.get_mut(..wanted)?;
    let skip = u64::from(count.checked_sub(samples)?).checked_mul(4)?;
    view.read(body, skip.checked_add(12)?, table)?;
    let mut total = 0u64;
    for entry in table.chunks_exact(4) {
        let size = u32::from_be_bytes(entry.try_into().ok()?);
        total = total.saturating_add(u64::from(size));
    }
    Some(total)
}

/// Which of the texts this module wants a tag holds.
#[derive(Clone, Copy, PartialEq)]
enum Tag {
    Make,
    Model,
    Other,
}

impl Tag {
    fn of_kind(kind: [u8; 4]) -> Self {
        match kind {
            MAK => Self::Make,
            MOD => Self::Model,
            _ => Self::Other,
        }
    }

    fn of_key(name: &[u8]) -> Self {
        match name {
            b"com.apple.quicktime.make" | b"com.android.manufacturer" => Self::Make,
            b"com.apple.quicktime.model" | b"com.android.model" => Self::Model,
            _ => Self::Other,
        }
    }

    /// Stores `text` where the tag belongs. The first value found stays.
    fn store(self, text: Option<String>, moov: &mut Moov) {
        let slot = match self {
            Self::Make => &mut moov.make,
            Self::Model => &mut moov.model,
            Self::Other => return,
        };
        if slot.is_none() {
            *slot = text;
        }
    }
}

/// Maker and model from user data: QuickTime `©mak`/`©mod` texts, the same
/// types in iTunes style with a `data` box inside, or a `meta` box.
fn read_udta(view: View<'_>, udta: &Child, moov: &mut Moov) {
    for child in view.kids(udta.body, udta.end) {
        if &child.kind == b"meta" {
            read_meta(view, &child, moov);
            continue;
        }
        let tag = Tag::of_kind(child.kind);
        if tag == Tag::Other {
            continue;
        }
        let inside = view.within(child.end);
        let value = if let Some(data) = view.find(child.body, child.end, b"data") {
            data.body
                .checked_add(8)
                .and_then(|from| text(inside, from, data.end))
        } else {
            // QuickTime text: 16-bit length, 16-bit language, the text.
            (|| {
                let len = u64::from(inside.u16(child.body, 0)?);
                let from = child.body.checked_add(4)?;
                text(inside, from, from.checked_add(len)?.min(child.end))
            })()
        };
        tag.store(value, moov);
    }
}

/// Maker and model from a `meta` box: an `ilst` whose items are named either
/// by their own type or by their place in a `keys` box.
fn read_meta(view: View<'_>, meta: &Child, moov: &mut Moov) {
    let inside = view.within(meta.end);
    // ISO files put a version and flags first; QuickTime files do not, and
    // start with the `hdlr` box right away.
    let body = if inside.bytes(meta.body, 4) == Some(*b"hdlr") {
        meta.body
    } else {
        meta.body.saturating_add(4)
    };
    let mut keys = Vec::new();
    if let Some(list) = view.find(body, meta.end, b"keys") {
        let inside = view.within(list.end);
        let count = inside.u32(list.body, 4).unwrap_or(0).min(MAX_KEYS);
        let mut pos = list.body.saturating_add(8);
        for _ in 0..count {
            // Each key: 32-bit size, a namespace, then the name.
            let Some(size) = inside.u32(pos, 0).filter(|size| *size >= 8) else {
                break;
            };
            let mut name = [0u8; MAX_KEY_NAME];
            let tag = usize::try_from(size.saturating_sub(8))
                .ok()
                .and_then(|len| name.get_mut(..len))
                .and_then(|name| inside.read(pos, 8, name).map(|()| Tag::of_key(name)));
            keys.push(tag.unwrap_or(Tag::Other));
            pos = pos.saturating_add(u64::from(size));
        }
    }
    let Some(list) = view.find(body, meta.end, b"ilst") else {
        return;
    };
    for item in view.kids(list.body, list.end) {
        let tag = match Tag::of_kind(item.kind) {
            // Not a type of its own: the 1-based number of a key.
            Tag::Other => u32::from_be_bytes(item.kind)
                .checked_sub(1)
                .and_then(|index| keys.get(usize::try_from(index).ok()?).copied())
                .unwrap_or(Tag::Other),
            tag => tag,
        };
        if tag == Tag::Other {
            continue;
        }
        let value = view
            .find(item.body, item.end, b"data")
            .and_then(|data| text(view.within(data.end), data.body.checked_add(8)?, data.end));
        tag.store(value, moov);
    }
}

/// Reads at most [`MAX_TEXT`] bytes between `from` and `to` as text. Control
/// characters are dropped; an empty result is `None`.
fn text(view: View<'_>, from: u64, to: u64) -> Option<String> {
    let mut buf = [0u8; MAX_TEXT];
    let len = usize::try_from(to.checked_sub(from)?)
        .unwrap_or(MAX_TEXT)
        .min(MAX_TEXT);
    let raw = buf.get_mut(..len)?;
    view.read(from, 0, raw)?;
    let clean: String = String::from_utf8_lossy(raw)
        .chars()
        .filter(|c| !c.is_control() && *c != char::REPLACEMENT_CHARACTER)
        .collect();
    let clean = clean.trim();
    (!clean.is_empty()).then(|| clean.to_owned())
}

/// Joins maker and model as "make model", without saying the maker twice
/// when the model already starts with it.
fn device(make: Option<String>, model: Option<String>) -> Option<String> {
    match (make, model) {
        (Some(make), Some(model)) => {
            if model.to_lowercase().starts_with(&make.to_lowercase()) {
                Some(model)
            } else {
                Some(format!("{make} {model}"))
            }
        }
        (make, model) => make.or(model),
    }
}

#[cfg(test)]
mod tests {
    use ajian_io::MemSource;
    use ajian_model::kind_of_extension;

    use super::*;

    /// The extension the walk picks for a file that starts with `head`.
    fn extension_of(head: &[u8]) -> &'static str {
        let source = MemSource::new(head.to_vec());
        walk(View::new(&source, 0, u64::MAX)).extension
    }

    fn ftyp(major: &[u8; 4]) -> Vec<u8> {
        let mut out = vec![0, 0, 0, 20];
        out.extend_from_slice(b"ftyp");
        out.extend_from_slice(major);
        out.extend_from_slice(&[0, 0, 2, 0]);
        out.extend_from_slice(b"isom");
        out
    }

    #[test]
    fn major_brand_picks_the_extension() {
        for (brand, extension) in [
            (b"isom", "mp4"),
            (b"mp42", "mp4"),
            (b"avc1", "mp4"),
            (b"qt  ", "mov"),
            (b"M4V ", "m4v"),
            (b"M4A ", "m4a"),
            (b"3gp4", "3gp"),
            (b"3g2a", "3gp"),
            (b"heic", "heic"),
            (b"heix", "heic"),
            (b"mif1", "heic"),
        ] {
            assert_eq!(extension_of(&ftyp(brand)), extension, "{brand:?}");
        }
    }

    #[test]
    fn no_ftyp_is_quicktime() {
        assert_eq!(extension_of(b"\0\0\0\x08wide\0\0\0\x08mdat"), "mov");
        assert_eq!(extension_of(b""), "mov");
    }

    #[test]
    fn extension_gives_the_kind() {
        let kind = |brand: &[u8; 4]| kind_of_extension(brand_extension(Some(*brand)));
        assert_eq!(kind(b"heic"), Kind::Photo);
        assert_eq!(kind(b"M4A "), Kind::Audio);
        assert_eq!(kind(b"qt  "), Kind::Video);
        assert_eq!(kind(b"3gp5"), Kind::Video);
    }

    #[test]
    fn device_joins_make_and_model() {
        let s = |text: &str| Some(text.to_owned());
        assert_eq!(device(s("Apple"), s("iPhone 12")), s("Apple iPhone 12"));
        assert_eq!(device(s("Canon"), s("Canon EOS R5")), s("Canon EOS R5"));
        assert_eq!(device(None, s("HERO9")), s("HERO9"));
        assert_eq!(device(s("DJI"), None), s("DJI"));
        assert_eq!(device(None, None), None);
    }
}
