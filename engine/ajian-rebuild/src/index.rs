//! The index of an MP4 or QuickTime file (`moov`), read from memory.
//!
//! Only what the rebuild needs is taken from it: where every chunk of media
//! lies in the file, and where each video sample starts when the video is
//! H.264 or H.265, whose samples are length-prefixed NAL units that can be
//! checked on disk. The whole box tree must be sound and every chunk must
//! lie inside `mdat`; a `moov` put together from wrong pieces fails here.

/// How many boxes one container may hold.
const MAX_KIDS: usize = 4096;

/// A box read from memory.
pub(crate) struct Bx<'a> {
    pub(crate) kind: [u8; 4],
    pub(crate) body: &'a [u8],
}

/// A big-endian `u32` at `at`.
pub(crate) fn be32(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes(bytes.try_into().ok()?))
}

/// A big-endian `u64` at `at`.
pub(crate) fn be64(data: &[u8], at: usize) -> Option<u64> {
    let bytes = data.get(at..at.checked_add(8)?)?;
    Some(u64::from_be_bytes(bytes.try_into().ok()?))
}

/// The boxes that fill `data` exactly. `None` when a box does not fit, or
/// when something other than a short run of zeros (QuickTime ends some
/// containers with a zero word) is left over.
pub(crate) fn boxes(data: &[u8]) -> Option<Vec<Bx<'_>>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some(rest) = data.get(pos..).filter(|rest| !rest.is_empty()) {
        if rest.len() < 8 {
            return rest.iter().all(|&b| b == 0).then_some(out);
        }
        if out.len() >= MAX_KIDS {
            return None;
        }
        let kind: [u8; 4] = rest.get(4..8)?.try_into().ok()?;
        let (header, size) = match be32(rest, 0)? {
            0 => (8, rest.len()),
            1 => (16, usize::try_from(be64(rest, 8)?).ok()?),
            size => (8, usize::try_from(size).ok()?),
        };
        if size < header {
            return None;
        }
        out.push(Bx {
            kind,
            body: rest.get(header..size)?,
        });
        pos = pos.checked_add(size)?;
    }
    Some(out)
}

/// The body of the first box of type `kind`.
fn find<'a>(kids: &[Bx<'a>], kind: &[u8; 4]) -> Option<&'a [u8]> {
    kids.iter()
        .find(|kid| &kid.kind == kind)
        .map(|kid| kid.body)
}

/// How the NAL units of a video track are framed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Nal {
    /// H.265, whose NAL header is two bytes; otherwise H.264 with one.
    pub(crate) hevc: bool,
    /// Bytes in the length before each NAL unit: 1, 2 or 4.
    pub(crate) len_size: u8,
}

impl Nal {
    /// Bytes in the NAL header.
    pub(crate) fn header_len(self) -> u64 {
        if self.hevc { 2 } else { 1 }
    }

    /// Whether `header` can start a NAL unit in an MP4 sample.
    pub(crate) fn header_ok(self, header: &[u8]) -> bool {
        match (self.hevc, header) {
            // forbidden_zero_bit clear, nal_unit_type 1 to 23.
            (false, [b, ..]) => b & 0x80 == 0 && (1..=23).contains(&(b & 0x1F)),
            // forbidden_zero_bit clear, nal_unit_type 0 to 40,
            // nuh_temporal_id_plus1 not zero.
            (true, [b0, b1, ..]) => b0 & 0x80 == 0 && (b0 >> 1) <= 40 && b1 & 0x07 != 0,
            _ => false,
        }
    }
}

/// Where one video sample starts in the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Start {
    pub(crate) offset: u64,
    pub(crate) size: u64,
    pub(crate) nal: Nal,
}

/// What the index says about the media.
#[derive(Debug, Default)]
pub(crate) struct Index {
    /// Video samples that can be checked, by offset.
    pub(crate) starts: Vec<Start>,
    /// Where the last chunk of any track ends.
    pub(crate) media_end: u64,
    /// Where every chunk of every track lies: start and end.
    chunks: Vec<(u64, u64)>,
}

/// Reads the body of a `moov` box. `media` is where `mdat` holds media in
/// the file; every chunk must lie inside it. At most `max_samples` samples
/// are accepted over all tracks.
pub(crate) fn read_moov(body: &[u8], media: (u64, u64), max_samples: u64) -> Option<Index> {
    let kids = boxes(body)?;
    find(&kids, b"mvhd")?;
    // User data holds boxes too; their sizes must add up like any others.
    if let Some(udta) = find(&kids, b"udta") {
        boxes(udta)?;
    }
    let mut index = Index::default();
    let mut samples_left = max_samples;
    let mut tracks = 0usize;
    for trak in kids.iter().filter(|kid| &kid.kind == b"trak") {
        read_trak(trak.body, media, &mut samples_left, max_samples, &mut index)?;
        tracks = tracks.saturating_add(1);
    }
    if tracks == 0 {
        return None;
    }
    // No two chunks share a byte: real files never do, and an index put
    // together from wrong pieces almost always does.
    index.chunks.sort_unstable();
    if index
        .chunks
        .windows(2)
        .any(|pair| matches!(pair, [a, b] if b.0 < a.1))
    {
        return None;
    }
    index.starts.sort_unstable_by_key(|start| start.offset);
    Some(index)
}

/// Adds the chunks and samples of one track to `index`.
fn read_trak(
    body: &[u8],
    media: (u64, u64),
    samples_left: &mut u64,
    max_samples: u64,
    index: &mut Index,
) -> Option<()> {
    let mdia = boxes(find(&boxes(body)?, b"mdia")?)?;
    let minf = boxes(find(&mdia, b"minf")?)?;
    let stbl = boxes(find(&minf, b"stbl")?)?;
    let nal = find(&stbl, b"stsd").and_then(nal_framing);
    let sizes = Sizes::read(find(&stbl, b"stsz")?)?;
    let stsc = find(&stbl, b"stsc")?;
    let stsc_count = usize::try_from(be32(stsc, 4)?).ok()?;
    let stsc_entries = stsc.get(8..)?;
    if stsc_entries.len() < stsc_count.checked_mul(12)? {
        return None;
    }
    let offsets = Offsets::read(&stbl)?;
    let max_chunks = usize::try_from(max_samples).unwrap_or(usize::MAX);
    if sizes.count > *samples_left
        || !counts_add_up(find(&stbl, b"stts"), 8, sizes.count, false)
        || !counts_add_up(find(&stbl, b"ctts"), 8, sizes.count, true)
        || !sync_samples_ok(find(&stbl, b"stss"), sizes.count)
    {
        return None;
    }
    *samples_left = samples_left.saturating_sub(sizes.count);

    let mut sample = 0u64;
    let mut entry = 0usize;
    for chunk in 0..offsets.count {
        // The stsc entry for this chunk: the last whose first chunk (counted
        // from 1) is at or before it.
        let number = u64::try_from(chunk).ok()?.checked_add(1)?;
        while entry.checked_add(1).is_some_and(|next| next < stsc_count)
            && u64::from(be32(stsc_entries, entry.checked_add(1)?.checked_mul(12)?)?) <= number
        {
            entry = entry.checked_add(1)?;
        }
        let first = u64::from(be32(stsc_entries, entry.checked_mul(12)?)?);
        if first == 0 || first > number {
            return None;
        }
        let per_chunk = u64::from(be32(stsc_entries, entry.checked_mul(12)?.checked_add(4)?)?);
        let mut pos = offsets.get(chunk)?;
        if pos < media.0 {
            return None;
        }
        for _ in 0..per_chunk {
            let size = sizes.get(sample)?;
            if let Some(nal) = nal {
                index.starts.push(Start {
                    offset: pos,
                    size,
                    nal,
                });
            }
            pos = pos.checked_add(size)?;
            sample = sample.checked_add(1)?;
        }
        if pos > media.1 || index.chunks.len() >= max_chunks {
            return None;
        }
        index.chunks.push((offsets.get(chunk)?, pos));
        index.media_end = index.media_end.max(pos);
    }
    (sample == sizes.count).then_some(())
}

/// Whether a table of (count, value) entries (`stts`, `ctts`) counts
/// exactly `samples` samples. A missing table is fine when it is `optional`.
fn counts_add_up(table: Option<&[u8]>, entry: usize, samples: u64, optional: bool) -> bool {
    let Some(table) = table else {
        return optional;
    };
    let Some(count) = be32(table, 4).and_then(|c| usize::try_from(c).ok()) else {
        return false;
    };
    let mut total = 0u64;
    for i in 0..count {
        let at = i.checked_mul(entry).and_then(|at| at.checked_add(8));
        match at.and_then(|at| be32(table, at)) {
            Some(n) => total = total.saturating_add(u64::from(n)),
            None => return false,
        }
        if total > samples {
            return false;
        }
    }
    total == samples
}

/// Whether the sync sample table (`stss`), when there is one, lists sample
/// numbers in order and inside the track.
fn sync_samples_ok(table: Option<&[u8]>, samples: u64) -> bool {
    let Some(table) = table else {
        return true;
    };
    let Some(count) = be32(table, 4).and_then(|c| usize::try_from(c).ok()) else {
        return false;
    };
    let mut last = 0u64;
    for i in 0..count {
        let at = i.checked_mul(4).and_then(|at| at.checked_add(8));
        let Some(number) = at.and_then(|at| be32(table, at)).map(u64::from) else {
            return false;
        };
        if number <= last || number > samples {
            return false;
        }
        last = number;
    }
    true
}

/// The sample sizes of a track (`stsz`).
struct Sizes<'a> {
    fixed: u32,
    count: u64,
    table: &'a [u8],
}

impl<'a> Sizes<'a> {
    fn read(stsz: &'a [u8]) -> Option<Self> {
        let fixed = be32(stsz, 4)?;
        let count = be32(stsz, 8)?;
        let table = stsz.get(12..)?;
        if fixed == 0 && u64::try_from(table.len()).ok()? < u64::from(count).checked_mul(4)? {
            return None;
        }
        Some(Self {
            fixed,
            count: u64::from(count),
            table,
        })
    }

    fn get(&self, sample: u64) -> Option<u64> {
        if sample >= self.count {
            return None;
        }
        if self.fixed != 0 {
            return Some(u64::from(self.fixed));
        }
        let at = usize::try_from(sample).ok()?.checked_mul(4)?;
        be32(self.table, at).map(u64::from)
    }
}

/// The chunk offsets of a track (`stco` or `co64`).
struct Offsets<'a> {
    wide: bool,
    count: usize,
    table: &'a [u8],
}

impl<'a> Offsets<'a> {
    fn read(stbl: &[Bx<'a>]) -> Option<Self> {
        let (body, wide) = match find(stbl, b"stco") {
            Some(body) => (body, false),
            None => (find(stbl, b"co64")?, true),
        };
        let count = usize::try_from(be32(body, 4)?).ok()?;
        let table = body.get(8..)?;
        let width = if wide { 8 } else { 4 };
        if table.len() < count.checked_mul(width)? {
            return None;
        }
        Some(Self { wide, count, table })
    }

    fn get(&self, chunk: usize) -> Option<u64> {
        if self.wide {
            be64(self.table, chunk.checked_mul(8)?)
        } else {
            be32(self.table, chunk.checked_mul(4)?).map(u64::from)
        }
    }
}

/// How the samples of a track are framed, when the first sample
/// description is H.264 or H.265.
fn nal_framing(stsd: &[u8]) -> Option<Nal> {
    // Version and flags, entry count, then the first entry as a box.
    let entry = boxes(stsd.get(8..)?)?.into_iter().next()?;
    let hevc = match &entry.kind {
        b"avc1" | b"avc3" => false,
        b"hvc1" | b"hev1" => true,
        _ => return None,
    };
    // A visual sample entry has 78 bytes of fields before its boxes. The
    // boxes after the configuration do not matter, so only those that are
    // sound are looked at.
    let mut rest = entry.body.get(78..)?;
    let config = loop {
        let size = usize::try_from(be32(rest, 0)?).ok()?;
        let kind = rest.get(4..8)?;
        let body = rest.get(8..size)?;
        if kind == b"avcC" || kind == b"hvcC" {
            break body;
        }
        rest = rest.get(size..)?;
    };
    let at = if hevc { 21 } else { 4 };
    let len_size = (config.get(at)? & 0x03).checked_add(1)?;
    (len_size != 3).then_some(Nal { hevc, len_size })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boxes_must_fill_their_container() {
        let data = [0, 0, 0, 8, b'f', b'r', b'e', b'e', 0, 0, 0, 0];
        assert_eq!(boxes(&data).unwrap().len(), 1);
        let data = [0, 0, 0, 9, b'f', b'r', b'e', b'e'];
        assert!(boxes(&data).is_none());
        let data = [0, 0, 0, 8, b'f', b'r', b'e', b'e', 1, 0, 0];
        assert!(boxes(&data).is_none());
        let data = [0, 0, 0, 4, b'f', b'r', b'e', b'e'];
        assert!(boxes(&data).is_none());
    }

    #[test]
    fn nal_headers() {
        let avc = Nal {
            hevc: false,
            len_size: 4,
        };
        assert!(avc.header_ok(&[0x65]));
        assert!(avc.header_ok(&[0x41]));
        assert!(!avc.header_ok(&[0x80 | 0x05]));
        assert!(!avc.header_ok(&[0x00]));
        assert!(!avc.header_ok(&[0x1F]));
        let hevc = Nal {
            hevc: true,
            len_size: 4,
        };
        assert!(hevc.header_ok(&[0x26, 0x01]));
        assert!(!hevc.header_ok(&[0x26, 0x00]));
        assert!(!hevc.header_ok(&[0x60, 0x01]));
    }
}
