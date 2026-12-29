//! Following the media of a recording without an index: which bytes are
//! video frames, which are sound, and which are something else.

use std::ops::ControlFlow;

use crate::aac::Aac;
use crate::nal::{Found, Order, Sample, Video};
use crate::reader::{Reader, to_u64};
use crate::reference::{Audio, Reference, Sound};
use crate::{Error, Progress, Stage};

/// How far the search for the next video frame goes at least.
const MIN_SEARCH: u64 = 8 << 20;
/// The largest gap that is searched for sound from its end.
const MAX_TAIL_SEARCH: u64 = 256 << 10;
/// The start of a frame that is needed to recognise it.
const HEADER: u64 = 64;
/// How often progress is reported.
const REPORT_EVERY: u64 = 8 << 20;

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
    pub(crate) skipped_bytes: u64,
    /// The last frame runs past the end of the file.
    pub(crate) cut: bool,
    /// Where the last thing found ends.
    pub(crate) end: u64,
    /// The recording holds parameter sets equal to the reference's.
    pub(crate) confirmed: bool,
    /// Pictures cut into slices differently from the reference's.
    pub(crate) sliced_otherwise: usize,
    /// Pictures whose number does not follow from the one before.
    pub(crate) jumps: usize,
    /// The work or sample limit ended the search.
    pub(crate) limited: bool,
}

struct Walker<'r, 's, 'd> {
    video: Video,
    audio: Option<&'r Audio>,
    /// Whether data that cannot be recognised lies between the frames.
    others: bool,
    usual_gap: u64,
    slicing: Option<&'r [u32]>,
    max_gap: u64,
    reader: &'s mut Reader<'d>,
    out: Walked,
    last_number: Option<u32>,
    /// The display order of the last reference picture, and how often the
    /// order started again.
    last_order: i64,
    epoch: u32,
}

/// Follows the media in `ranges`.
pub(crate) fn walk(
    reference: &Reference,
    reader: &mut Reader<'_>,
    ranges: &[(u64, u64)],
    max_samples: usize,
    progress: &mut dyn FnMut(Progress) -> ControlFlow<()>,
) -> Result<(Walked, Video), Error> {
    let mut walker = Walker {
        video: reference.video.clone(),
        audio: reference.audio.as_ref().and_then(|a| a.as_ref().ok()),
        others: reference.others || matches!(reference.audio, Some(Err(_))),
        usual_gap: reference.max_gap,
        slicing: reference.slicing.as_deref(),
        max_gap: reference
            .max_gap
            .saturating_mul(4)
            .max(reference.video.max_sample)
            .max(MIN_SEARCH),
        reader,
        out: Walked::default(),
        last_number: None,
        last_order: 0,
        epoch: 0,
    };
    for &(start, end) in ranges {
        walker.range(start, end, max_samples, progress)?;
    }
    Ok((walker.out, walker.video))
}

impl<'r> Walker<'r, '_, '_> {
    fn range(
        &mut self,
        start: u64,
        end: u64,
        max_samples: usize,
        progress: &mut dyn FnMut(Progress) -> ControlFlow<()>,
    ) -> Result<(), Error> {
        let mut pos = start;
        let mut told = start;
        while pos < end {
            if pos.saturating_sub(told) >= REPORT_EVERY || told == start {
                told = pos.max(start.saturating_add(1));
                let report = Progress {
                    stage: Stage::Reading,
                    done: pos,
                    total: end,
                };
                if progress(report).is_break() {
                    return Err(Error::Cancelled);
                }
            }
            let samples = self.out.video_sizes.len().max(self.out.audio_sizes.len());
            if samples >= max_samples || self.reader.spent() {
                self.out.limited = true;
                break;
            }
            let mut cut = false;
            match self.video.sample_at(self.reader, pos, end) {
                Found::Sample(sample) => {
                    self.push_video(pos, &sample);
                    pos = pos.saturating_add(sample.size);
                    continue;
                }
                Found::Cut => cut = true,
                Found::Nothing => {}
            }
            if let Some(next) = self.aac_run(pos, end).or_else(|| self.pcm_run(pos, end)) {
                pos = next;
                continue;
            }
            match self.search(pos, end) {
                Some(next) => {
                    self.gap(pos, next);
                    pos = next;
                }
                None => {
                    self.out.cut = cut;
                    if !cut && !self.out.runs.is_empty() {
                        self.pcm_tail(pos, end);
                        if let Some(start) = self.aac_before(pos, end) {
                            let skipped = start.saturating_sub(pos);
                            self.out.skipped_bytes = self.out.skipped_bytes.saturating_add(skipped);
                        }
                    }
                    break;
                }
            }
        }
        Ok(())
    }

    fn push_video(&mut self, offset: u64, sample: &Sample) {
        self.video.accept(sample);
        let picture = &sample.picture;
        if !picture.follows(&mut self.last_number) {
            self.out.jumps = self.out.jumps.saturating_add(1);
        }
        if self.slicing.is_some_and(|usual| usual != sample.addresses) {
            self.out.sliced_otherwise = self.out.sliced_otherwise.saturating_add(1);
        }
        self.out.confirmed |= sample.confirms;
        if picture.restarts_before {
            self.restart();
        }
        let number = i64::try_from(self.out.video_sizes.len()).unwrap_or(i64::MAX);
        let order = match picture.order {
            Order::Low { value, bits } => {
                // The nearest number with these low bits to the last
                // reference picture (H.264 8.2.1.1, H.265 8.3.1).
                let range = 1i64.checked_shl(bits).unwrap_or(1);
                let half = range >> 1;
                let step = i64::from(value)
                    .saturating_sub(self.last_order)
                    .saturating_add(half)
                    .rem_euclid(range)
                    .saturating_sub(half);
                self.last_order.saturating_add(step)
            }
            Order::AsStored | Order::Unknown => number,
        };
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
    }

    /// Starts counting the display order again.
    fn restart(&mut self) {
        self.epoch = self.epoch.saturating_add(1);
        self.last_order = 0;
    }

    fn push_run(&mut self, audio: bool, offset: u64, samples: u32, bytes: u64) {
        self.out.end = offset.saturating_add(bytes);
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

    fn aac(&self) -> Option<(&'r Audio, &'r Aac)> {
        let audio = self.audio?;
        match &audio.sound {
            Sound::Aac { aac, .. } => Some((audio, aac)),
            Sound::Pcm { .. } => None,
        }
    }

    /// The size of the AAC frame at `pos`.
    fn aac_frame(&mut self, pos: u64, end: u64) -> Option<u32> {
        let audio = self.audio;
        let Sound::Aac { aac, shapes } = &audio?.sound else {
            return None;
        };
        let left = usize::try_from(end.saturating_sub(pos)).unwrap_or(usize::MAX);
        let frame = aac.frame(self.reader.peek(pos, aac.max_len().min(left)));
        let len = frame.as_ref().map_or(8, |frame| to_u64(frame.len));
        self.reader.spend(len);
        let frame = frame.filter(|frame| shapes.contains(&frame.shape))?;
        u32::try_from(frame.len).ok()
    }

    /// Whether a stretch of `count` AAC frames is one the camera writes.
    fn usual(&self, count: usize) -> bool {
        self.aac()
            .is_some_and(|(audio, _)| audio.runs.iter().any(|run| run.0 == to_u64(count)))
    }

    /// Takes the AAC frames from `pos` on, up to the next video frame, and
    /// returns where they end.
    fn aac_run(&mut self, start: u64, end: u64) -> Option<u64> {
        let max = to_u64(self.aac()?.1.max_len());
        let mut pos = start;
        let mut sizes = Vec::new();
        let ended = loop {
            if pos >= end {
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
            return None;
        }
        self.push_aac(start, &sizes);
        Some(pos)
    }

    fn push_aac(&mut self, offset: u64, sizes: &[u32]) {
        self.out.audio_sizes.extend_from_slice(sizes);
        let bytes = sizes
            .iter()
            .fold(0u64, |sum, &size| sum.saturating_add(u64::from(size)));
        let count = u32::try_from(sizes.len()).unwrap_or(u32::MAX);
        self.push_run(true, offset, count, bytes);
    }

    fn pcm(&self) -> Option<(&Audio, u32)> {
        let audio = self.audio?;
        match &audio.sound {
            Sound::Pcm { frame } => Some((audio, *frame)),
            Sound::Aac { .. } => None,
        }
    }

    /// Takes uncompressed sound at `pos` when a video frame follows after a
    /// stretch as long as the camera writes them, and returns its end.
    fn pcm_run(&mut self, pos: u64, end: u64) -> Option<u64> {
        let sizes: Vec<u64> = self.pcm()?.0.runs.iter().map(|run| run.1).collect();
        let next = sizes
            .into_iter()
            .filter_map(|size| pos.checked_add(size))
            .find(|&next| {
                next < end
                    && !matches!(self.video.sample_at(self.reader, next, end), Found::Nothing)
            })?;
        self.push_pcm(pos, next).then_some(next)
    }

    /// Takes `from..to` as uncompressed sound when it holds whole frames.
    fn push_pcm(&mut self, from: u64, to: u64) -> bool {
        let bytes = to.saturating_sub(from);
        let Some((_, frame)) = self.pcm() else {
            return false;
        };
        let samples = bytes
            .checked_div(u64::from(frame))
            .and_then(|samples| u32::try_from(samples).ok())
            .filter(|&n| n > 0 && u64::from(n).checked_mul(u64::from(frame)) == Some(bytes));
        let Some(samples) = samples else {
            return false;
        };
        self.push_run(true, from, samples, bytes);
        true
    }

    /// Uncompressed sound at the very end, where no video follows: only
    /// right after video, and only when nothing else could be there.
    fn pcm_tail(&mut self, pos: u64, end: u64) {
        let Some((audio, frame)) = self.pcm() else {
            return;
        };
        let longest = audio.runs.iter().map(|run| run.1).max().unwrap_or(0);
        let mut left = end.saturating_sub(pos);
        if left > longest && left <= longest.saturating_add(HEADER) {
            // The rest is a frame too short to be recognised.
            left = longest;
        }
        let extra = left.checked_rem(u64::from(frame)).unwrap_or(0);
        let left = left.saturating_sub(extra);
        let after_video = self.out.runs.last().is_some_and(|run| !run.audio);
        if !self.others && left <= longest && pos == self.out.end && after_video {
            self.push_pcm(pos, pos.saturating_add(left));
        }
    }

    /// The next video frame after `pos`.
    fn search(&mut self, pos: u64, end: u64) -> Option<u64> {
        let to = pos.saturating_add(self.max_gap).min(end);
        let mut at = pos.saturating_add(1);
        while at < to && !self.reader.spent() {
            if let Found::Sample(sample) = self.video.sample_at(self.reader, at, end)
                && self.plausible_after(at.saturating_add(sample.size), end)
            {
                return Some(at);
            }
            at = at.saturating_add(1);
        }
        None
    }

    /// Whether what is at `pos`, after a frame found by searching, speaks
    /// for that frame.
    fn plausible_after(&mut self, pos: u64, end: u64) -> bool {
        // Data that cannot be recognised may follow any frame.
        pos >= end
            || self.others
            || self.pcm().is_some()
            || (self.audio.is_none() && self.reader.peek(pos, 8).iter().all(|&b| b == 0))
            || !matches!(self.video.sample_at(self.reader, pos, end), Found::Nothing)
            || self.aac_frame(pos, end).is_some()
    }

    /// Accounts for `from..to`, which lies between frames and holds no video.
    fn gap(&mut self, from: u64, to: u64) {
        let len = to.saturating_sub(from);
        if let Some((audio, _)) = self.pcm() {
            let longest = audio.runs.iter().map(|run| run.1).max().unwrap_or(0);
            if !self.others && len <= longest.saturating_mul(2) && self.push_pcm(from, to) {
                return;
            }
        }
        let start = self.aac_before(from, to).unwrap_or(to);
        let skipped = start.saturating_sub(from);
        // Tracks other than video and sound are expected to be in between.
        self.out.skipped_bytes = self.out.skipped_bytes.saturating_add(skipped);
        if !self.others || len > self.usual_gap {
            self.out.skips = self.out.skips.saturating_add(1);
            self.restart();
            self.last_number = None;
        }
    }

    /// Takes sound that ends exactly at `to` and starts somewhere after
    /// `from`, and returns where it starts.
    fn aac_before(&mut self, from: u64, to: u64) -> Option<u64> {
        let (audio, _) = self.aac()?;
        if to.saturating_sub(from) > MAX_TAIL_SEARCH {
            return None;
        }
        // A wrong start can fall into step with the real frames. Of the
        // starts that work, the one that gives the most usual number of
        // frames is right, and the last of those, because a wrong start
        // swallows a whole frame.
        let mut best: Option<(usize, u64, Vec<u32>)> = None;
        for at in from.saturating_add(1)..to {
            if self.reader.spent() {
                break;
            }
            let Some(sizes) = self.aac_chain(at, to) else {
                continue;
            };
            let count = to_u64(sizes.len());
            let place = audio.runs.iter().position(|run| run.0 == count);
            if let Some(place) = place
                && best.as_ref().is_none_or(|best| place <= best.0)
            {
                best = Some((place, at, sizes));
            }
        }
        let (_, at, sizes) = best?;
        self.push_aac(at, &sizes);
        Some(at)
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
