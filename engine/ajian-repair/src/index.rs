//! The index of a recording (`moov`): reading it, cutting it short, and
//! writing it.

use crate::boxes::{Bx, be16, be32, be64, boxes, copy, dig, find, leading, put, put32};
use crate::reader::to_u64;

/// The sizes of a track's samples.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Sizes {
    /// All the same. `written` is what the table says, which old QuickTime
    /// sound tracks set to 1 whatever the size.
    Fixed {
        size: u32,
        written: u32,
        count: u64,
    },
    Each(Vec<u32>),
}

impl Sizes {
    pub(crate) fn count(&self) -> u64 {
        match self {
            Self::Fixed { count, .. } => *count,
            Self::Each(sizes) => to_u64(sizes.len()),
        }
    }

    /// The bytes in samples `from..to`. `None` when they are not all there.
    fn bytes(&self, from: u64, to: u64) -> Option<u64> {
        match self {
            Self::Fixed { size, count, .. } => (to <= *count)
                .then(|| to.checked_sub(from)?.checked_mul(u64::from(*size)))
                .flatten(),
            Self::Each(sizes) => {
                let sizes = sizes.get(usize::try_from(from).ok()?..usize::try_from(to).ok()?)?;
                Some(sizes.iter().map(|&size| u64::from(size)).sum())
            }
        }
    }
}

/// Samples of one track that lie next to each other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Chunk {
    pub(crate) offset: u64,
    pub(crate) samples: u32,
    pub(crate) bytes: u64,
    /// Which of the track's sample descriptions it uses, counted from 1.
    pub(crate) entry: u32,
}

/// The sample table of one track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Table {
    pub(crate) sizes: Sizes,
    pub(crate) chunks: Vec<Chunk>,
    /// How many samples, and how long each is.
    pub(crate) times: Vec<(u32, u32)>,
    /// The version of `ctts` and its entries: how many samples, and how much
    /// later than decoded they are shown.
    pub(crate) delays: Option<(u8, Vec<(u32, u32)>)>,
    /// The samples decoding can start at, counted from 1. `None` when it can
    /// start at all of them.
    pub(crate) sync: Option<Vec<u32>>,
}

impl Table {
    /// Reads the boxes in `stbl`. `unit` is the size of a sample when the
    /// table does not say it.
    fn read(stbl: &[u8], unit: Option<u32>, samples_left: &mut u64) -> Option<Self> {
        let kids = boxes(stbl)?;
        let stsz = find(&kids, b"stsz")?;
        let written = be32(stsz, 4)?;
        let count = be32(stsz, 8)?;
        *samples_left = samples_left.checked_sub(match (written, unit) {
            (1.., _) => 0,
            _ => u64::from(count),
        })?;
        let sizes = if written == 0 {
            let table = entries(stsz, 12, count, 4)?;
            Sizes::Each(table.filter_map(|entry| be32(entry, 0)).collect())
        } else {
            Sizes::Fixed {
                size: if written == 1 {
                    unit.unwrap_or(1)
                } else {
                    written
                },
                written,
                count: u64::from(count),
            }
        };
        let pairs = |body: &[u8]| -> Option<Vec<(u32, u32)>> {
            let mut total = 0u64;
            let mut out = Vec::new();
            for entry in entries(body, 8, be32(body, 4)?, 8)? {
                let (n, value) = (be32(entry, 0)?, be32(entry, 4)?);
                total = total.checked_add(u64::from(n))?;
                if n > 0 {
                    out.push((n, value));
                }
            }
            (total == u64::from(count)).then_some(out)
        };
        let times = pairs(find(&kids, b"stts")?)?;
        let delays = match find(&kids, b"ctts") {
            Some(body) => Some((*body.first()?, pairs(body)?)),
            None => None,
        };
        let sync = match find(&kids, b"stss") {
            Some(body) => {
                let list: Vec<u32> = entries(body, 8, be32(body, 4)?, 4)?
                    .filter_map(|entry| be32(entry, 0))
                    .collect();
                let rising = list.windows(2).all(|pair| pair.first() < pair.last());
                let inside = list.first() != Some(&0) && list.last().is_none_or(|&n| n <= count);
                (rising && inside).then_some(Some(list))?
            }
            None => None,
        };
        let (offsets, width) = match find(&kids, b"stco") {
            Some(body) => (body, 4),
            None => (find(&kids, b"co64")?, 8),
        };
        let stsc = find(&kids, b"stsc")?;
        // Sound without compression costs nothing per sample, but its chunks
        // do.
        *samples_left = samples_left.checked_sub(u64::from(be32(offsets, 4)?))?;
        let descriptions = be32(find(&kids, b"stsd")?, 4)?;
        let mut runs = entries(stsc, 8, be32(stsc, 4)?, 12)?.peekable();
        let (mut per_chunk, mut description) = (0u32, 0u32);
        let mut chunks = Vec::new();
        let mut sample = 0u64;
        for (number, entry) in (1u32..).zip(entries(offsets, 8, be32(offsets, 4)?, width)?) {
            while let Some(run) = runs.peek()
                && be32(run, 0)? <= number
            {
                per_chunk = be32(run, 4)?;
                description = be32(run, 8)?;
                runs.next();
            }
            let offset = if width == 4 {
                u64::from(be32(entry, 0)?)
            } else {
                be64(entry, 0)?
            };
            let to = sample.checked_add(u64::from(per_chunk))?;
            let bytes = sizes.bytes(sample, to)?;
            offset.checked_add(bytes)?;
            if !(1..=descriptions).contains(&description) {
                return None;
            }
            chunks.push(Chunk {
                offset,
                samples: per_chunk,
                bytes,
                entry: description,
            });
            sample = to;
        }
        (sample == u64::from(count)).then_some(Self {
            sizes,
            chunks,
            times,
            delays,
            sync,
        })
    }

    /// The place and size of the first `max` samples.
    pub(crate) fn samples(&self, max: usize) -> Vec<(u64, u64)> {
        let placed = self.placed(max).into_iter();
        placed.map(|(offset, size, _)| (offset, size)).collect()
    }

    /// The same, and which sample description each has, counted from 1.
    pub(crate) fn placed(&self, max: usize) -> Vec<(u64, u64, u32)> {
        let mut out = Vec::new();
        let mut sample = 0u64;
        for chunk in &self.chunks {
            let mut pos = chunk.offset;
            for _ in 0..chunk.samples {
                if out.len() >= max {
                    return out;
                }
                let next = sample.saturating_add(1);
                let size = self.sizes.bytes(sample, next).unwrap_or(0);
                out.push((pos, size, chunk.entry));
                pos = pos.saturating_add(size);
                sample = next;
            }
        }
        out
    }

    /// Drops every sample from the first on that does not lie between
    /// `from` and `to` in the file.
    pub(crate) fn cut(&mut self, from: u64, to: u64) {
        let mut keep = 0u64;
        let mut whole = 0usize;
        for chunk in &mut self.chunks {
            let end = chunk.offset.saturating_add(chunk.bytes);
            if chunk.offset >= from && end <= to {
                keep = keep.saturating_add(u64::from(chunk.samples));
                whole = whole.saturating_add(1);
                continue;
            }
            // The chunk the data ends in keeps its first samples.
            let room = to.saturating_sub(chunk.offset);
            let (mut left, mut bytes) = (0u32, 0u64);
            if chunk.offset < from {
                break;
            } else if let Sizes::Fixed { size, .. } = &self.sizes {
                let fit = room.checked_div(u64::from(*size)).unwrap_or(0);
                left = u32::try_from(fit).map_or(chunk.samples, |fit| fit.min(chunk.samples));
                bytes = u64::from(left).saturating_mul(u64::from(*size));
            } else {
                while left < chunk.samples {
                    let sample = keep.saturating_add(u64::from(left));
                    let size = self.sizes.bytes(sample, sample.saturating_add(1));
                    let more = bytes.saturating_add(size.unwrap_or(u64::MAX));
                    if more > room {
                        break;
                    }
                    bytes = more;
                    left = left.saturating_add(1);
                }
            }
            if left > 0 {
                chunk.samples = left;
                chunk.bytes = bytes;
                keep = keep.saturating_add(u64::from(left));
                whole = whole.saturating_add(1);
            }
            break;
        }
        self.chunks.truncate(whole);
        match &mut self.sizes {
            Sizes::Fixed { count, .. } => *count = keep.min(*count),
            Sizes::Each(sizes) => sizes.truncate(usize::try_from(keep).unwrap_or(usize::MAX)),
        }
        cut_pairs(&mut self.times, keep);
        if let Some((_, delays)) = &mut self.delays {
            cut_pairs(delays, keep);
        }
        if let Some(sync) = &mut self.sync {
            sync.retain(|&n| u64::from(n) <= keep);
        }
    }

    /// How long the samples last, in the track's time scale.
    pub(crate) fn duration(&self) -> u64 {
        self.times.iter().fold(0u64, |total, &(n, each)| {
            total.saturating_add(u64::from(n).saturating_mul(u64::from(each)))
        })
    }

    /// When the last sample to be shown has been shown, in the track's time
    /// scale. Later than [`Table::duration`] when samples are shown later
    /// than they are decoded.
    pub(crate) fn shown_until(&self) -> u64 {
        let Some((_, delays)) = &self.delays else {
            return self.duration();
        };
        let mut delays = delays.iter().copied();
        let (mut same, mut delay) = (0u32, 0u32);
        let (mut decoded, mut until) = (0i64, 0i64);
        for &(count, each) in &self.times {
            let mut left = count;
            while left > 0 {
                if same == 0 {
                    let Some(next) = delays.next() else {
                        return u64::try_from(until).unwrap_or(0);
                    };
                    (same, delay) = next;
                    continue;
                }
                let step = same.min(left);
                let length = i64::from(step).saturating_mul(i64::from(each));
                decoded = decoded.saturating_add(length);
                // Written as signed in version 1, and by some in version 0.
                let later = i64::from(delay.cast_signed());
                until = until.max(decoded.saturating_add(later));
                same = same.saturating_sub(step);
                left = left.saturating_sub(step);
            }
        }
        u64::try_from(until).unwrap_or(0)
    }

    pub(crate) fn bytes(&self) -> u64 {
        self.chunks
            .iter()
            .fold(0u64, |total, chunk| total.saturating_add(chunk.bytes))
    }

    /// Appends the boxes of this table; `stsd` is copied as it is.
    fn write(&self, out: &mut Vec<u8>, stsd: &[u8]) -> Option<()> {
        let pairs = |out: &mut Vec<u8>, kind, version: u8, list: &[(u32, u32)]| {
            put(out, kind, |out| {
                out.extend_from_slice(&[version, 0, 0, 0]);
                put32(out, u32::try_from(list.len()).ok()?);
                for &(n, value) in list {
                    put32(out, n);
                    put32(out, value);
                }
                Some(())
            })
        };
        let list = |out: &mut Vec<u8>, kind, list: &[u32]| {
            put(out, kind, |out| {
                put32(out, 0);
                put32(out, u32::try_from(list.len()).ok()?);
                list.iter().for_each(|&value| put32(out, value));
                Some(())
            })
        };
        copy(
            out,
            &Bx {
                kind: *b"stsd",
                body: stsd,
            },
        )?;
        pairs(out, b"stts", 0, &self.times)?;
        if let Some((version, delays)) = &self.delays {
            pairs(out, b"ctts", *version, delays)?;
        }
        if let Some(sync) = &self.sync {
            list(out, b"stss", sync)?;
        }
        put(out, b"stsc", |out| {
            let mut runs: Vec<(u32, u32, u32)> = Vec::new();
            for (number, chunk) in (1u32..).zip(&self.chunks) {
                let last = runs.last();
                if last.is_none_or(|last| (last.1, last.2) != (chunk.samples, chunk.entry)) {
                    runs.push((number, chunk.samples, chunk.entry));
                }
            }
            put32(out, 0);
            put32(out, u32::try_from(runs.len()).ok()?);
            for (first, samples, entry) in runs {
                put32(out, first);
                put32(out, samples);
                put32(out, entry);
            }
            Some(())
        })?;
        put(out, b"stsz", |out| {
            put32(out, 0);
            let written = match &self.sizes {
                Sizes::Fixed { written, .. } => *written,
                Sizes::Each(_) => 0,
            };
            put32(out, written);
            put32(out, u32::try_from(self.sizes.count()).ok()?);
            if let Sizes::Each(sizes) = &self.sizes {
                sizes.iter().for_each(|&size| put32(out, size));
            }
            Some(())
        })?;
        let offsets: Result<Vec<u32>, _> = self
            .chunks
            .iter()
            .map(|chunk| u32::try_from(chunk.offset))
            .collect();
        match offsets {
            Ok(offsets) => list(out, b"stco", &offsets),
            Err(_) => put(out, b"co64", |out| {
                put32(out, 0);
                put32(out, u32::try_from(self.chunks.len()).ok()?);
                for chunk in &self.chunks {
                    out.extend_from_slice(&chunk.offset.to_be_bytes());
                }
                Some(())
            }),
        }
    }
}

/// `count` entries of `width` bytes in `body`, from `at` on.
fn entries(
    body: &[u8],
    at: usize,
    count: u32,
    width: usize,
) -> Option<impl Iterator<Item = &[u8]>> {
    let len = usize::try_from(count).ok()?.checked_mul(width)?;
    Some(body.get(at..at.checked_add(len)?)?.chunks_exact(width))
}

/// Cuts a run-length list down to `keep` samples.
fn cut_pairs(list: &mut Vec<(u32, u32)>, keep: u64) {
    let mut left = keep;
    list.retain_mut(|(n, _)| {
        let take = u64::from(*n).min(left);
        left = left.saturating_sub(take);
        *n = u32::try_from(take).unwrap_or(*n);
        take > 0
    });
}

/// A stretch of an edit list: how long it is in the movie's time scale,
/// where it starts in the media (`None` for silence or an empty picture),
/// and its speed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Edit {
    pub(crate) duration: u64,
    pub(crate) start: Option<u64>,
    pub(crate) rate: u32,
}

/// One track.
#[derive(Debug, Clone)]
pub(crate) struct Track {
    /// The body of the track's `trak` box, which new tracks are made from.
    pub(crate) template: Vec<u8>,
    /// `vide`, `soun` or another type.
    pub(crate) handler: [u8; 4],
    pub(crate) timescale: u32,
    pub(crate) edits: Vec<Edit>,
    pub(crate) table: Table,
}

impl Track {
    fn read(template: &[u8], samples_left: &mut u64) -> Option<Self> {
        dig(template, &[b"tkhd"])?;
        let mdia = dig(template, &[b"mdia"])?;
        let kids = boxes(mdia)?;
        let mdhd = find(&kids, b"mdhd")?;
        let timescale = be32(mdhd, if mdhd.first()? == &1 { 20 } else { 12 })?;
        let handler = find(&kids, b"hdlr")?.get(8..12)?.try_into().ok()?;
        let stbl = dig(mdia, &[b"minf", b"stbl"])?;
        let entry = first_entry(stbl)?;
        let table = Table::read(stbl, pcm_frame(&entry), samples_left)?;
        Some(Self {
            template: template.to_vec(),
            handler,
            timescale: Some(timescale).filter(|&scale| scale > 0)?,
            edits: read_edits(template).unwrap_or_default(),
            table,
        })
    }

    /// The type and body of every sample description.
    pub(crate) fn descriptions(&self) -> Vec<Bx<'_>> {
        dig(&self.template, &[b"mdia", b"minf", b"stbl", b"stsd"])
            .and_then(|stsd| stsd.get(8..))
            .map(leading)
            .unwrap_or_default()
    }

    /// Whether all chunks use the first sample description.
    pub(crate) fn one_description(&self) -> bool {
        self.table.chunks.iter().all(|chunk| chunk.entry == 1)
    }

    /// Whether the sample table holds boxes that are not written again, such
    /// as sample groups and dependencies.
    pub(crate) fn has_details(&self) -> bool {
        let stbl = dig(&self.template, &[b"mdia", b"minf", b"stbl"]);
        stbl.map(leading).unwrap_or_default().iter().any(|kid| {
            !matches!(
                &kid.kind,
                b"stsd"
                    | b"stts"
                    | b"ctts"
                    | b"stss"
                    | b"stsc"
                    | b"stsz"
                    | b"stco"
                    | b"co64"
                    | b"free"
                    | b"skip"
            )
        })
    }

    /// The type and body of the first sample description.
    pub(crate) fn entry(&self) -> Option<Bx<'_>> {
        first_entry(dig(&self.template, &[b"mdia", b"minf", b"stbl"])?)
    }

    /// How long the track is shown, in units of `movie` a second.
    fn shown(&self, movie: u32) -> u64 {
        if self.edits.is_empty() {
            rescale(self.table.duration(), self.timescale, movie)
        } else {
            self.edits
                .iter()
                .fold(0u64, |total, edit| total.saturating_add(edit.duration))
        }
    }
}

fn first_entry(stbl: &[u8]) -> Option<Bx<'_>> {
    leading(dig(stbl, &[b"stsd"])?.get(8..)?).first().copied()
}

/// `value` counted in units of `from` a second, in units of `to` a second.
pub(crate) fn rescale(value: u64, from: u32, to: u32) -> u64 {
    let product = u128::from(value).saturating_mul(u128::from(to));
    u64::try_from(product.checked_div(u128::from(from)).unwrap_or(0)).unwrap_or(u64::MAX)
}

/// How many bytes one moment of uncompressed sound takes over all channels,
/// when the sample entry describes uncompressed sound.
pub(crate) fn pcm_frame(entry: &Bx<'_>) -> Option<u32> {
    let width = match &entry.kind {
        b"sowt" | b"twos" | b"lpcm" | b"ipcm" | b"NONE" => None,
        b"raw " | b"ulaw" | b"alaw" => Some(1),
        b"in24" => Some(3),
        b"in32" | b"fl32" | b"fpcm" => Some(4),
        b"fl64" => Some(8),
        _ => return None,
    };
    let channels = u32::from(be16(entry.body, 16)?);
    let bits = u32::from(be16(entry.body, 18)?);
    let simple = channels.checked_mul(width.unwrap_or(bits.div_ceil(8)));
    match be16(entry.body, 8)? {
        1 => be32(entry.body, 36).filter(|&frame| frame > 0).or(simple),
        2 => be32(entry.body, 56),
        _ => simple,
    }
    .filter(|frame| (1..=4096).contains(frame))
}

fn read_edits(template: &[u8]) -> Option<Vec<Edit>> {
    let elst = dig(template, &[b"edts", b"elst"])?;
    let wide = *elst.first()? == 1;
    entries(elst, 8, be32(elst, 4)?, if wide { 20 } else { 12 })?
        .map(|entry| {
            let (duration, start, rate) = if wide {
                (be64(entry, 0)?, be64(entry, 8)?, be32(entry, 16)?)
            } else {
                let start = be32(entry, 4)?;
                let start = if start == u32::MAX {
                    u64::MAX
                } else {
                    u64::from(start)
                };
                (u64::from(be32(entry, 0)?), start, be32(entry, 8)?)
            };
            Some(Edit {
                duration,
                start: Some(start).filter(|&start| start < u64::MAX >> 1),
                rate,
            })
        })
        .collect()
}

/// A whole index.
#[derive(Debug, Clone)]
pub(crate) struct Movie {
    /// The body of the `moov` box it was read from.
    template: Vec<u8>,
    pub(crate) timescale: u32,
    pub(crate) tracks: Vec<Track>,
}

/// Why an index could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unread {
    /// The media is described in pieces (`moof`), not in `moov`.
    Fragmented,
    /// It is damaged or cut off.
    Damaged,
}

impl Movie {
    /// Reads the body of a `moov` box with at most `max_samples` samples.
    pub(crate) fn read(body: Vec<u8>, max_samples: u64) -> Result<Self, Unread> {
        let kids = boxes(&body).ok_or(Unread::Damaged)?;
        if find(&kids, b"mvex").is_some() {
            return Err(Unread::Fragmented);
        }
        let mvhd = find(&kids, b"mvhd").ok_or(Unread::Damaged)?;
        let at = if mvhd.first() == Some(&1) { 20 } else { 12 };
        let timescale = be32(mvhd, at)
            .filter(|&scale| scale > 0)
            .ok_or(Unread::Damaged)?;
        let mut left = max_samples;
        let tracks: Option<Vec<Track>> = kids
            .iter()
            .filter(|kid| &kid.kind == b"trak")
            .map(|kid| Track::read(kid.body, &mut left))
            .collect();
        let tracks = tracks
            .filter(|tracks| !tracks.is_empty())
            .ok_or(Unread::Damaged)?;
        Ok(Self {
            template: body,
            timescale,
            tracks,
        })
    }

    /// How long the movie is, in its own time scale.
    pub(crate) fn duration(&self) -> u64 {
        let shown = self.tracks.iter().map(|track| track.shown(self.timescale));
        shown.max().unwrap_or(0)
    }

    /// The `moov` box. With `whole`, everything the template says about the
    /// recording is kept; without it, only what describes the technology,
    /// because the template is from another recording.
    pub(crate) fn write(&self, whole: bool) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        put(&mut out, b"moov", |out| {
            let mut tracks = self.tracks.iter();
            for kid in boxes(&self.template)? {
                match &kid.kind {
                    b"mvhd" => {
                        put(out, b"mvhd", |out| {
                            times(out, kid.body, 4, None, self.duration(), whole)
                        })?;
                    }
                    b"trak" if whole => self.write_track(out, tracks.next()?, whole)?,
                    b"trak" => {}
                    _ if whole => copy(out, &kid)?,
                    _ => {}
                }
            }
            tracks.try_for_each(|track| self.write_track(out, track, whole))
        })?;
        Some(out)
    }

    fn write_track(&self, out: &mut Vec<u8>, track: &Track, whole: bool) -> Option<()> {
        put(out, b"trak", |out| {
            for kid in boxes(&track.template)? {
                match &kid.kind {
                    b"tkhd" => {
                        put(out, b"tkhd", |out| {
                            let shown = track.shown(self.timescale);
                            times(out, kid.body, 8, None, shown, whole)
                        })?;
                        write_edits(out, &track.edits)?;
                    }
                    b"edts" => {}
                    b"mdia" => put(out, b"mdia", |out| write_media(out, kid.body, track, whole))?,
                    _ if whole => copy(out, &kid)?,
                    _ => {}
                }
            }
            Some(())
        })
    }
}

fn write_edits(out: &mut Vec<u8>, edits: &[Edit]) -> Option<()> {
    if edits.is_empty() {
        return Some(());
    }
    put(out, b"edts", |out| {
        put(out, b"elst", |out| {
            out.extend_from_slice(&[1, 0, 0, 0]);
            put32(out, u32::try_from(edits.len()).ok()?);
            for edit in edits {
                out.extend_from_slice(&edit.duration.to_be_bytes());
                out.extend_from_slice(&edit.start.unwrap_or(u64::MAX).to_be_bytes());
                put32(out, edit.rate);
            }
            Some(())
        })
    })
}

fn write_media(out: &mut Vec<u8>, mdia: &[u8], track: &Track, whole: bool) -> Option<()> {
    for kid in boxes(mdia)? {
        match &kid.kind {
            b"mdhd" => put(out, b"mdhd", |out| {
                let duration = track.table.duration();
                times(out, kid.body, 4, Some(track.timescale), duration, whole)
            })?,
            b"minf" => put(out, b"minf", |out| {
                for kid in boxes(kid.body)? {
                    if &kid.kind == b"stbl" {
                        let stsd = dig(kid.body, &[b"stsd"])?;
                        put(out, b"stbl", |out| track.table.write(out, stsd))?;
                    } else {
                        copy(out, &kid)?;
                    }
                }
                Some(())
            })?,
            _ => copy(out, &kid)?,
        }
    }
    Some(())
}

/// Appends the body of `mvhd`, `tkhd` or `mdhd` with a new duration. Between
/// the two dates and the duration are `middle` bytes, which start with the
/// time scale in the first and the last. Dates are kept only when `dated`.
fn times(
    out: &mut Vec<u8>,
    body: &[u8],
    middle: usize,
    timescale: Option<u32>,
    duration: u64,
    dated: bool,
) -> Option<()> {
    let wide = *body.first()? == 1;
    let flags = body.get(1..4)?;
    let field = |at: usize| {
        if wide {
            be64(body, at)
        } else {
            be32(body, at).map(u64::from)
        }
    };
    let width = if wide { 8usize } else { 4 };
    let created = field(4)?;
    let changed = field(width.checked_add(4)?)?;
    let at = width.checked_mul(2)?.checked_add(4)?;
    let after = at.checked_add(middle)?;
    let rest = body.get(after.checked_add(width)?..)?;
    let new_wide = wide || u32::try_from(duration).is_err();
    out.push(u8::from(new_wide));
    out.extend_from_slice(flags);
    let number = |out: &mut Vec<u8>, value: u64| {
        if new_wide {
            out.extend_from_slice(&value.to_be_bytes());
        } else {
            put32(out, u32::try_from(value).ok()?);
        }
        Some(())
    };
    number(out, if dated { created } else { 0 })?;
    number(out, if dated { changed } else { 0 })?;
    match timescale {
        Some(timescale) => put32(out, timescale),
        None => out.extend_from_slice(body.get(at..after)?),
    }
    number(out, duration)?;
    out.extend_from_slice(rest);
    Some(())
}

/// The most common duration, how many samples have it, and how many samples
/// there are.
pub(crate) fn common_time(times: &[(u32, u32)]) -> (u32, u64, u64) {
    let mut sorted: Vec<(u32, u64)> = times.iter().map(|&(n, t)| (t, u64::from(n))).collect();
    sorted.sort_unstable();
    let mut best = (0, 0);
    let mut total = 0u64;
    for group in sorted.chunk_by(|a, b| a.0 == b.0) {
        let count = group
            .iter()
            .fold(0u64, |sum, entry| sum.saturating_add(entry.1));
        total = total.saturating_add(count);
        if let Some(first) = group.first()
            && count > best.1
        {
            best = (first.0, count);
        }
    }
    (best.0, best.1, total)
}
