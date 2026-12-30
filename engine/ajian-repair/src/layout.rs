//! What lies between the video frames of a camera, learned from the index
//! of a healthy recording.

use crate::index::{Movie, common_time};

/// How many chunks of each track are studied.
const STUDY_CHUNKS: usize = 4096;
/// How many different gaps are remembered.
const MAX_GAPS: usize = 64;

/// A part of what lies between two stretches of video.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Piece {
    /// Sound: its samples and bytes.
    Sound { samples: u64, bytes: u64 },
    /// So many bytes of another track, or of nothing known.
    Other(u64),
}

/// With more sizes of other data than this in the gaps of the reference, a
/// size that is among them proves nothing.
const FEW_SIZES: usize = 4;

/// How well a gap in a recording agrees with the reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fit {
    /// The reference has gaps with just this much sound and other data.
    Known,
    /// The other data differs from gap to gap in the reference, and this
    /// much would not be unusual.
    Possible,
    /// The reference has nothing like it.
    Unknown,
}

/// The gaps between stretches of video.
#[derive(Debug, Clone, Default)]
pub(crate) struct Layout {
    /// The most common gaps, the most common first.
    pub(crate) gaps: Vec<Vec<Piece>>,
    /// Sound samples and other bytes of every gap studied, sorted.
    totals: Vec<(u64, u64)>,
    /// Many gaps have a size of their own.
    varied: bool,
    /// There are so many sizes that a random one may be among them.
    many: bool,
    /// The most bytes in a gap.
    pub(crate) longest: u64,
    /// The most sound bytes in a row, the end of the file included.
    pub(crate) longest_sound: u64,
    /// The fewest and the most bytes of sound in a gap that has any.
    sound_bytes: (u64, u64),
    /// How far sound is ahead of the video where a stretch of video starts:
    /// the least and the most, in microseconds.
    pub(crate) lead: (i64, i64),
    /// Where the part that was studied starts and ends. It ends with video.
    pub(crate) studied: (u64, u64),
}

impl Layout {
    /// Learns from the index `movie`. `sound` is the track whose samples can
    /// be told from other data, if any. At most about `span` bytes of the
    /// file are taken into account.
    pub(crate) fn learn(movie: &Movie, video: usize, sound: Option<usize>, span: u64) -> Self {
        let mut chunks = Vec::new();
        let mut limit = u64::MAX;
        for (number, track) in movie.tracks.iter().enumerate() {
            if let Some(last) = track.table.chunks.get(STUDY_CHUNKS) {
                limit = limit.min(last.offset);
            }
            for chunk in track.table.chunks.iter().take(STUDY_CHUNKS) {
                chunks.push((chunk.offset, chunk.bytes, u64::from(chunk.samples), number));
            }
        }
        chunks.sort_unstable();
        let start = chunks.first().map_or(0, |chunk| chunk.0);
        limit = limit.min(start.saturating_add(span));
        chunks.retain(|chunk| chunk.0.saturating_add(chunk.1) <= limit);

        let clock = Clock::new(movie, video, sound);
        let mut layout = Self {
            lead: (i64::MAX, i64::MIN),
            studied: (start, start),
            ..Self::default()
        };
        let mut gaps: Vec<Vec<Piece>> = Vec::new();
        let mut gap: Vec<Piece> = Vec::new();
        let (mut frames, mut samples) = (0u64, 0u64);
        let mut end = start;
        for (offset, bytes, count, track) in chunks {
            push(&mut gap, Piece::Other(offset.saturating_sub(end)));
            end = end.max(offset.saturating_add(bytes));
            if track == video {
                if !gap.is_empty() {
                    let lead = clock.lead(frames, samples);
                    layout.lead = (layout.lead.0.min(lead), layout.lead.1.max(lead));
                    gaps.push(std::mem::take(&mut gap));
                }
                frames = frames.saturating_add(count);
                layout.studied.1 = end;
            } else if Some(track) == sound {
                samples = samples.saturating_add(count);
                push(
                    &mut gap,
                    Piece::Sound {
                        samples: count,
                        bytes,
                    },
                );
            } else {
                push(&mut gap, Piece::Other(bytes));
            }
        }

        layout.totals = gaps.iter().map(|gap| totals(gap)).collect();
        layout.totals.sort_unstable();
        // How many gaps with other data have a size no other gap has.
        let others = || layout.totals.iter().map(|total| total.1).filter(|&n| n > 0);
        let mut sizes: Vec<u64> = others().collect();
        sizes.sort_unstable();
        let single = sizes.chunk_by(|a, b| a == b).filter(|same| same.len() == 1);
        layout.varied = single.count().saturating_mul(8) > sizes.len();
        layout.totals.dedup();
        sizes.dedup();
        layout.many = sizes.len() > FEW_SIZES;
        layout.longest = gaps.iter().map(|gap| length(gap)).max().unwrap_or(0);
        layout.longest_sound = gaps
            .iter()
            .flatten()
            .filter_map(|piece| match piece {
                Piece::Sound { bytes, .. } => Some(*bytes),
                Piece::Other(_) => None,
            })
            .chain(last_sound(movie, video, sound))
            .max()
            .unwrap_or(0);
        let sound = gaps.iter().map(|gap| sound_bytes(gap)).filter(|&n| n > 0);
        layout.sound_bytes = (sound.clone().min().unwrap_or(1), sound.max().unwrap_or(0));
        gaps.sort_unstable();
        let mut common: Vec<(usize, &Vec<Piece>)> = gaps
            .chunk_by(|a, b| a == b)
            .filter_map(|same| Some((same.len(), same.first()?)))
            .collect();
        common.sort_unstable_by(|a, b| b.cmp(a));
        common.truncate(MAX_GAPS);
        layout.gaps = common.into_iter().map(|(_, gap)| gap.clone()).collect();
        layout
    }

    /// How a gap with `samples` of sound and `other` unexplained bytes fits.
    pub(crate) fn fit(&self, samples: u64, other: u64) -> Fit {
        if self.totals.binary_search(&(samples, other)).is_ok() {
            return Fit::Known;
        }
        let others = || self.totals.iter().map(|total| total.1).filter(|&n| n > 0);
        // A short reference has not seen the shortest and longest yet.
        let least = others().min().unwrap_or(0) >> 1;
        let most = others().max().unwrap_or(0).saturating_mul(2);
        let sound = samples == 0 || self.usual_sound(samples);
        if self.varied && sound && least <= other && other <= most {
            Fit::Possible
        } else {
            Fit::Unknown
        }
    }

    /// Whether a gap with `other` unexplained bytes that fits like `fit` may
    /// still be the edge of something else, because its size says little.
    pub(crate) fn may_hide(&self, fit: Fit, other: u64) -> bool {
        other > 0 && (fit == Fit::Possible || self.many)
    }

    /// Whether the reference has gaps with this many samples of sound, or
    /// with fewer and with more.
    pub(crate) fn usual_sound(&self, samples: u64) -> bool {
        let counts = || self.totals.iter().map(|total| total.0).filter(|&n| n > 0);
        counts().min() <= Some(samples) && Some(samples) <= counts().max()
    }

    /// Whether data without sound of this length could as well be a stretch
    /// of sound that is damaged.
    pub(crate) fn like_sound(&self, bytes: u64) -> bool {
        (self.sound_bytes.0..=self.sound_bytes.1).contains(&bytes)
    }

    /// Whether another common gap is as long as `gap`, so that the length
    /// does not tell which of them it is.
    pub(crate) fn ambiguous(&self, gap: &[Piece]) -> bool {
        let same = |other: &&Vec<Piece>| other.as_slice() != gap && length(other) == length(gap);
        self.gaps.iter().any(|other| same(&other))
    }

    /// How `other` unexplained bytes fit in a gap with any amount of sound.
    pub(crate) fn fit_any(&self, other: u64) -> Fit {
        if self.totals.iter().any(|total| total.1 == other) {
            Fit::Known
        } else {
            self.fit(0, other)
        }
    }

    /// How common a gap with this much sound is: 0 for the most common.
    pub(crate) fn rank(&self, samples: u64) -> Option<usize> {
        self.gaps.iter().position(|gap| totals(gap).0 == samples)
    }
}

/// How many bytes a gap has.
fn length(gap: &[Piece]) -> u64 {
    gap.iter().fold(0, |sum, piece| {
        sum.saturating_add(match piece {
            Piece::Sound { bytes, .. } | Piece::Other(bytes) => *bytes,
        })
    })
}

/// How many of them are sound.
fn sound_bytes(gap: &[Piece]) -> u64 {
    gap.iter().fold(0, |sum, piece| match piece {
        Piece::Sound { bytes, .. } => sum.saturating_add(*bytes),
        Piece::Other(_) => sum,
    })
}

/// How many bytes of sound follow the last video.
fn last_sound(movie: &Movie, video: usize, sound: Option<usize>) -> Option<u64> {
    let end = |chunk: &crate::index::Chunk| chunk.offset.saturating_add(chunk.bytes);
    let last = movie
        .tracks
        .get(video)?
        .table
        .chunks
        .iter()
        .map(end)
        .max()?;
    let chunks = &movie.tracks.get(sound?)?.table.chunks;
    let after = chunks.iter().filter(|chunk| chunk.offset >= last);
    Some(after.fold(0, |sum, chunk| sum.saturating_add(chunk.bytes)))
}

/// Sound samples and other bytes in a gap.
pub(crate) fn totals(gap: &[Piece]) -> (u64, u64) {
    gap.iter()
        .fold((0u64, 0u64), |(sound, other), piece| match piece {
            Piece::Sound { samples, .. } => (sound.saturating_add(*samples), other),
            Piece::Other(bytes) => (sound, other.saturating_add(*bytes)),
        })
}

/// Adds a piece, joined with one of its kind before it.
fn push(gap: &mut Vec<Piece>, piece: Piece) {
    match (gap.last_mut(), piece) {
        (_, Piece::Other(0)) => {}
        (Some(Piece::Other(bytes)), Piece::Other(more)) => *bytes = bytes.saturating_add(more),
        (
            Some(Piece::Sound { samples, bytes }),
            Piece::Sound {
                samples: more,
                bytes: longer,
            },
        ) => {
            *samples = samples.saturating_add(more);
            *bytes = bytes.saturating_add(longer);
        }
        _ => gap.push(piece),
    }
}

/// Turns counts of frames and sound samples into time.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Clock {
    frame: (u32, u32),
    sample: (u32, u32),
}

impl Clock {
    pub(crate) fn new(movie: &Movie, video: usize, sound: Option<usize>) -> Self {
        let rate = |number: Option<usize>| {
            let track = number.and_then(|number| movie.tracks.get(number));
            track.map_or((0, 1), |track| {
                (common_time(&track.table.times).0, track.timescale)
            })
        };
        Self {
            frame: rate(Some(video)),
            sample: rate(sound),
        }
    }

    /// How far `samples` of sound are ahead of `frames` of video, in
    /// microseconds.
    pub(crate) fn lead(&self, frames: u64, samples: u64) -> i64 {
        micros(samples, self.sample).saturating_sub(micros(frames, self.frame))
    }

    /// How long `frames` of video last, in microseconds.
    pub(crate) fn video(&self, frames: u64) -> i64 {
        micros(frames, self.frame)
    }
}

fn micros(count: u64, (each, scale): (u32, u32)) -> i64 {
    let ticks = u128::from(count)
        .saturating_mul(u128::from(each))
        .saturating_mul(1_000_000);
    i64::try_from(ticks.checked_div(u128::from(scale)).unwrap_or(0)).unwrap_or(i64::MAX)
}
