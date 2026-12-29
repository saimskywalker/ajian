//! What a healthy recording from the same camera tells about a broken one.

use std::ops::ControlFlow;

use ajian_io::ReadAt;

use crate::aac::Aac;
use crate::boxes::{Bx, be16, be32, find, leading};
use crate::index::{Movie, Track, common_time, pcm_frame};
use crate::layout::{Clock, Layout};
use crate::nal::{Sample, Video};
use crate::reader::Reader;
use crate::walk::{REPORT_EVERY, Walked, even_step, walk};
use crate::{Error, Progress, Stage};

/// How many samples of each track are studied.
const STUDY: usize = 1000;
/// About how many bytes of the reference are searched as if it had no index.
const TRIAL: u64 = 64 << 20;
/// How many samples of each track the trial compares.
const TRIAL_SAMPLES: usize = 1 << 17;

/// How the sound can be found.
pub(crate) enum Sound {
    /// By following every frame.
    Aac {
        aac: Aac,
        shapes: Vec<Vec<(u32, u32)>>,
    },
    /// By the space between video frames, which must be as long as in the
    /// reference. One moment of sound has this many bytes.
    Pcm { frame: u32 },
}

/// The sound track of the reference.
pub(crate) struct Audio {
    pub(crate) track: usize,
    pub(crate) sound: Sound,
    /// The largest AAC frame to expect.
    pub(crate) largest: u32,
}

/// Everything learned from a reference.
pub(crate) struct Reference {
    pub(crate) movie: Movie,
    pub(crate) video_track: usize,
    pub(crate) video: Video,
    /// Why the sound cannot be looked for, or how to; `None` without sound.
    pub(crate) audio: Option<Result<Audio, &'static str>>,
    /// Whether there are tracks besides one video and one sound track.
    pub(crate) others: bool,
    /// What lies between the frames.
    pub(crate) layout: Layout,
    pub(crate) clock: Clock,
    /// Whether searching the reference itself found just what its index
    /// says.
    pub(crate) proved: bool,
    /// By how much the display order rises from one frame to the next shown,
    /// when it is always the same.
    pub(crate) step: Option<i64>,
    /// How long most frames last.
    pub(crate) frame_time: u32,
    /// How long all frames last, and how many there are.
    pub(crate) total_time: (u64, u64),
    /// Whether nearly all frames last equally long.
    pub(crate) steady: bool,
    /// The first block of every slice, when all pictures are cut into
    /// slices alike.
    pub(crate) slicing: Option<Vec<u32>>,
    /// Whether frame numbers rise as the standard says.
    pub(crate) numbered: bool,
}

fn bad(reason: &str) -> Error {
    Error::UnusableReference(reason.to_owned())
}

impl Reference {
    pub(crate) fn learn(
        movie: Movie,
        source: &dyn ReadAt,
        reader: &mut Reader<'_>,
        progress: &mut dyn FnMut(Progress) -> ControlFlow<()>,
    ) -> Result<Self, Error> {
        let mut videos = Vec::new();
        let mut sounds = Vec::new();
        let mut other_video = None;
        for (number, track) in movie.tracks.iter().enumerate() {
            let Some(entry) = track.entry() else { continue };
            if &track.handler == b"vide" {
                match Video::new(entry.kind, entry.body) {
                    Some(video) => videos.push((number, video)),
                    None => other_video = Some(entry.kind),
                }
            } else if &track.handler == b"soun" {
                sounds.push(number);
            }
        }
        if videos.len() > 1 {
            return Err(bad(
                "it has two video tracks, which cannot be told apart yet",
            ));
        }
        let Some((video_track, mut video)) = videos.pop() else {
            return Err(match other_video {
                Some(kind) => Error::UnusableReference(format!(
                    "its video is {}, and only H.264 and H.265 can be repaired",
                    kind.escape_ascii()
                )),
                None => bad("it has no video track"),
            });
        };
        let others = movie.tracks.len() > sounds.len().min(1).saturating_add(1);

        let Some(track) = movie.tracks.get(video_track) else {
            return Err(bad("it has no video track"));
        };
        let known = track.table.samples(STUDY);
        let total = reader.size();
        let mut told = None;
        let mut tell = |offset: u64| {
            if told.is_some_and(|told| offset.abs_diff(told) < REPORT_EVERY) {
                return Ok(());
            }
            told = Some(offset);
            let report = Progress {
                stage: Stage::Reading,
                done: offset,
                total,
            };
            match progress(report) {
                ControlFlow::Break(()) => Err(Error::Cancelled),
                ControlFlow::Continue(()) => Ok(()),
            }
        };
        let samples = video.learn(reader, &known, &mut tell)?;
        if samples.is_empty() || !most(samples.len(), known.len(), 95) {
            return Err(bad("its own video frames do not have the expected form"));
        }
        let audio = sounds.first().and_then(|&number| {
            let track = movie.tracks.get(number)?;
            let sound = if sounds.len() > 1 {
                Err("the camera records several sound tracks")
            } else if !track.one_description() {
                Err("the settings of the sound change within the reference")
            } else {
                match sound(track, reader, &mut tell) {
                    Ok(sound) => sound,
                    Err(error) => return Some(Err(error)),
                }
            };
            Some(Ok(sound.map(|sound| Audio {
                track: number,
                sound,
                largest: largest(track),
            })))
        });
        let audio = audio.transpose()?;
        if !movie
            .tracks
            .get(video_track)
            .is_some_and(Track::one_description)
        {
            return Err(bad("the settings of its video change within the file"));
        }

        let track = movie.tracks.get(video_track);
        let times = track.map(|track| track.table.times.as_slice());
        let (frame_time, usual, count) = common_time(times.unwrap_or_default());
        let slicing = samples.first().map(|first| first.addresses.clone());
        let slicing = slicing.filter(|slicing| samples.iter().all(|s| &s.addresses == slicing));
        let total = track.map_or(0, |track| track.table.duration());
        let mut reference = Self {
            layout: Layout::default(),
            clock: Clock::new(&movie, video_track, None),
            proved: true,
            step: None,
            video_track,
            video,
            audio,
            others,
            frame_time,
            total_time: (total, count),
            steady: usual.saturating_mul(100) >= count.saturating_mul(98),
            slicing,
            numbered: jumps(&samples).saturating_mul(20) <= samples.len(),
            movie,
        };
        reference.prove(source, progress)?;
        Ok(reference)
    }

    /// The sound track, when its samples can be found.
    fn sound_track(&self) -> Option<usize> {
        let audio = self.audio.as_ref()?.as_ref().ok()?;
        Some(audio.track)
    }

    fn study(&mut self) {
        let sound = self.sound_track();
        self.layout = Layout::learn(&self.movie, self.video_track, sound, TRIAL);
        self.clock = Clock::new(&self.movie, self.video_track, sound);
    }

    /// Searches the first part of the reference as if it had no index, and
    /// compares what is found with what the index says. What does not work
    /// here is not used, and what works only nearly is remembered as a doubt.
    fn prove(
        &mut self,
        source: &dyn ReadAt,
        progress: &mut dyn FnMut(Progress) -> ControlFlow<()>,
    ) -> Result<(), Error> {
        self.study();
        let mut walked = self.trial(source, progress)?;
        if let Some(Ok(audio)) = &self.audio {
            let part = |track: usize| self.truth(track);
            let truth = part(audio.track);
            let found = &walked.audio_places;
            let right = common(found, &truth);
            if *found != truth {
                self.proved = false;
                if !most(right, truth.len(), 98) || !most(right, found.len(), 98) {
                    self.audio = Some(Err(
                        "in the reference itself it cannot be told from other data",
                    ));
                    self.study();
                    walked = self.trial(source, progress)?;
                }
            }
        }
        let truth = self.truth(self.video_track);
        let right = common(&walked.video_places, &truth);
        if !most(right, truth.len(), 95) || !most(right, walked.video_places.len(), 95) {
            return Err(bad("its own video cannot be found again without its index"));
        }
        self.proved &= walked.video_places == truth
            && walked.skips == 0
            && walked.unsure == 0
            && !walked.limited;
        self.numbered &= walked.jumps == 0;
        self.step = even_step(&walked.order);
        Ok(())
    }

    fn trial(
        &self,
        source: &dyn ReadAt,
        progress: &mut dyn FnMut(Progress) -> ControlFlow<()>,
    ) -> Result<Walked, Error> {
        let (start, end) = self.layout.studied;
        let mut reader = Reader::for_bytes(source, end.saturating_sub(start));
        let walked = walk(
            self,
            &mut reader,
            &[self.layout.studied],
            TRIAL_SAMPLES,
            true,
            progress,
        );
        match reader.error.take() {
            Some(error) => Err(Error::Read(error)),
            None => Ok(walked?.0),
        }
    }

    /// The samples of `track` in the part that is tried, or the chunks of
    /// uncompressed sound.
    fn truth(&self, track: usize) -> Vec<(u64, u64)> {
        let Some(track) = self.movie.tracks.get(track) else {
            return Vec::new();
        };
        let pcm = track.entry().as_ref().and_then(pcm_frame).is_some();
        let mut places = if pcm {
            let chunks = track.table.chunks.iter().take(TRIAL_SAMPLES);
            chunks.map(|chunk| (chunk.offset, chunk.bytes)).collect()
        } else {
            track.table.samples(TRIAL_SAMPLES)
        };
        let (start, end) = self.layout.studied;
        places.retain(|&(at, len)| at >= start && at.saturating_add(len) <= end);
        places.sort_unstable();
        if pcm {
            join(&mut places);
        }
        places
    }
}

/// Joins places that touch.
fn join(places: &mut Vec<(u64, u64)>) {
    places.dedup_by(|next, last| {
        let touch = last.0.saturating_add(last.1) == next.0;
        if touch {
            last.1 = last.1.saturating_add(next.1);
        }
        touch
    });
}

/// How many entries of the sorted list `a` are in the sorted list `b`.
fn common(a: &[(u64, u64)], b: &[(u64, u64)]) -> usize {
    a.iter()
        .filter(|place| b.binary_search(place).is_ok())
        .count()
}

/// Whether `part` is at least `percent` of `all`.
fn most(part: usize, all: usize, percent: usize) -> bool {
    part.saturating_mul(100) >= all.saturating_mul(percent)
}

/// How often H.264's frame number does not follow from the one before.
fn jumps(samples: &[Sample]) -> usize {
    let mut last = None;
    samples
        .iter()
        .filter(|sample| !sample.picture.follows(&mut last))
        .count()
}

/// The largest of the first samples of `track`, with a quarter to spare.
fn largest(track: &Track) -> u32 {
    let samples = track.table.samples(STUDY);
    let largest = samples.iter().map(|sample| sample.1).max().unwrap_or(0);
    u32::try_from(largest.saturating_add(largest >> 2)).unwrap_or(u32::MAX)
}

/// How the sound of `track` can be found, proved on the reference itself.
fn sound(
    track: &Track,
    reader: &mut Reader<'_>,
    tell: &mut dyn FnMut(u64) -> Result<(), Error>,
) -> Result<Result<Sound, &'static str>, Error> {
    let Some(entry) = track.entry() else {
        return Ok(Err("its description is damaged"));
    };
    if let Some(frame) = pcm_frame(&entry) {
        return Ok(Ok(Sound::Pcm { frame }));
    }
    if &entry.kind != b"mp4a" {
        return Ok(Err("only AAC and uncompressed sound can be found again"));
    }
    let Some(aac) = aac_config(&entry).and_then(Aac::new) else {
        return Ok(Err("this kind of AAC cannot be followed"));
    };
    let mut shapes: Vec<Vec<(u32, u32)>> = Vec::new();
    for (offset, size) in track.table.samples(STUDY) {
        tell(offset)?;
        let frame = aac.frame(reader.peek(offset, aac.max_len())).0;
        let Some(frame) = frame.filter(|frame| u64::try_from(frame.len) == Ok(size)) else {
            return Ok(Err(
                "the camera writes AAC in a way that cannot be followed",
            ));
        };
        if !shapes.contains(&frame.shape) {
            shapes.push(frame.shape);
        }
    }
    if shapes.is_empty() || shapes.len() > 4 {
        return Ok(Err("the reference has no usable sound"));
    }
    Ok(Ok(Sound::Aac { aac, shapes }))
}

/// The `AudioSpecificConfig` in an `mp4a` sample entry.
pub(crate) fn aac_config<'a>(entry: &Bx<'a>) -> Option<&'a [u8]> {
    let fields = match be16(entry.body, 8)? {
        1 => 44,
        2 => 64,
        _ => 28,
    };
    let kids = leading(entry.body.get(fields..)?);
    let esds = find(&kids, b"esds").or_else(|| find(&leading(find(&kids, b"wave")?), b"esds"))?;
    be32(esds, 0)?;
    let (tag, body) = descriptor(esds.get(4..)?)?;
    let flags = *body.get(2)?;
    if tag != 3 || flags & 0xE0 != 0 {
        return None;
    }
    let (tag, body) = descriptor(body.get(3..)?)?;
    if tag != 4 || *body.first()? != 0x40 {
        return None;
    }
    let (tag, body) = descriptor(body.get(13..)?)?;
    (tag == 5).then_some(body)
}

/// An MPEG-4 descriptor: its tag and body.
fn descriptor(data: &[u8]) -> Option<(u8, &[u8])> {
    let tag = *data.first()?;
    let mut len = 0usize;
    let mut at = 1usize;
    for _ in 0..4 {
        let byte = *data.get(at)?;
        at = at.checked_add(1)?;
        len = len << 7 | usize::from(byte & 0x7F);
        if byte & 0x80 == 0 {
            break;
        }
    }
    Some((tag, data.get(at..at.checked_add(len)?)?))
}
