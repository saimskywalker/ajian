//! Telling where a video frame ends: H.264 and H.265 NAL units, each after
//! its length, put together into the pictures an MP4 sample holds.

use crate::bits::unescape;
use crate::boxes::{be16, leading};
use crate::reader::{Reader, to_u64};
use crate::{Error, h264, h265};

/// How much of a NAL unit is read for its header fields.
const HEAD: usize = 1024;
/// How many NAL units one picture may have.
const MAX_UNITS: usize = 2048;
/// The longest NAL unit before a picture that is taken although the reference
/// has none like it. In other data the length is random, and following it
/// costs much reading.
const MAX_BEFORE: u64 = 64 << 10;
/// How many NAL units may come before a picture that is read with its own
/// parameter sets.
const MAX_SETS: usize = 32;

/// Where a picture stands in the display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Order {
    /// The low bits of its number.
    Low { value: u32, bits: u32 },
    /// Pictures are shown in the order they are stored.
    AsStored,
    /// Not known.
    Unknown,
}

/// What a slice says about its picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Picture {
    /// The first block of the slice; 0 for the first slice of a picture.
    pub(crate) address: u32,
    /// Decoding can start here.
    pub(crate) sync: bool,
    /// The display order starts again with this picture.
    pub(crate) restarts_before: bool,
    /// The display order starts again after this picture.
    pub(crate) restarts_after: bool,
    pub(crate) order: Order,
    /// H.264's frame number and how many bits it has.
    pub(crate) frame_num: Option<(u32, u32)>,
    /// The display order of later pictures counts from this one.
    pub(crate) reference: bool,
    /// Interlaced video stored as fields: whether this is the bottom one.
    pub(crate) field: Option<bool>,
}

/// The parameter sets of one of the two codecs.
#[derive(Debug, Clone)]
enum Sets {
    Avc(h264::Sets),
    Hevc(h265::Sets),
}

/// Picture parameter sets found in the recording itself.
#[derive(Debug, Clone)]
enum NewPps {
    Avc(h264::Pps),
    Hevc(h265::Pps),
}

/// What a NAL unit does to the picture before it.
#[derive(Debug)]
enum Unit {
    /// Belongs to the picture that follows.
    Before,
    /// Belongs to the picture before it.
    After,
    Slice(Picture),
}

/// One video sample.
#[derive(Debug, Clone)]
pub(crate) struct Sample {
    pub(crate) size: u64,
    pub(crate) picture: Picture,
    /// The first block of every slice.
    pub(crate) addresses: Vec<u32>,
    /// Whether it carries parameter sets that are byte for byte the
    /// reference's, both kinds, and no others.
    pub(crate) confirms: bool,
    pps: Vec<NewPps>,
}

/// How the parameter sets in a sample compare with the reference's.
#[derive(Default)]
struct Equal {
    sps: bool,
    pps: bool,
    differs: bool,
}

/// What is at a place in the media.
#[derive(Debug)]
pub(crate) enum Found {
    /// A whole sample.
    Sample(Box<Sample>),
    /// The start of a sample whose lengths run past the end of the data.
    Cut,
    Nothing,
}

/// Pictures in the recording that come with their own parameter sets and
/// contradict the reference.
#[derive(Debug, Clone)]
pub(crate) struct Conflict {
    /// How the first of them differs.
    pub(crate) why: String,
    pub(crate) pictures: usize,
    /// Where the last one is.
    last: u64,
}

/// How the video of a recording is written.
#[derive(Debug, Clone)]
pub(crate) struct Video {
    sets: Sets,
    /// The parameter sets as they are written, header included.
    raw: Vec<Vec<u8>>,
    len_size: usize,
    /// NAL unit types that occur. Empty while they are being learned.
    kinds: Vec<u8>,
    /// NAL unit types a sample starts with.
    starts: Vec<u8>,
    /// Whether NAL units keep the rule that `00 00` is followed by 3 or more.
    clean: bool,
    /// Whether NAL units never end in a zero byte.
    tail: bool,
    pub(crate) max_sample: u64,
    /// Set when a picture in the recording needs other parameter sets.
    pub(crate) conflict: Option<Conflict>,
}

impl Video {
    /// Reads the configuration in a sample entry of type `kind`, whose body
    /// is `entry`. `None` when it is not H.264 or H.265 or is not sound.
    pub(crate) fn new(kind: [u8; 4], entry: &[u8]) -> Option<Self> {
        let kids = leading(entry.get(78..)?);
        let mut raw = Vec::new();
        let config = |name: &[u8; 4]| crate::boxes::find(&kids, name);
        let (sets, len_size) = match &kind {
            b"avc1" | b"avc3" => {
                let config = config(b"avcC")?;
                let mut sets = h264::Sets::default();
                let mut at = 6usize;
                for _ in 0..config.get(5)? & 0x1F {
                    let nal = set(config, &mut at)?;
                    sets.sps.push(h264::Sps::read(&nal)?);
                    raw.push(nal);
                }
                let count = *config.get(at)?;
                at = at.checked_add(1)?;
                for _ in 0..count {
                    let nal = set(config, &mut at)?;
                    sets.pps.push(h264::Pps::read(&nal)?);
                    raw.push(nal);
                }
                (Sets::Avc(sets), config.get(4)?)
            }
            b"hvc1" | b"hev1" => {
                let config = config(b"hvcC")?;
                let mut sets = h265::Sets::default();
                let mut at = 23usize;
                for _ in 0..*config.get(22)? {
                    let kind = config.get(at)? & 0x3F;
                    let count = be16(config, at.checked_add(1)?)?;
                    at = at.checked_add(3)?;
                    for _ in 0..count {
                        let nal = set(config, &mut at)?;
                        match kind {
                            33 => sets.sps.push(h265::Sps::read(&nal)?),
                            34 => sets.pps.push(h265::Pps::read(&nal)?),
                            _ => continue,
                        }
                        raw.push(nal);
                    }
                }
                (Sets::Hevc(sets), config.get(21)?)
            }
            _ => return None,
        };
        let known = match &sets {
            Sets::Avc(sets) => !sets.sps.is_empty() && !sets.pps.is_empty(),
            Sets::Hevc(sets) => !sets.sps.is_empty() && !sets.pps.is_empty(),
        };
        let len_size = usize::from(len_size & 3).checked_add(1)?;
        (known && len_size >= 3).then_some(Self {
            sets,
            raw,
            len_size,
            kinds: Vec::new(),
            starts: Vec::new(),
            clean: true,
            tail: true,
            max_sample: u64::MAX,
            conflict: None,
        })
    }

    pub(crate) fn hevc(&self) -> bool {
        matches!(self.sets, Sets::Hevc(_))
    }

    /// Width and height in pixels.
    pub(crate) fn dimensions(&self) -> (u32, u32) {
        let size = match &self.sets {
            Sets::Avc(sets) => sets.sps.first().map(|sps| (sps.width, sps.height)),
            Sets::Hevc(sets) => sets.sps.first().map(|sps| (sps.width, sps.height)),
        };
        size.unwrap_or((0, 0))
    }

    /// Whether the display order can be read from the video.
    pub(crate) fn order_known(&self) -> bool {
        match &self.sets {
            Sets::Avc(sets) => sets.sps.iter().all(h264::Sps::order_known),
            Sets::Hevc(_) => true,
        }
    }

    /// Learns from samples whose place and size are known from an index,
    /// and returns those that are one whole picture.
    pub(crate) fn learn(
        &mut self,
        reader: &mut Reader<'_>,
        known: &[(u64, u64)],
        tell: &mut dyn FnMut(u64) -> Result<(), Error>,
    ) -> Result<Vec<Sample>, Error> {
        let (mut kinds, mut starts) = (Vec::new(), Vec::new());
        let mut out = Vec::new();
        let mut largest = 0u64;
        for &(offset, size) in known {
            largest = largest.max(size);
            let Some(end) = offset.checked_add(size) else {
                continue;
            };
            let mut pos = offset;
            let mut inside = Vec::new();
            tell(offset)?;
            while let Some((kind, body, len)) = self.unit_at(reader, pos) {
                tell(pos)?;
                inside.push(kind);
                let next = body.saturating_add(len);
                if len == 0 || next > end {
                    break;
                }
                // Some encoders pad; what the reference does is allowed.
                let (clean, tail) = scan(reader, body, next);
                self.clean &= clean;
                self.tail &= tail;
                pos = next;
                if pos == end {
                    break;
                }
            }
            if let Found::Sample(sample) = self.sample_at(reader, offset, end)
                && sample.size == size
            {
                starts.extend(inside.first());
                kinds.append(&mut inside);
                self.accept(&sample);
                out.push(*sample);
            }
            kinds.sort_unstable();
            kinds.dedup();
            starts.sort_unstable();
            starts.dedup();
        }
        // The slices themselves are checked closely enough to allow the
        // ordinary types a short reference may not have.
        let (slices, ends): (&[u8], &[u8]) = if self.hevc() {
            (&[0, 1, 19, 20, 21], &[36, 37])
        } else {
            (&[1, 5], &[10, 11])
        };
        kinds.extend_from_slice(slices);
        kinds.extend_from_slice(ends);
        // Where some samples start with a slice, any may.
        if starts.iter().any(|kind| slices.contains(kind)) {
            starts.extend_from_slice(slices);
        }
        self.conflict = None;
        self.kinds = kinds;
        self.starts = starts;
        self.max_sample = largest.saturating_mul(4).clamp(4 << 20, 64 << 20);
        Ok(out)
    }

    /// The type of the NAL unit whose length is at `pos`, where it starts,
    /// and its length. `None` when no valid header is there.
    fn unit_at(&self, reader: &mut Reader<'_>, pos: u64) -> Option<(u8, u64, u64)> {
        let head = reader.peek(pos, self.len_size.checked_add(2)?);
        let (prefix, header) = head.split_at_checked(self.len_size)?;
        let len = prefix
            .iter()
            .fold(0u64, |len, &byte| len << 8 | u64::from(byte));
        let first = *header.first()?;
        let kind = if self.hevc() {
            // No forbidden bit, the base layer, and a temporal layer.
            let second = *header.get(1)?;
            if first & 0x81 != 0 || second >> 3 != 0 || second & 7 == 0 {
                return None;
            }
            first >> 1
        } else {
            if first & 0x80 != 0 || first & 0x1F == 0 {
                return None;
            }
            first & 0x1F
        };
        // The end of a sequence or stream is a header and nothing else.
        let fits = match (self.hevc(), kind) {
            (true, 36 | 37) => len == 2,
            (true, _) => len >= 3,
            (false, 10 | 11) => len == 1,
            (false, _) => len >= 2,
        };
        let body = pos.checked_add(to_u64(self.len_size))?;
        fits.then_some((kind, body, len))
    }

    /// What starts at `pos`, in media that ends at `end`.
    pub(crate) fn sample_at(&mut self, reader: &mut Reader<'_>, pos: u64, end: u64) -> Found {
        let found = self.read_sample(reader, pos, end);
        // The same place may be looked at more than once.
        let known = self.conflict.as_ref();
        if matches!(found, Found::Nothing)
            && known.is_none_or(|known| pos > known.last)
            && let Some(why) = self.contradiction(reader, pos, end)
        {
            let conflict = self.conflict.get_or_insert(Conflict {
                why,
                pictures: 0,
                last: pos,
            });
            conflict.pictures = conflict.pictures.saturating_add(1);
            conflict.last = pos;
        }
        found
    }

    /// Looks for a picture at `pos` that comes with its own sequence parameter
    /// set and can only be read with that, and says how the set differs from
    /// the reference's. A set alone proves nothing: other data can look like
    /// one, and the recording may hold sets that no picture uses.
    fn contradiction(&self, reader: &mut Reader<'_>, pos: u64, end: u64) -> Option<String> {
        let mut at = pos;
        let (mut sps, mut pps) = (Vec::new(), Vec::new());
        for _ in 0..MAX_SETS {
            let (kind, body, len) = self.unit_at(reader, at).filter(|_| at < end)?;
            if (at == pos && kind != self.sps_kind())
                || !(self.is_slice(kind) || self.may_come_before(kind, len))
            {
                return None;
            }
            let head_len = usize::try_from(len).map_or(HEAD, |len| len.min(HEAD));
            reader.spend(to_u64(head_len));
            let head = unescape(reader.peek(body, head_len), HEAD);
            let next = body.saturating_add(len);
            if kind == self.sps_kind() {
                sps.push(head);
            } else if self.is_set(kind) {
                pps.extend(self.new_pps(kind, &head));
            } else if self.is_slice(kind) {
                let why = self.denied_by(&sps, &pps, &head)?;
                // The recording may end within the picture.
                return (next > end || scan(reader, body, next) == (true, true)).then_some(why);
            }
            at = next;
        }
        None
    }

    /// How the sequence parameter set that the slice in `head` needs differs
    /// from the reference's, when it is one of `sps` and does.
    fn denied_by(&self, sps: &[Vec<u8>], pps: &[NewPps], head: &[u8]) -> Option<String> {
        match &self.sets {
            Sets::Avc(own) => {
                let first = own.sps.first()?;
                let new = sps.iter().filter_map(|sps| h264::Sps::read(sps));
                let mut new = new.filter(|new| !own.sps.iter().any(|own| own.same(new)));
                let used = new.find(|new| {
                    let sets = h264::Sets {
                        sps: vec![new.clone()],
                        pps: own.pps.clone(),
                    };
                    let picture = sets.slice(head, &avc(pps));
                    picture.is_some_and(|picture| picture.address == 0)
                })?;
                Some(difference(
                    [(used.width, used.height), (first.width, first.height)],
                    [used.depth, first.depth],
                    [used.chroma, first.chroma],
                    [used.profile, first.profile],
                ))
            }
            Sets::Hevc(own) => {
                let first = own.sps.first()?;
                let new = sps.iter().filter_map(|sps| h265::Sps::read(sps));
                let mut new = new.filter(|new| !own.sps.iter().any(|own| own.same(new)));
                let used = new.find(|new| {
                    let sets = h265::Sets {
                        sps: vec![new.clone()],
                        pps: own.pps.clone(),
                    };
                    let picture = sets.slice(head, &hevc(pps));
                    picture.is_some_and(|picture| picture.address == 0)
                })?;
                Some(difference(
                    [(used.width, used.height), (first.width, first.height)],
                    [used.depth, first.depth],
                    [used.chroma, first.chroma],
                    [0, 0],
                ))
            }
        }
    }

    fn read_sample(&self, reader: &mut Reader<'_>, pos: u64, end: u64) -> Found {
        let mut at = pos;
        let mut sample: Option<Sample> = None;
        let mut pps = Vec::new();
        let mut equal = Equal::default();
        for _ in 0..MAX_UNITS {
            // Where the sample may already be whole, anything that is not
            // clearly part of it ends it.
            let done = |sample: Option<Sample>| match sample {
                Some(mut sample) => {
                    sample.size = at.saturating_sub(pos);
                    sample.confirms = equal.sps && equal.pps && !equal.differs;
                    sample.pps.clone_from(&pps);
                    Found::Sample(Box::new(sample))
                }
                None => Found::Nothing,
            };
            if at >= end {
                return done(sample);
            }
            let Some((kind, body, len)) = self.unit_at(reader, at) else {
                return done(sample);
            };
            let next = body.saturating_add(len);
            let first = at == pos;
            if next.saturating_sub(pos) > self.max_sample
                || !(self.expects(kind, first) || self.may_come_before(kind, len))
            {
                return done(sample);
            }
            let head_len = usize::try_from(len).map_or(HEAD, |len| len.min(HEAD));
            reader.spend(to_u64(head_len));
            let head = unescape(reader.peek(body, head_len), HEAD);
            let unit = match self.unit(kind, &head, &pps) {
                Some(unit) => unit,
                None => return done(sample),
            };
            match (&unit, &sample) {
                (Unit::Before, Some(_)) | (Unit::After, None) => return done(sample),
                (Unit::Slice(slice), Some(so_far)) if !continues(so_far, slice) => {
                    return done(sample);
                }
                (Unit::Slice(slice), None) if slice.address != 0 => return done(sample),
                _ => {}
            }
            if next > end {
                return Found::Cut;
            }
            let (clean, tail) = scan(reader, body, next);
            if (self.clean && !clean) || (self.tail && !tail) {
                // A damaged slice makes the whole picture unusable, but
                // something else after a whole picture does not.
                return match unit {
                    Unit::Slice(slice) if slice.address != 0 => Found::Nothing,
                    _ => done(sample),
                };
            }
            if self.is_set(kind) {
                match self.raw.iter().any(|raw| raw == &head) {
                    true if kind == self.sps_kind() => equal.sps = true,
                    true => equal.pps = true,
                    false => equal.differs = true,
                }
                pps.extend(self.new_pps(kind, &head));
            }
            if let Unit::Slice(slice) = unit {
                match &mut sample {
                    Some(sample) => sample.addresses.push(slice.address),
                    None => {
                        sample = Some(Sample {
                            size: 0,
                            picture: slice,
                            addresses: vec![slice.address],
                            confirms: false,
                            pps: Vec::new(),
                        });
                    }
                }
            }
            at = next;
        }
        Found::Nothing
    }

    /// Reads a NAL unit of type `kind` from its unescaped start. `None` when
    /// it cannot be part of this recording.
    fn unit(&self, kind: u8, head: &[u8], pps: &[NewPps]) -> Option<Unit> {
        match &self.sets {
            Sets::Avc(sets) => match kind {
                1 | 5 => sets.slice(head, &avc(pps)).map(Unit::Slice),
                7 => {
                    let sps = h264::Sps::read(head)?;
                    // One under another number takes nothing's place.
                    let mut own = sets.sps.iter();
                    own.all(|own| *own == sps || own.id != sps.id)
                        .then_some(Unit::Before)
                }
                8 => {
                    h264::Pps::read(head)?;
                    Some(Unit::Before)
                }
                6 | 9 | 13..=18 => Some(Unit::Before),
                10..=12 | 19..=31 => Some(Unit::After),
                // Data partitions: no camera writes them.
                _ => None,
            },
            Sets::Hevc(sets) => match kind {
                0..=9 | 16..=21 => sets.slice(head, &hevc(pps)).map(Unit::Slice),
                33 => {
                    let sps = h265::Sps::read(head)?;
                    let mut own = sets.sps.iter();
                    own.all(|own| *own == sps || own.id != sps.id)
                        .then_some(Unit::Before)
                }
                34 => {
                    h265::Pps::read(head)?;
                    Some(Unit::Before)
                }
                32 | 35 | 39 | 41..=44 | 48..=55 => Some(Unit::Before),
                36..=38 | 40 | 45..=47 | 56..=63 => Some(Unit::After),
                _ => None,
            },
        }
    }

    /// The NAL unit type of a sequence parameter set.
    fn sps_kind(&self) -> u8 {
        if self.hevc() { 33 } else { 7 }
    }

    /// Whether the reference has units of this kind, at the start of a sample
    /// if `first`. While it is being learned, any will do.
    fn expects(&self, kind: u8, first: bool) -> bool {
        (self.kinds.is_empty() || self.kinds.contains(&kind))
            && (!first || self.starts.is_empty() || self.starts.contains(&kind))
    }

    /// Whether this can be a parameter set or something else that comes
    /// before a picture. The recording may have them where the reference has
    /// none.
    fn may_come_before(&self, kind: u8, len: u64) -> bool {
        let before = if self.hevc() {
            matches!(kind, 32..=35 | 39)
        } else {
            matches!(kind, 6..=9)
        };
        before && len <= MAX_BEFORE
    }

    /// Whether `kind` is part of a picture.
    fn is_slice(&self, kind: u8) -> bool {
        if self.hevc() {
            matches!(kind, 0..=9 | 16..=21)
        } else {
            matches!(kind, 1 | 5)
        }
    }

    /// Whether `kind` is a sequence or picture parameter set.
    fn is_set(&self, kind: u8) -> bool {
        kind == self.sps_kind() || kind == self.sps_kind().saturating_add(1)
    }

    /// The picture parameter set in `head`, when `kind` says it is one.
    fn new_pps(&self, kind: u8, head: &[u8]) -> Option<NewPps> {
        match (self.hevc(), kind) {
            (false, 8) => h264::Pps::read(head).map(NewPps::Avc),
            (true, 34) => h265::Pps::read(head).map(NewPps::Hevc),
            _ => None,
        }
    }

    /// Takes over the parameter sets that came with an accepted sample.
    pub(crate) fn accept(&mut self, sample: &Sample) {
        for new in &sample.pps {
            match (&mut self.sets, new) {
                (Sets::Avc(sets), NewPps::Avc(new)) => {
                    sets.pps.retain(|old| old.id != new.id);
                    sets.pps.push(new.clone());
                }
                (Sets::Hevc(sets), NewPps::Hevc(new)) => {
                    sets.pps.retain(|old| old.id != new.id);
                    sets.pps.push(new.clone());
                }
                _ => {}
            }
        }
    }

    /// Whether the NAL unit lengths from `pos` lead exactly to `end`.
    pub(crate) fn chains(&self, reader: &mut Reader<'_>, pos: u64, end: u64) -> bool {
        let mut at = pos;
        for _ in 0..MAX_UNITS {
            if at == end {
                return at > pos;
            }
            let Some((_, body, len)) = self.unit_at(reader, at) else {
                return false;
            };
            at = body.saturating_add(len);
            if at > end {
                return false;
            }
        }
        false
    }
}

fn avc(pps: &[NewPps]) -> Vec<h264::Pps> {
    let pps = pps.iter().filter_map(|pps| match pps {
        NewPps::Avc(pps) => Some(pps.clone()),
        NewPps::Hevc(_) => None,
    });
    pps.collect()
}

fn hevc(pps: &[NewPps]) -> Vec<h265::Pps> {
    let pps = pps.iter().filter_map(|pps| match pps {
        NewPps::Hevc(pps) => Some(pps.clone()),
        NewPps::Avc(_) => None,
    });
    pps.collect()
}

/// Says what sets the recording, first in each pair, apart from the
/// reference.
fn difference(
    size: [(u32, u32); 2],
    depth: [u32; 2],
    chroma: [u32; 2],
    profile: [u32; 2],
) -> String {
    let [(width, height), (own_width, own_height)] = size;
    if size[0] != size[1] {
        return format!(
            "the recording is {width}x{height}, but the reference is {own_width}x{own_height}"
        );
    }
    let what = if depth[0] != depth[1] {
        ": another colour depth"
    } else if chroma[0] != chroma[1] {
        ": another colour resolution"
    } else if profile[0] != profile[1] {
        ": another profile"
    } else {
        ""
    };
    format!("the recording was made with other codec settings{what}")
}

/// Whether there is video of either codec at `pos`, whatever its settings:
/// NAL units that keep the rules, one of them large.
pub(crate) fn any_video(reader: &mut Reader<'_>, pos: u64) -> bool {
    [false, true].into_iter().any(|hevc| {
        let mut at = pos;
        for _ in 0..8 {
            let head = reader.peek(at, 6);
            let (Some(len), Some(&first), Some(&second)) =
                (crate::boxes::be32(head, 0), head.get(4), head.get(5))
            else {
                return false;
            };
            let known = if hevc {
                first & 0x81 == 0 && second == 1 && matches!(first >> 1, 0..=21 | 32..=40)
            } else {
                first & 0x80 == 0 && matches!(first & 0x1F, 1 | 5..=9)
            };
            let from = at.saturating_add(4);
            at = from.saturating_add(u64::from(len));
            if !known || len < 2 || at > reader.size() || scan(reader, from, at) != (true, true) {
                return false;
            }
            if len >= 256 {
                return true;
            }
        }
        false
    })
}

/// Whether `slice` belongs to the same picture as the slices in `sample`.
fn continues(sample: &Sample, slice: &Picture) -> bool {
    let first = &sample.picture;
    let last = sample.addresses.last().copied().unwrap_or(0);
    if slice.address > last {
        return true;
    }
    // The second field of an interlaced frame starts from the top again.
    let fields = sample.addresses.iter().filter(|&&a| a == 0).count();
    slice.address == 0
        && fields == 1
        && first.field.is_some()
        && slice.field.is_some_and(|field| Some(field) != first.field)
        && slice.frame_num == first.frame_num
}

/// The parameter set whose 16-bit length is at `at` in a configuration
/// record, unescaped. Moves `at` past it.
fn set(config: &[u8], at: &mut usize) -> Option<Vec<u8>> {
    let from = at.checked_add(2)?;
    let to = from.checked_add(usize::from(be16(config, *at)?))?;
    *at = to;
    Some(unescape(config.get(from..to)?, usize::from(u16::MAX)))
}

/// Reads `from..to` and says whether it holds no `00 00 00`, `00 00 01` or
/// `00 00 02`, which the byte stream rules keep out of NAL units, and
/// whether it ends in something other than a zero.
fn scan(reader: &mut Reader<'_>, from: u64, to: u64) -> (bool, bool) {
    let mut pos = from;
    let mut zeros = 0u32;
    let mut clean = true;
    let mut last = 0u8;
    while pos < to {
        let window = reader.window(pos);
        let left = usize::try_from(to.saturating_sub(pos)).unwrap_or(usize::MAX);
        let window = window.get(..left).unwrap_or(window);
        let Some(&end) = window.last() else {
            return (false, false);
        };
        last = end;
        for &byte in window {
            if byte > 2 {
                zeros = 0;
            } else if zeros >= 2 {
                clean = false;
                break;
            } else if byte == 0 {
                zeros = zeros.saturating_add(1);
            } else {
                zeros = 0;
            }
        }
        let len = to_u64(window.len());
        reader.spend(len);
        if !clean {
            return (false, true);
        }
        pos = pos.saturating_add(len);
    }
    (clean, last != 0)
}

impl Picture {
    /// Whether H.264's frame number follows from the last reference picture
    /// before it, whose number is in `last`. Always true for H.265.
    pub(crate) fn follows(&self, last: &mut Option<u32>) -> bool {
        let Some((number, bits)) = self.frame_num else {
            return true;
        };
        let mask = 1u32.checked_shl(bits).unwrap_or(0).wrapping_sub(1);
        let fine = self.sync
            || last.is_none_or(|last| number == last || number == last.wrapping_add(1) & mask);
        if self.restarts_after {
            *last = Some(0);
        } else if self.reference || !fine {
            *last = Some(number);
        }
        fine
    }
}
