//! Following the media of a recording without an index: which bytes are
//! video frames, which are sound, and which are something else.

use std::ops::ControlFlow;

use crate::aac::Aac;
use crate::layout::{Fit, Piece, totals};
use crate::nal::{Found, Order, Sample, Video};
use crate::reader::{Reader, to_u64};
use crate::reference::{Audio, Reference, Sound};
use crate::{Error, Progress, Stage};

/// How far the next video frame is searched for with one frame as proof.
const MIN_SEARCH: u64 = 8 << 20;
/// How much of the end of a gap is searched for sound.
const TAIL_SEARCH: u64 = 256 << 10;
/// The start of a frame that is needed to recognise it.
const HEADER: u64 = 64;
/// How long the parameter sets before a frame usually are at most.
const SETS: u64 = 512;
/// How often progress is reported.
pub(crate) const REPORT_EVERY: u64 = 8 << 20;
/// The same for work done in one place, which is many times more in media that
/// looks like video and is not.
const WORK_EVERY: u64 = 16 << 20;
/// The last frames of a recording that was cut off may wait for frames that
/// were never written.
const WAITING: usize = 16;
/// How many frames apart in storage two frames may be that are shown one after
/// the other, beside the frames that are missing between them.
const BESIDE: usize = 4;
/// How far sound may be ahead or behind beyond what the reference shows, in
/// microseconds, before it counts as a doubt.
const SLACK: i64 = 60_000;

/// Samples of one track that follow each other without a gap.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Run {
    pub(crate) audio: bool,
    pub(crate) offset: u64,
    pub(crate) samples: u32,
    pub(crate) bytes: u64,
}

/// What was found.
#[derive(Default)]
pub(crate) struct Walked {
    pub(crate) runs: Vec<Run>,
    pub(crate) video_sizes: Vec<u32>,
    /// The samples decoding can start at, counted from 1.
    pub(crate) sync: Vec<u32>,
    /// A key for each video sample that sorts them into display order.
    pub(crate) order: Vec<(u32, i64)>,
    pub(crate) audio_sizes: Vec<u32>,
    /// Places where bytes between frames could not be explained.
    pub(crate) skips: u64,
    /// How many video samples were found before each of them.
    pub(crate) skipped_at: Vec<usize>,
    /// Bytes between frames that are in no track of the repaired file.
    pub(crate) skipped_bytes: u64,
    /// How many of them lie in damaged places that are not very large.
    pub(crate) damaged_bytes: u64,
    /// Places that may be damaged or may hold data of other tracks.
    pub(crate) unsure: u64,
    /// Sound and picture do not advance together as in the reference.
    pub(crate) drifts: bool,
    /// Where each sample was found, when that is asked for. Uncompressed
    /// sound is joined.
    pub(crate) video_places: Vec<(u64, u64)>,
    pub(crate) audio_places: Vec<(u64, u64)>,
    /// The last frame runs past the end of the file.
    pub(crate) cut: bool,
    /// Frames in stretches that hold no picture which contradicts the
    /// reference, or that may be of another recording than that picture.
    pub(crate) undisputed: usize,
    /// Whether the first stretch with frames holds one that does.
    pub(crate) starts_disputed: Option<bool>,
    /// The recording holds a sequence parameter set that says the same as the
    /// reference's.
    pub(crate) agrees: bool,
    /// The recording holds parameter sets equal to the reference's.
    pub(crate) confirmed: bool,
    /// Pictures cut into slices differently from the reference's.
    pub(crate) sliced_otherwise: usize,
    /// Pictures whose number does not follow from the one before.
    pub(crate) jumps: usize,
    /// The work or sample limit ended the search.
    pub(crate) limited: bool,
    /// Uncompressed sound at the end was taken because of its place alone.
    pub(crate) last_sound: bool,
}

struct Walker<'r, 's, 'd, 'p> {
    reference: &'r Reference,
    video: Video,
    audio: Option<&'r Audio>,
    /// Whether data that cannot be recognised lies between the frames.
    others: bool,
    record: bool,
    max_gap: u64,
    reader: &'s mut Reader<'d>,
    progress: &'p mut dyn FnMut(Progress) -> ControlFlow<()>,
    /// Where and with how much work left progress was reported last.
    told: Option<(u64, u64)>,
    out: Walked,
    /// Frames in this stretch, and whether it starts with a picture that
    /// contradicts the reference.
    stretch: usize,
    disputed: bool,
    /// How many of them come before a gap that may hide the edge of something
    /// else. `None` when there is no such gap.
    sure: Option<usize>,
    /// The stretch starts with a key frame that contradicts nothing.
    own_key: bool,
    /// The first frame came with sets that agree with the reference's.
    brings_sets: bool,
    /// Where the last video frame ended.
    ended: u64,
    /// The next frame is part of a picture that contradicts the reference.
    theirs: bool,
    /// Frames since the last such picture, and between each two of them.
    apart: Option<usize>,
    spacings: Vec<usize>,
    /// Frames in all, and before the first such gap, of the disputed
    /// stretches that have one.
    loose: Vec<(usize, usize)>,
    last_number: Option<u32>,
    /// The display order of the last reference picture, and how often the
    /// order started again.
    last_order: i64,
    epoch: u32,
    /// Damage was skipped since the last video frame.
    skipped: bool,
    /// Samples of sound since the last video frame, and in all.
    sound: u64,
    all_sound: u64,
    max_samples: usize,
    /// Stretches of sound, and those with a number of samples that the
    /// reference does not have.
    stretches: u64,
    odd: u64,
}

/// Follows the media in `ranges`. With `record`, the place of every sample
/// is kept.
pub(crate) fn walk(
    reference: &Reference,
    reader: &mut Reader<'_>,
    ranges: &[(u64, u64)],
    max_samples: usize,
    record: bool,
    progress: &mut dyn FnMut(Progress) -> ControlFlow<()>,
) -> Result<(Walked, Video), Error> {
    let mut walker = Walker {
        reference,
        video: reference.video.clone(),
        audio: reference.audio.as_ref().and_then(|a| a.as_ref().ok()),
        others: reference.others || matches!(reference.audio, Some(Err(_))),
        record,
        max_gap: reference
            .layout
            .longest
            .saturating_mul(4)
            .max(reference.video.max_sample)
            .max(MIN_SEARCH),
        reader,
        progress,
        told: None,
        out: Walked::default(),
        stretch: 0,
        disputed: false,
        sure: None,
        own_key: false,
        brings_sets: false,
        ended: 0,
        theirs: false,
        apart: None,
        spacings: Vec::new(),
        loose: Vec::new(),
        last_number: None,
        last_order: 0,
        epoch: 0,
        skipped: false,
        sound: 0,
        all_sound: 0,
        max_samples,
        stretches: 0,
        odd: 0,
    };
    for &(start, end) in ranges {
        walker.range(start, end)?;
        walker.end_stretch(false);
    }
    walker.judge_loose();
    // The last stretch of sound or video may have no counterpart yet.
    walker.compare_clocks(1_000_000);
    if walker.odd
        > walker
            .stretches
            .checked_div(64)
            .unwrap_or(0)
            .saturating_add(1)
    {
        // One is the chance of a short reference; more are a sign that sound
        // is lost everywhere.
        walker.out.unsure = walker.out.unsure.saturating_add(walker.odd);
    }
    // Without a steady clock, data of other tracks may hide lost sound.
    walker.out.drifts |= reference.others && !reference.steady && walker.all_sound > 0;
    Ok((walker.out, walker.video))
}

/// The distance that most of `spacings` have, if they are regular. There have
/// to be two, and up to three have to agree. Of more, a third may differ: a
/// key frame can be lost, or be added where the picture changes.
fn regular(spacings: &mut [usize]) -> Option<usize> {
    spacings.sort_unstable();
    let count = spacings.len();
    let usual = *spacings.get(count >> 1).filter(|_| count >= 2)?;
    let near = |&&spacing: &&usize| spacing <= most_near(usual) && usual <= most_near(spacing);
    let odd = count.saturating_sub(spacings.iter().filter(near).count());
    let allowed = if count > 3 { count / 3 } else { 0 };
    (odd <= allowed).then_some(usual)
}

/// The longest distance that still counts as the same as `spacing`.
fn most_near(spacing: usize) -> usize {
    spacing.saturating_add(spacing >> 3)
}

/// The nearest number to `last` with these low bits (H.264 8.2.1.1, H.265
/// 8.3.1).
fn nearest(last: i64, value: u32, bits: u32) -> i64 {
    let range = 1i64.checked_shl(bits).unwrap_or(1);
    let half = range >> 1;
    let step = i64::from(value)
        .saturating_sub(last)
        .saturating_add(half)
        .rem_euclid(range)
        .saturating_sub(half);
    last.saturating_add(step)
}

/// The steps between frames shown one after the other, and the places of both
/// in storage. Leaves out where frames may still be waiting for others at the
/// end.
fn steps(order: &[(u32, i64)]) -> Vec<(i64, usize, usize)> {
    let open = order.get(order.len().saturating_sub(WAITING)..);
    let open = open.and_then(|last| last.iter().min()).copied();
    let mut sorted: Vec<_> = order.iter().copied().zip(0usize..).collect();
    sorted.sort_unstable();
    let pairs = sorted.windows(2).filter_map(|pair| match pair {
        [(a, i), (b, j)] if a.0 == b.0 && Some(*b) <= open => {
            Some((b.1.saturating_sub(a.1), *i, *j))
        }
        _ => None,
    });
    pairs.collect()
}

/// By how much the display order rises from one shown frame to the next,
/// when it is the same everywhere.
pub(crate) fn even_step(order: &[(u32, i64)]) -> Option<i64> {
    let steps = steps(order);
    let step = steps.first()?.0;
    (step > 0 && steps.iter().all(|other| other.0 == step)).then_some(step)
}

/// In how many places the display order leaves frames out or repeats them,
/// when it should rise by `step`. Those next to one of `skips`, which are
/// sorted, are known already.
pub(crate) fn holes(order: &[(u32, i64)], step: i64, skips: &[usize]) -> u64 {
    let steps = steps(order);
    let holes = steps.iter().filter(|&&(rise, i, j)| {
        let from = i.min(j).saturating_sub(BESIDE);
        let next = skips.partition_point(|&skip| skip < from);
        let known = skips.get(next);
        rise != step && known.is_none_or(|&skip| skip > i.max(j).saturating_add(BESIDE))
    });
    to_u64(holes.count())
}

impl<'r> Walker<'r, '_, '_, '_> {
    /// Reports that everything before `pos` is done.
    fn tell(&mut self, pos: u64, end: u64) -> Result<(), Error> {
        if self.told.is_some_and(|(told, left)| {
            pos.saturating_sub(told) < REPORT_EVERY
                && left.saturating_sub(self.reader.left()) < WORK_EVERY
        }) {
            return Ok(());
        }
        self.told = Some((pos, self.reader.left()));
        let report = Progress {
            stage: Stage::Reading,
            done: pos,
            total: end,
        };
        if (self.progress)(report).is_break() {
            return Err(Error::Cancelled);
        }
        Ok(())
    }

    fn range(&mut self, start: u64, end: u64) -> Result<(), Error> {
        let mut pos = start;
        while pos < end {
            self.tell(pos, end)?;
            let samples = self.out.video_sizes.len().max(self.out.audio_sizes.len());
            if samples >= self.max_samples || self.reader.spent() {
                self.out.limited = true;
                break;
            }
            let mut cut = false;
            match self.video.sample_at(self.reader, pos, end) {
                Found::Sample(sample) => {
                    self.push_video(pos, &sample, end)?;
                    pos = pos.saturating_add(sample.size);
                    continue;
                }
                Found::Cut => cut = true,
                Found::Nothing => {}
            }
            let mut known = self.known_gap(pos, end);
            if known.is_none() {
                known = self.aac_run(pos, end)?;
            }
            if let Some(next) = known {
                pos = next;
                continue;
            }
            if let Some(next) = self.search(pos, end)? {
                self.gap(pos, next, end)?;
                pos = next;
                continue;
            }
            self.out.limited |= self.reader.spent();
            // More media may follow in another range.
            self.out.cut |= cut;
            if !cut && !self.out.runs.is_empty() {
                self.tail(pos, end)?;
            }
            break;
        }
        Ok(())
    }

    /// Accounts for `pos..end`, after which nothing follows.
    fn tail(&mut self, pos: u64, end: u64) -> Result<(), Error> {
        let taken = self.pcm_tail(pos, end);
        if let Some(start) = self.aac_before(pos, end, end)? {
            let skipped = start.saturating_sub(pos);
            self.out.skipped_bytes = self.out.skipped_bytes.saturating_add(skipped);
            let fit = self.reference.layout.fit_any(skipped);
            self.account(fit, skipped);
            return Ok(());
        }
        // The last piece of sound or of another track may be cut off, and
        // space that was reserved may be empty. Anything longer is damage.
        let cut = match self.aac() {
            Some(aac) if !self.others => to_u64(aac.max_len()).min(
                self.audio
                    .map_or(0, |audio| u64::from(audio.largest).saturating_mul(2)),
            ),
            // The last stretch of uncompressed sound is often longer.
            _ => self
                .reference
                .layout
                .longest
                .max(self.reference.layout.longest_sound.saturating_mul(2)),
        };
        let left = end.saturating_sub(pos).saturating_sub(taken);
        if left > cut.saturating_add(HEADER) && !self.empty(pos.saturating_add(taken), end, cut)? {
            self.account(Fit::Unknown, 0);
        }
        Ok(())
    }

    /// Whether `pos..end` is a piece of at most `cut` bytes and then zeros.
    fn empty(&mut self, pos: u64, end: u64, cut: u64) -> Result<bool, Error> {
        let mut at = pos.saturating_add(cut).saturating_add(HEADER);
        // The search has been here before.
        self.told = None;
        while at < end {
            self.tell(at, end)?;
            let window = self.reader.window(at);
            let len = to_u64(window.len()).min(end.saturating_sub(at));
            let zeros = to_u64(window.iter().take_while(|&&byte| byte == 0).count());
            self.reader.spend(zeros.max(1));
            if len == 0 || zeros < len {
                return Ok(false);
            }
            at = at.saturating_add(len);
        }
        Ok(true)
    }

    /// Notes when the sound found so far is ahead of the video, or behind
    /// it, further than in the reference.
    fn compare_clocks(&mut self, extra: i64) {
        let (least, most) = self.reference.layout.lead;
        if self.audio.is_none() || !self.reference.steady || least > most {
            return;
        }
        let frames = to_u64(self.out.video_sizes.len());
        let clock = &self.reference.clock;
        // The two clocks of a camera may differ by a little.
        let elapsed = clock.video(frames).checked_div(2000).unwrap_or(0);
        let slack = SLACK.saturating_add(extra).saturating_add(elapsed);
        let lead = clock.lead(frames, self.all_sound);
        self.out.drifts |= lead < least.saturating_sub(slack) || lead > most.saturating_add(slack);
    }

    /// Takes the frame at `offset`, in media that ends at `end`.
    fn push_video(&mut self, offset: u64, sample: &Sample, end: u64) -> Result<(), Error> {
        if std::mem::take(&mut self.out.cut) {
            // The frame that was cut off is not the last one after all.
            self.account(Fit::Unknown, 0);
        }
        if self.sound > 0 {
            self.compare_clocks(0);
            if self.aac().is_some() {
                // Damage can make frames of sound run together.
                self.stretches = self.stretches.saturating_add(1);
                let layout = &self.reference.layout;
                let near = [self.sound.saturating_add(1), self.sound.saturating_sub(1)];
                if !layout.usual_sound(self.sound) {
                    if near.into_iter().any(|near| layout.usual_sound(near)) {
                        self.odd = self.odd.saturating_add(1);
                    } else {
                        self.out.unsure = self.out.unsure.saturating_add(1);
                    }
                }
            }
        }
        self.sound = 0;
        if self.record {
            self.out.video_places.push((offset, sample.size));
        }
        let picture = &sample.picture;
        if picture.sync && !self.theirs && !self.skipped {
            // A recording that has its sets in the media has them here. Right
            // after damage they may be lost.
            self.look_back(offset, sample, end)?;
            if !self.theirs {
                self.end_stretch(false);
                self.own_key = true;
            }
        }
        self.theirs = false;
        self.ended = offset.saturating_add(sample.size);
        self.stretch = self.stretch.saturating_add(1);
        self.apart = self.apart.map(|apart| apart.saturating_add(1));
        self.out.agrees |= sample.agrees;
        // A recording with sets in the media has them from the first frame on.
        // After any sign of something else they may be of that.
        self.brings_sets |= self.out.video_sizes.is_empty() && sample.agrees;
        let doubtful = !self.brings_sets || self.out.skips > 0 || self.video.conflict.is_some();
        self.video.accept(sample, doubtful);
        if !picture.follows(&mut self.last_number) {
            self.out.jumps = self.out.jumps.saturating_add(1);
        }
        let slicing = self.reference.slicing.as_ref();
        if slicing.is_some_and(|usual| *usual != sample.addresses) {
            self.out.sliced_otherwise = self.out.sliced_otherwise.saturating_add(1);
        }
        self.out.confirmed |= sample.confirms;
        if picture.restarts_before {
            self.restart();
        }
        let number = i64::try_from(self.out.video_sizes.len()).unwrap_or(i64::MAX);
        let order = match picture.order {
            Order::Low { value, bits } => {
                let near = nearest(self.last_order, value, bits);
                // After damage the number may have gone round. Frames that
                // seem to belong far back start a new count.
                let step = self.reference.step.unwrap_or(2);
                let back = step.saturating_mul(i64::try_from(WAITING).unwrap_or(0));
                // And no key frame is shown before one stored ahead of it.
                let other = picture.sync && near < self.last_order;
                if other || (self.skipped && near < self.last_order.saturating_sub(back)) {
                    self.restart();
                    nearest(0, value, bits)
                } else {
                    near
                }
            }
            Order::AsStored | Order::Unknown => number,
        };
        self.skipped = false;
        self.out.order.push((self.epoch, order));
        if picture.reference {
            self.last_order = order;
        }
        if picture.restarts_after {
            self.restart();
        }
        self.out
            .video_sizes
            .push(u32::try_from(sample.size).unwrap_or(u32::MAX));
        if picture.sync {
            let number = u32::try_from(self.out.video_sizes.len()).unwrap_or(u32::MAX);
            self.out.sync.push(number);
        }
        self.push_run(false, offset, 1, sample.size);
        Ok(())
    }

    /// Looks for sets right before the key frame at `offset`. They may have
    /// been taken for the end of the sound or of other data.
    fn look_back(&mut self, offset: u64, sample: &Sample, end: u64) -> Result<(), Error> {
        if sample.agrees {
            return Ok(());
        }
        let next = offset.saturating_add(sample.size);
        let from = self.ended.max(offset.saturating_sub(SETS));
        for at in from..offset {
            // A picture of many slices is read again from every unit here.
            self.tell(offset, end)?;
            if self.reader.spent() {
                break;
            }
            self.video.sample_at(self.reader, at, next);
        }
        self.dispute(from, offset, Fit::Known, 0);
        Ok(())
    }

    /// Starts counting the display order again.
    fn restart(&mut self) {
        self.epoch = self.epoch.saturating_add(1);
        self.last_order = 0;
    }

    fn push_run(&mut self, audio: bool, offset: u64, samples: u32, bytes: u64) {
        if audio {
            self.sound = self.sound.saturating_add(u64::from(samples));
            self.all_sound = self.all_sound.saturating_add(u64::from(samples));
        }
        if let Some(last) = self.out.runs.last_mut()
            && last.audio == audio
            && last.offset.saturating_add(last.bytes) == offset
            && let Some(sum) = last.samples.checked_add(samples)
        {
            last.samples = sum;
            last.bytes = last.bytes.saturating_add(bytes);
            return;
        }
        self.out.runs.push(Run {
            audio,
            offset,
            samples,
            bytes,
        });
    }

    fn aac(&self) -> Option<&'r Aac> {
        match &self.audio?.sound {
            Sound::Aac { aac, .. } => Some(aac),
            Sound::Pcm { .. } => None,
        }
    }

    fn pcm(&self) -> bool {
        self.audio
            .is_some_and(|audio| matches!(audio.sound, Sound::Pcm { .. }))
    }

    /// The size of the AAC frame at `pos`.
    fn aac_frame(&mut self, pos: u64, end: u64) -> Option<u32> {
        let audio = self.audio;
        let Sound::Aac { aac, shapes } = &audio?.sound else {
            return None;
        };
        let left = usize::try_from(end.saturating_sub(pos)).unwrap_or(usize::MAX);
        let (frame, read) = aac.frame(self.reader.peek(pos, aac.max_len().min(left)));
        self.reader.spend(to_u64(read).max(1));
        let frame = frame.filter(|frame| shapes.contains(&frame.shape))?;
        u32::try_from(frame.len).ok()
    }

    /// Whether a stretch of `count` AAC frames is one the camera writes.
    fn usual(&self, count: usize) -> bool {
        self.reference.layout.rank(to_u64(count)).is_some()
    }

    /// Recognises a gap that has the same parts as one in the reference and
    /// ends where video starts or the data ends, and returns its end.
    fn known_gap(&mut self, pos: u64, end: u64) -> Option<u64> {
        if self.sound > 0 || !(self.others || self.pcm()) {
            return None;
        }
        let gaps = &self.reference.layout.gaps;
        for cut in [false, true] {
            for gap in gaps {
                let Some((next, frames)) = self.measure(gap, pos, end) else {
                    continue;
                };
                let fits = match self.video.sample_at(self.reader, next, end) {
                    Found::Sample(_) => !cut,
                    Found::Cut => cut,
                    Found::Nothing => cut && next == end,
                };
                if fits {
                    let silent = totals(gap).0 == 0;
                    let sound_like = silent
                        && self.aac().is_some()
                        && self.reference.layout.like_sound(next.saturating_sub(pos));
                    if sound_like || (self.pcm() && self.reference.layout.ambiguous(gap)) {
                        self.out.unsure = self.out.unsure.saturating_add(1);
                    }
                    // No frame follows that confirms where the sound ends.
                    self.out.last_sound |= self.pcm() && !silent && next == end;
                    let layout = &self.reference.layout;
                    if layout.may_hide(Fit::Known, totals(gap).1) {
                        self.loosen();
                    }
                    self.take(gap, pos, &frames);
                    return Some(next);
                }
            }
        }
        None
    }

    /// Where a gap like `gap` that starts at `pos` ends, and the sizes of
    /// the AAC frames in it.
    fn measure(&mut self, gap: &[Piece], pos: u64, end: u64) -> Option<(u64, Vec<u32>)> {
        // Louder than anything in a short reference is still possible.
        let largest = self
            .audio
            .map_or(0, |audio| audio.largest.saturating_mul(2));
        let compressed = self.aac().is_some();
        let mut at = pos;
        let mut frames = Vec::new();
        for piece in gap {
            match *piece {
                Piece::Sound { samples, .. } if compressed => {
                    for _ in 0..samples {
                        let size = self.aac_frame(at, end).filter(|&size| size <= largest)?;
                        frames.push(size);
                        at = at.checked_add(u64::from(size))?;
                    }
                }
                Piece::Other(bytes) => {
                    let next = at.checked_add(bytes)?;
                    // Sound that is as long as data of another track.
                    if compressed && next <= end && self.aac_chain(at, next).is_some() {
                        return None;
                    }
                    at = next;
                }
                Piece::Sound { bytes, .. } => at = at.checked_add(bytes)?,
            }
            if at > end {
                return None;
            }
        }
        Some((at, frames))
    }

    /// Takes the sound out of a gap that was measured.
    fn take(&mut self, gap: &[Piece], pos: u64, frames: &[u32]) {
        let mut at = pos;
        let mut left = frames;
        for piece in gap {
            match *piece {
                Piece::Other(bytes) => {
                    self.out.skipped_bytes = self.out.skipped_bytes.saturating_add(bytes);
                    at = at.saturating_add(bytes);
                }
                Piece::Sound { samples, .. } if self.aac().is_some() => {
                    let count = usize::try_from(samples).unwrap_or(usize::MAX);
                    let (now, later) = left.split_at_checked(count).unwrap_or((left, &[]));
                    self.push_aac(at, now);
                    at = now
                        .iter()
                        .fold(at, |at, &size| at.saturating_add(u64::from(size)));
                    left = later;
                }
                Piece::Sound { samples, bytes } => {
                    let samples = u32::try_from(samples).unwrap_or(u32::MAX);
                    if self.record {
                        self.out.audio_places.push((at, bytes));
                    }
                    self.push_run(true, at, samples, bytes);
                    at = at.saturating_add(bytes);
                }
            }
        }
    }

    /// Takes the AAC frames from `pos` on, up to the next video frame, and
    /// returns where they end.
    fn aac_run(&mut self, start: u64, end: u64) -> Result<Option<u64>, Error> {
        let Some(max) = self.aac().map(|aac| to_u64(aac.max_len())) else {
            return Ok(None);
        };
        let room = self.max_samples.saturating_sub(self.out.audio_sizes.len());
        let mut pos = start;
        let mut sizes = Vec::new();
        let ended = loop {
            self.tell(pos, end)?;
            if pos >= end || sizes.len() >= room {
                break true;
            }
            if pos > start
                && matches!(
                    self.video.sample_at(self.reader, pos, end),
                    Found::Sample(_)
                )
            {
                break true;
            }
            let Some(size) = self.aac_frame(pos, end) else {
                // The last frame may be cut off; anything else that follows
                // makes a short stretch doubtful.
                break end.saturating_sub(pos) <= max;
            };
            sizes.push(size);
            pos = pos.saturating_add(u64::from(size));
        };
        if sizes.is_empty() || !(ended || sizes.len() >= 3 || self.usual(sizes.len())) {
            return Ok(None);
        }
        self.push_aac(start, &sizes);
        Ok(Some(pos))
    }

    fn push_aac(&mut self, offset: u64, sizes: &[u32]) {
        self.out.audio_sizes.extend_from_slice(sizes);
        let mut at = offset;
        for &size in sizes {
            if self.record {
                self.out.audio_places.push((at, u64::from(size)));
            }
            at = at.saturating_add(u64::from(size));
        }
        // Louder than anything in a short reference is still possible.
        let largest = self
            .audio
            .map_or(0, |audio| audio.largest.saturating_mul(2));
        if sizes.iter().any(|&size| size > largest) {
            self.out.unsure = self.out.unsure.saturating_add(1);
        }
        let count = u32::try_from(sizes.len()).unwrap_or(u32::MAX);
        self.push_run(true, offset, count, at.saturating_sub(offset));
    }

    /// Takes uncompressed sound at the very end, where no video follows:
    /// only right after video, and only when nothing else could be there.
    /// Returns how many bytes it took.
    fn pcm_tail(&mut self, pos: u64, end: u64) -> u64 {
        let Some(Sound::Pcm { frame }) = self.audio.map(|audio| &audio.sound) else {
            return 0;
        };
        let longest = self.reference.layout.longest_sound;
        let mut left = end.saturating_sub(pos);
        if left > longest && left <= longest.saturating_add(HEADER) {
            // The rest is a frame too short to be recognised.
            left = longest;
        }
        let frame = u64::from(*frame);
        let samples = left.checked_div(frame).unwrap_or(0);
        let after_video = self.out.runs.last().is_some_and(|run| !run.audio);
        // The last stretch is often longer than any between frames.
        if self.others
            || left > longest.saturating_mul(2)
            || self.sound > 0
            || !after_video
            || samples == 0
        {
            return 0;
        }
        let Ok(count) = u32::try_from(samples) else {
            return 0;
        };
        let bytes = samples.saturating_mul(frame);
        self.push_run(true, pos, count, bytes);
        self.out.last_sound = true;
        bytes
    }

    /// The next video frame after `pos`.
    fn search(&mut self, pos: u64, end: u64) -> Result<Option<u64>, Error> {
        let near = pos.saturating_add(self.max_gap);
        let mut at = pos.saturating_add(1);
        while at < end && !self.reader.spent() {
            self.tell(at, end)?;
            // The length of a unit is never zero, so in a row of zeros only
            // the last three can belong to one.
            let zeros = self.reader.window(at);
            let zeros = zeros.iter().take_while(|&&byte| byte == 0).count();
            at = at.saturating_add(to_u64(zeros.saturating_sub(3)));
            if let Found::Sample(sample) = self.video.sample_at(self.reader, at, end) {
                let next = at.saturating_add(sample.size);
                // After a long way, chance finds are likely, and so are
                // single frames of older recordings.
                // The frames that follow may need the sets of this one.
                let before = sample
                    .has_sets()
                    .then(|| self.video.doubtful_sets(self.reader));
                self.video.accept(&sample, true);
                let holds =
                    (at < near && self.plausible_after(next, end)) || self.followed(next, end);
                if let Some(before) = before {
                    self.video.restore(before);
                }
                if holds {
                    return Ok(Some(at));
                }
            }
            at = at.saturating_add(1);
        }
        Ok(None)
    }

    /// Whether another frame follows at `pos`, right away or after a gap as
    /// the reference has them.
    fn followed(&mut self, pos: u64, end: u64) -> bool {
        let gaps = &self.reference.layout.gaps;
        std::iter::once(&Vec::new()).chain(gaps).any(|gap| {
            self.measure(gap, pos, end).is_some_and(|(next, _)| {
                matches!(
                    self.video.sample_at(self.reader, next, end),
                    Found::Sample(_)
                )
            })
        })
    }

    /// Whether what is at `pos`, after a frame found by searching, speaks
    /// for that frame.
    fn plausible_after(&mut self, pos: u64, end: u64) -> bool {
        // Data that cannot be recognised may follow any frame.
        pos >= end
            || self.others
            || self.pcm()
            || (self.audio.is_none() && self.reader.peek(pos, 8).iter().all(|&b| b == 0))
            || !matches!(self.video.sample_at(self.reader, pos, end), Found::Nothing)
            || self.aac_frame(pos, end).is_some()
    }

    /// Accounts for `from..to`, which lies between frames and holds no video,
    /// in media that ends at `end`.
    fn gap(&mut self, from: u64, to: u64, end: u64) -> Result<(), Error> {
        let start = self.aac_before(from, to, end)?.unwrap_or(to);
        let skipped = start.saturating_sub(from);
        self.out.skipped_bytes = self.out.skipped_bytes.saturating_add(skipped);
        let fit = self.reference.layout.fit(self.sound, skipped);
        self.dispute(from, to, fit, skipped);
        self.account(fit, skipped);
        Ok(())
    }

    /// Divides the recording at the gap `from..to` into stretches that belong
    /// together. Parts of another video are cut off somewhere, so there is
    /// damage at their edges, or a gap that only looks usual. A picture that
    /// follows without either belongs to the same recording as those before.
    fn dispute(&mut self, from: u64, to: u64, fit: Fit, skipped: u64) {
        let ahead = self.video.conflict.as_mut().map(|known| &mut known.ahead);
        let mut first = None;
        if let Some(ahead) = ahead {
            while let Some(&(at, slice)) = ahead.front()
                && at < to
            {
                ahead.pop_front();
                first = first.or((at >= from).then_some((at, slice)));
            }
        }
        if let Some((at, slice)) = first {
            // What follows a picture that is itself lost proves nothing, and
            // neither does what lies in a slice that was cut off.
            self.theirs = to <= slice;
            if self.theirs {
                // A camera that writes its sets into the media does so before
                // every key frame. Where one has none, later ones prove
                // nothing about it.
                if at == from && !self.own_key {
                    self.disputed = true;
                    self.sure = self.sure.map(|_| 0);
                }
                self.spacings.extend(self.apart.replace(0));
            }
            self.end_stretch(self.theirs);
        } else if fit == Fit::Unknown {
            self.end_stretch(false);
        } else if self.reference.layout.may_hide(fit, skipped) {
            self.loosen();
        }
    }

    /// Notes a gap that may hide the edge of something else.
    fn loosen(&mut self) {
        self.sure.get_or_insert(self.stretch);
    }

    /// Ends the stretch before the next frame. `disputed` is about the frames
    /// that follow.
    fn end_stretch(&mut self, disputed: bool) {
        let before = std::mem::replace(&mut self.disputed, disputed);
        let frames = std::mem::take(&mut self.stretch);
        let sure = self.sure.take();
        self.own_key = false;
        if frames > 0 {
            self.out.starts_disputed.get_or_insert(before);
            match (before, sure) {
                (true, Some(sure)) => self.loose.push((frames, sure)),
                (true, None) => {}
                (false, _) => self.out.undisputed = self.out.undisputed.saturating_add(frames),
            }
        }
    }

    /// Decides about the disputed stretches with gaps that may hide an edge.
    /// Pictures that contradict the reference at regular distances are the key
    /// frames of one recording, and the frames between them are too. Where
    /// they are not, only the frames before such a gap are disputed.
    fn judge_loose(&mut self) {
        let usual = regular(&mut self.spacings);
        for &(frames, sure) in &self.loose {
            if usual.is_none_or(|usual| frames > most_near(usual)) {
                let free = frames.saturating_sub(sure);
                self.out.undisputed = self.out.undisputed.saturating_add(free);
            }
        }
    }

    /// Only what the reference also has between its frames is no damage.
    fn account(&mut self, fit: Fit, skipped: u64) {
        match fit {
            Fit::Known => {
                let sound_like = self.sound == 0
                    && self.aac().is_some()
                    && self.reference.layout.like_sound(skipped);
                self.out.unsure = self.out.unsure.saturating_add(u64::from(sound_like));
            }
            Fit::Possible => self.out.unsure = self.out.unsure.saturating_add(1),
            Fit::Unknown => {
                self.out.skips = self.out.skips.saturating_add(1);
                if skipped <= self.max_gap {
                    self.out.damaged_bytes = self.out.damaged_bytes.saturating_add(skipped);
                }
                self.out.skipped_at.push(self.out.video_sizes.len());
                self.skipped = true;
                self.last_number = None;
            }
        }
    }

    /// Takes sound that ends exactly at `to` and starts somewhere after
    /// `from`, and returns where it starts. The media ends at `end`.
    fn aac_before(&mut self, from: u64, to: u64, end: u64) -> Result<Option<u64>, Error> {
        if self.aac().is_none() {
            return Ok(None);
        }
        let from = from.max(to.saturating_sub(TAIL_SEARCH));
        // A wrong start can fall into step with the real frames. Of the
        // starts that work, the one that gives the most usual number of
        // frames is right, and the last of those, because a wrong start
        // swallows a whole frame.
        let mut best: Option<(usize, u64, Vec<u32>)> = None;
        for at in from.saturating_add(1)..to {
            self.tell(to, end)?;
            if self.reader.spent() {
                break;
            }
            let Some(sizes) = self.aac_chain(at, to) else {
                continue;
            };
            if let Some(place) = self.reference.layout.rank(to_u64(sizes.len()))
                && best.as_ref().is_none_or(|best| place <= best.0)
            {
                best = Some((place, at, sizes));
            }
        }
        let Some((_, at, sizes)) = best else {
            return Ok(None);
        };
        self.push_aac(at, &sizes);
        Ok(Some(at))
    }

    /// The sizes of AAC frames that fill `from..to` exactly.
    fn aac_chain(&mut self, from: u64, to: u64) -> Option<Vec<u32>> {
        let largest = self.audio?.largest;
        let mut pos = from;
        let mut sizes = Vec::new();
        while pos < to {
            let size = self.aac_frame(pos, to).filter(|&size| size <= largest)?;
            sizes.push(size);
            pos = pos.saturating_add(u64::from(size));
        }
        Some(sizes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_that_wait_for_others_are_no_holes() {
        // I, then P and B in turn: 0, 2, 1, 4, 3 ... in steps of 2, cut off
        // at every place.
        let order: Vec<(u32, i64)> = (0..90i64)
            .map(|n| if n == 0 { 0 } else { n + n % 2 - (n + 1) % 2 })
            .map(|shown| (0, shown * 2))
            .collect();
        for len in 40..order.len() {
            assert_eq!(even_step(&order[..len]), Some(2), "{len}");
            assert_eq!(holes(&order[..len], 2, &[]), 0, "{len}");
        }
        let mut lost = order.clone();
        lost.remove(30);
        assert_eq!(holes(&lost, 2, &[]), 1);
        assert_eq!(holes(&lost, 2, &[30]), 0);
        assert_eq!(holes(&lost, 2, &[10, 50]), 1);
        let mut twice = order.clone();
        twice.insert(30, order[30]);
        assert_eq!(holes(&twice, 2, &[]), 1);
    }
}
