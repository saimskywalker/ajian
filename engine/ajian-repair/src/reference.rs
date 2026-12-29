//! What a healthy recording from the same camera tells about a broken one.

use crate::Error;
use crate::aac::Aac;
use crate::boxes::{Bx, be16, be32, find, leading};
use crate::index::{Movie, Track, pcm_frame};
use crate::nal::{Sample, Video};
use crate::reader::Reader;

/// How many samples of each track are studied.
const STUDY: usize = 1000;
/// How many chunks of each track are studied.
const STUDY_CHUNKS: usize = 4096;
/// How many different sizes of a stretch of sound are remembered.
const MAX_RUNS: usize = 64;

/// How the sound can be found.
pub(crate) enum Sound {
    /// By following every frame.
    Aac {
        aac: Aac,
        shapes: Vec<Vec<(u32, u32)>>,
    },
    /// By the space between video frames, which must fit whole sample
    /// frames of this many bytes.
    Pcm { frame: u32 },
}

/// The sound track of the reference.
pub(crate) struct Audio {
    pub(crate) track: usize,
    pub(crate) sound: Sound,
    /// How many samples, and how many bytes, lie between two video chunks.
    pub(crate) runs: Vec<(u64, u64)>,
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
    /// The most bytes between two stretches of video.
    pub(crate) max_gap: u64,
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
    pub(crate) fn learn(movie: Movie, reader: &mut Reader<'_>) -> Result<Self, Error> {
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
        let samples = video.learn(reader, &known);
        if samples.is_empty() || !most(samples.len(), known.len(), 95) {
            return Err(bad("its own video frames do not have the expected form"));
        }
        let (runs, max_gap) = layout(&movie, video_track, sounds.first().copied());
        let audio = sounds.first().and_then(|&number| {
            let track = movie.tracks.get(number)?;
            let sound = if sounds.len() > 1 {
                Err("the camera records several sound tracks")
            } else {
                sound(track, reader)
            };
            Some(sound.map(|sound| Audio {
                track: number,
                sound,
                runs,
                largest: largest(track),
            }))
        });

        let track = movie.tracks.get(video_track);
        let times = track.map(|track| track.table.times.as_slice());
        let (frame_time, usual, count) = common_time(times.unwrap_or_default());
        let slicing = samples.first().map(|first| first.addresses.clone());
        let slicing = slicing.filter(|slicing| samples.iter().all(|s| &s.addresses == slicing));
        let total = track.map_or(0, |track| track.table.duration());
        Ok(Self {
            video_track,
            video,
            audio,
            others,
            max_gap,
            frame_time,
            total_time: (total, count),
            steady: usual.saturating_mul(100) >= count.saturating_mul(98),
            slicing,
            numbered: jumps(&samples).saturating_mul(20) <= samples.len(),
            movie,
        })
    }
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

/// How sound lies between the video: the sizes its stretches have, as
/// samples and bytes, most common first; and the most bytes between video.
fn layout(movie: &Movie, video: usize, audio: Option<usize>) -> (Vec<(u64, u64)>, u64) {
    let mut chunks = Vec::new();
    let mut limit = u64::MAX;
    for (number, track) in movie.tracks.iter().enumerate() {
        if let Some(last) = track.table.chunks.get(STUDY_CHUNKS) {
            limit = limit.min(last.offset);
        }
        for chunk in track.table.chunks.iter().take(STUDY_CHUNKS) {
            chunks.push((chunk.offset, chunk.bytes, chunk.samples, number));
        }
    }
    chunks.retain(|chunk| chunk.0 < limit);
    chunks.sort_unstable();
    let mut runs = Vec::new();
    let mut max_gap = 0u64;
    let mut video_end = None;
    for group in chunks.chunk_by(|a, b| a.3 == b.3) {
        let Some(&(offset, _, _, track)) = group.first() else {
            continue;
        };
        let sum = |value: fn(&(u64, u64, u32, usize)) -> u64| {
            group
                .iter()
                .fold(0u64, |sum, chunk| sum.saturating_add(value(chunk)))
        };
        if track == video {
            if let Some(end) = video_end {
                max_gap = max_gap.max(offset.saturating_sub(end));
            }
            video_end = group.last().map(|last| last.0.saturating_add(last.1));
        } else if Some(track) == audio {
            runs.push((sum(|chunk| u64::from(chunk.2)), sum(|chunk| chunk.1)));
        }
    }
    runs.sort_unstable();
    let mut common: Vec<(usize, (u64, u64))> = runs
        .chunk_by(|a, b| a == b)
        .filter_map(|group| Some((group.len(), *group.first()?)))
        .collect();
    common.sort_unstable_by(|a, b| b.cmp(a));
    common.truncate(MAX_RUNS);
    (common.into_iter().map(|(_, run)| run).collect(), max_gap)
}

/// The largest of the first samples of `track`, with a quarter to spare.
fn largest(track: &Track) -> u32 {
    let samples = track.table.samples(STUDY);
    let largest = samples.iter().map(|sample| sample.1).max().unwrap_or(0);
    u32::try_from(largest.saturating_add(largest >> 2)).unwrap_or(u32::MAX)
}

/// How the sound of `track` can be found, proved on the reference itself.
fn sound(track: &Track, reader: &mut Reader<'_>) -> Result<Sound, &'static str> {
    let entry = track.entry().ok_or("its description is damaged")?;
    if let Some(frame) = pcm_frame(&entry) {
        return Ok(Sound::Pcm { frame });
    }
    if &entry.kind != b"mp4a" {
        return Err("only AAC and uncompressed sound can be found again");
    }
    let aac = aac_config(&entry)
        .and_then(Aac::new)
        .ok_or("this kind of AAC cannot be followed")?;
    let mut shapes: Vec<Vec<(u32, u32)>> = Vec::new();
    for (offset, size) in track.table.samples(STUDY) {
        let frame = aac
            .frame(reader.peek(offset, aac.max_len()))
            .filter(|frame| u64::try_from(frame.len) == Ok(size))
            .ok_or("the camera writes AAC in a way that cannot be followed")?;
        if !shapes.contains(&frame.shape) {
            shapes.push(frame.shape);
        }
    }
    if shapes.is_empty() || shapes.len() > 4 {
        return Err("the reference has no usable sound");
    }
    Ok(Sound::Aac { aac, shapes })
}

/// The `AudioSpecificConfig` in an `mp4a` sample entry.
fn aac_config<'a>(entry: &Bx<'a>) -> Option<&'a [u8]> {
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
