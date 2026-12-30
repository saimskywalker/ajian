//! From what was found to a new file.

use std::io::Write;
use std::ops::ControlFlow;

use ajian_formats::Measure;
use ajian_io::ReadAt;

use crate::aac::Aac;
use crate::boxes::{dig, put32};
use crate::index::{Chunk, Edit, Movie, Sizes, Table, Track, common_time, pcm_frame, rescale};
use crate::locate::{self, Parts};
use crate::nal::{Video, any_video};
use crate::reader::{Reader, to_u64};
use crate::reference::{Audio, Reference, Sound, aac_config};
use crate::report::{Guess, Method, Report, SoundReport, VideoReport};
use crate::walk::{Walked, holes, walk};
use crate::{Error, Limits, Progress, Stage};

/// How much is copied at a time.
const COPY: usize = 1 << 20;
/// Normal speed in an edit list.
const NORMAL: u32 = 0x1_0000;
/// How many frames at the start must fail before an index counts as that of
/// another recording.
const LEAD_IN: usize = 3;
/// The most frames a decoder may hold back to put them in display order.
const MAX_DELAY: usize = 16;

/// How many bytes may be handled to see whether media that the reference does
/// not fit is video at all.
const LAST_LOOK: u64 = 64 << 20;

/// A repair that is ready to be written.
pub struct Plan {
    /// Everything before the media.
    head: Vec<u8>,
    /// Which parts of the input follow, in order.
    pieces: Vec<(u64, u64)>,
    /// The new `moov` box.
    index: Vec<u8>,
    /// What it must say when it is read back.
    movie: Movie,
    report: Report,
}

/// Takes a piece of media and its place in the output.
type Visit<'a> = &'a mut dyn FnMut(u64, &[u8]) -> Result<(), Error>;
type OnProgress<'a> = &'a mut dyn FnMut(Progress) -> ControlFlow<()>;

impl Plan {
    /// Works out how to repair the recording in `broken`. Only reads.
    pub fn new(
        broken: &dyn ReadAt,
        reference: Option<&dyn ReadAt>,
        limits: &Limits,
        progress: &mut dyn FnMut(Progress) -> ControlFlow<()>,
    ) -> Result<Self, Error> {
        let mut reader = Reader::bounded(broken);
        let parts = locate::locate(&mut reader, limits.max_index, limits.max_samples);
        fail_on_read_error(&mut reader)?;
        let mut parts = parts?;
        let mut start = None;
        if let Some(movie) = parts.movie.take() {
            let max = limits.max_samples;
            let kept = keep_index(broken, &mut reader, &parts, movie, max, progress);
            // What could not be read looks damaged, so this comes first.
            fail_on_read_error(&mut reader)?;
            match kept? {
                Kept::Whole(plan) => return Ok(*plan),
                Kept::Start(plan) => start = Some(*plan),
                Kept::Nothing => {}
            }
        }
        let Some(reference) = reference else {
            return start.ok_or(Error::ReferenceNeeded);
        };
        let rebuilt = Self::rebuild(broken, reference, &parts, limits, progress);
        let Some(mut start) = start else {
            return rebuilt;
        };
        let why = match rebuilt {
            Ok(plan) if plan.is_worth_more_than(&start) => return Ok(plan),
            Ok(_) => Guess::RebuildGivesLittle,
            Err(
                Error::UnusableReference(_)
                | Error::ReferenceMismatch(_)
                | Error::NoVideo
                | Error::CheckFailed(_)
                | Error::Unsupported(_),
            ) => Guess::ReferenceNotUsed,
            Err(error) => return Err(error),
        };
        start.report.guesses.push(why);
        Ok(start)
    }

    /// Whether this new index gives more than `start`, the part of the
    /// recording that its own index fits.
    fn is_worth_more_than(&self, start: &Self) -> bool {
        let frames = |plan: &Self| plan.report.video.as_ref().map_or(0, |video| video.frames);
        // How long there is something to see, and something to hear.
        let worth = |plan: &Self| {
            let video = plan.report.video.as_ref();
            let sound = match plan.report.sound {
                SoundReport::Found { duration_ms, .. } => duration_ms,
                _ => 0,
            };
            sound.saturating_add(video.map_or(0, |video| video.duration_ms))
        };
        // The start has the times of the recording itself. A little more is
        // no reason to give them up for a guess.
        let guessed = self.report.guesses.iter().any(|guess| {
            matches!(
                guess,
                Guess::AverageFrameRate
                    | Guess::FrameRateFromSound
                    | Guess::DisplayOrder
                    | Guess::SoundStart
            )
        });
        let least = if guessed { worth(start) / 10 } else { 0 };
        frames(self) > frames(start) && worth(self) > worth(start).saturating_add(least)
    }

    /// Works out a new index with the help of `reference`.
    fn rebuild(
        broken: &dyn ReadAt,
        reference: &dyn ReadAt,
        parts: &Parts,
        limits: &Limits,
        progress: OnProgress<'_>,
    ) -> Result<Self, Error> {
        let mut good = Reader::bounded(reference);
        let good_parts = locate::locate(&mut good, limits.max_index, limits.max_samples);
        fail_on_read_error(&mut good)?;
        let good_parts = good_parts.map_err(|error| match error {
            Error::Unsupported(why) => Error::UnusableReference(why),
            error => error,
        })?;
        let movie = good_parts.movie.ok_or_else(|| {
            Error::UnusableReference("it has no readable index itself".to_owned())
        })?;
        let learned = Reference::learn(movie, reference, &mut good, progress);
        fail_on_read_error(&mut good)?;
        let learned = learned?;

        let max_samples = usize::try_from(limits.max_samples).unwrap_or(usize::MAX);
        // The search for an index must not take from the work allowed here.
        let mut reader = Reader::bounded(broken);
        let walked = walk(
            &learned,
            &mut reader,
            &parts.media,
            max_samples,
            false,
            progress,
        );
        fail_on_read_error(&mut reader)?;
        let (walked, video) = walked?;
        // Nothing can be read any more with one whose work is used up, and a
        // recording that does not match uses up a lot. There is no asking to
        // stop from here on, so this one may do little.
        let mut reader = Reader::new(broken, LAST_LOOK);
        let matches = matches_reference(&learned, &walked, &video, &mut reader, parts);
        fail_on_read_error(&mut reader)?;
        matches?;
        let head = if parts.ftyp.is_empty() {
            good_parts.ftyp
        } else {
            parts.ftyp.clone()
        };
        let disputed = video.conflict.is_some();
        build(learned, walked, &parts.media, head, disputed)
    }

    /// What the repaired file will be. True once [`Plan::check`] passed.
    #[must_use]
    pub fn report(&self) -> &Report {
        &self.report
    }

    /// Writes the repaired file to `out`. `broken` is the source the plan
    /// was made from.
    pub fn write(
        &self,
        broken: &dyn ReadAt,
        out: &mut dyn Write,
        progress: &mut dyn FnMut(Progress) -> ControlFlow<()>,
    ) -> Result<(), Error> {
        out.write_all(&self.head).map_err(Error::Write)?;
        self.copy_media(broken, Stage::Writing, progress, &mut |_, piece| {
            out.write_all(piece).map_err(Error::Write)
        })?;
        out.write_all(&self.index).map_err(Error::Write)
    }

    /// Hands the media in `broken` piece by piece to `visit`, with the place
    /// each piece has in the output.
    fn copy_media(
        &self,
        broken: &dyn ReadAt,
        stage: Stage,
        progress: OnProgress<'_>,
        visit: Visit<'_>,
    ) -> Result<(), Error> {
        let total = self.report.used_bytes;
        let mut buffer = vec![0u8; COPY];
        let mut done = 0u64;
        let mut told = None;
        let mut to = to_u64(self.head.len());
        for &(offset, len) in &self.pieces {
            let mut at = 0u64;
            while at < len {
                if told.is_none_or(|told| done.saturating_sub(told) >= 8 << 20) {
                    told = Some(done);
                    let report = Progress { stage, done, total };
                    if progress(report).is_break() {
                        return Err(Error::Cancelled);
                    }
                }
                let want = usize::try_from(len.saturating_sub(at)).map_or(COPY, |n| n.min(COPY));
                let piece = buffer.get_mut(..want).unwrap_or_default();
                broken.read_exact_at(offset.saturating_add(at), piece)?;
                visit(to, piece)?;
                let step = to_u64(want);
                at = at.saturating_add(step);
                to = to.saturating_add(step);
                done = done.saturating_add(step);
            }
        }
        Ok(())
    }

    /// Reads the repaired file back from `output` and checks that it holds
    /// together: its structure is whole, its index says what was planned,
    /// and its media is byte for byte that of `broken`.
    pub fn check(
        &self,
        broken: &dyn ReadAt,
        output: &dyn ReadAt,
        progress: &mut dyn FnMut(Progress) -> ControlFlow<()>,
    ) -> Result<(), Error> {
        let failed = |why: &str| Err(Error::CheckFailed(why.to_owned()));
        let size = output.size();
        if measure(output) != (Measure::Complete { len: size }) || size != self.report.output_bytes
        {
            return failed("its structure is not whole");
        }
        let mut reader = Reader::bounded(output);
        let start = to_u64(self.head.len()).saturating_add(self.report.used_bytes);
        let index = locate::read(&mut reader, start, to_u64(self.index.len()));
        fail_on_read_error(&mut reader)?;
        if index != self.index || !reads_back(&index, &self.movie) {
            return failed("its index does not read back as it was written");
        }
        let mut copy = vec![0u8; COPY];
        self.copy_media(broken, Stage::Checking, progress, &mut |at, piece| {
            let copy = copy.get_mut(..piece.len()).unwrap_or_default();
            output.read_exact_at(at, copy)?;
            if copy == piece {
                Ok(())
            } else {
                failed("its media differs from the broken file")
            }
        })
    }
}

/// Whether the `moov` box in `index` says what `movie` does.
fn reads_back(index: &[u8], movie: &Movie) -> bool {
    let read = Movie::read(index.get(8..).unwrap_or_default().to_vec(), u64::MAX);
    read.is_ok_and(|read| {
        read.tracks.len() == movie.tracks.len()
            && read.tracks.iter().zip(&movie.tracks).all(|(a, b)| {
                a.table == b.table && a.timescale == b.timescale && a.edits == b.edits
            })
    })
}

fn fail_on_read_error(reader: &mut Reader<'_>) -> Result<(), Error> {
    reader
        .error
        .take()
        .map_or(Ok(()), |error| Err(Error::Read(error)))
}

/// Follows the structure of the MP4 file in `source`.
fn measure(source: &dyn ReadAt) -> Measure {
    ajian_formats::all()
        .iter()
        .find(|format| format.extension() == "mp4")
        .map_or(Measure::NoMatch, |format| {
            format.measure(source, 0, source.size())
        })
}

/// What following the samples of one track told.
#[derive(Default)]
struct Checked {
    /// Samples that do not hold together, and those of them with good ones
    /// after them.
    bad: u64,
    damaged: u64,
    /// Where the first of the bad ones at the end starts and ends.
    trailing: Option<(u64, u64)>,
    /// Where the last good one ends.
    good_until: Option<u64>,
}

impl Checked {
    fn add(&mut self, offset: u64, end: u64, holds: bool) {
        if holds {
            self.damaged = self.bad;
            self.trailing = None;
            self.good_until = Some(end);
        } else {
            self.bad = self.bad.saturating_add(1);
            self.trailing.get_or_insert((offset, end));
        }
    }
}

/// What a recording's own index is good for.
enum Kept {
    /// It fits the media, up to where the recording ends.
    Whole(Box<Plan>),
    /// It fits the start, and then other media follows.
    Start(Box<Plan>),
    /// It does not fit the media, so it is no better than none.
    Nothing,
}

/// Whether `from..to` holds nothing but zeros.
fn zeros(
    reader: &mut Reader<'_>,
    from: u64,
    to: u64,
    tell: &mut dyn FnMut(u64) -> Result<(), Error>,
) -> Result<bool, Error> {
    let mut at = from;
    while at < to {
        tell(at)?;
        let left = usize::try_from(to.saturating_sub(at)).unwrap_or(usize::MAX);
        let piece = reader.peek(at, left.min(64 << 10));
        if piece.is_empty() || piece.iter().any(|&byte| byte != 0) {
            return Ok(false);
        }
        at = at.saturating_add(to_u64(piece.len()));
    }
    Ok(true)
}

/// Repairs a recording that has a readable index.
fn keep_index(
    broken: &dyn ReadAt,
    reader: &mut Reader<'_>,
    parts: &Parts,
    mut movie: Movie,
    max_samples: u64,
    progress: OnProgress<'_>,
) -> Result<Kept, Error> {
    let size = reader.size();
    let counts = |movie: &Movie| -> Vec<u64> {
        let tracks = movie.tracks.iter();
        tracks.map(|track| track.table.sizes.count()).collect()
    };
    let before = counts(&movie);
    for track in &movie.tracks {
        let entry = track.entry();
        let kinds = track.descriptions();
        if kinds.iter().any(|bx| matches!(&bx.kind, b"encv" | b"enca")) {
            return Err(Error::Unsupported("it is encrypted".to_owned()));
        }
        if matches!(track.table.sizes, Sizes::Fixed { written: 1, .. })
            && &track.handler == b"soun"
            && entry.as_ref().and_then(pcm_frame).is_none()
        {
            return Err(Error::Unsupported(
                "its sound is in an old QuickTime format".to_owned(),
            ));
        }
    }
    let chunks = movie.tracks.iter().flat_map(|track| &track.table.chunks);
    let last = chunks.map(|c| c.offset.saturating_add(c.bytes)).max();
    let whole = last.is_some_and(|last| last <= size)
        && matches!(measure(broken), Measure::Complete { .. });
    for track in &mut movie.tracks {
        track.table.cut(1, size);
    }

    // Space the camera reserved but never wrote reads as zeros or as older
    // data. The frames at the end that do not hold together are dropped.
    let mut limit = size;
    let mut damaged = 0u64;
    let mut told = None;
    let mut tell = |offset: u64| {
        if told.is_some_and(|told| offset.abs_diff(told) < 8 << 20) {
            return Ok(());
        }
        told = Some(offset);
        let report = Progress {
            stage: Stage::Reading,
            done: offset,
            total: size,
        };
        match progress(report) {
            ControlFlow::Break(()) => Err(Error::Cancelled),
            ControlFlow::Continue(()) => Ok(()),
        }
    };
    // Where the last video frame that holds together ends.
    let mut good_until = None;
    let mut first_bad = None;
    let mut video_unchecked = false;
    for track in &movie.tracks {
        if &track.handler != b"vide" || track.table.sizes.count() == 0 {
            continue;
        }
        let entries = track.descriptions();
        let videos: Vec<Option<Video>> = entries
            .iter()
            .map(|entry| Video::new(entry.kind, entry.body))
            .collect();
        if track.table.sizes.count() > max_samples {
            return Ok(Kept::Nothing);
        }
        let samples = track.table.placed(usize::MAX);
        let mut state = Checked::default();
        for (number, &(offset, size, entry)) in samples.iter().enumerate() {
            tell(offset)?;
            let end = offset.saturating_add(size);
            let entry = usize::try_from(entry).map_or(0, |entry| entry.saturating_sub(1));
            let holds = match videos.get(entry) {
                _ if size == 0 => true,
                Some(Some(video)) => video.chains(reader, offset, end),
                _ => {
                    // All that can be said of other video is whether it was
                    // written. Without compression, black may be zeros.
                    video_unchecked = true;
                    let raw = entries.get(entry).is_some_and(|bx| &bx.kind == b"raw ");
                    let first = size.min(4096);
                    reader.spend(first);
                    raw || !zeros(reader, offset, offset.saturating_add(first), &mut tell)?
                }
            };
            if reader.spent() {
                return Ok(Kept::Nothing);
            }
            state.add(offset, end, holds);
            if state.good_until.is_none() && number.saturating_add(1) >= LEAD_IN.min(samples.len())
            {
                // The index of another recording, left on the card.
                return Ok(Kept::Nothing);
            }
        }
        damaged = damaged.saturating_add(state.damaged);
        first_bad = earlier(first_bad, state.trailing);
        good_until = good_until.max(state.good_until);
        if state.damaged.saturating_mul(2) > to_u64(samples.len()) {
            return Ok(Kept::Nothing);
        }
    }

    // The same for sound, as far as its frames can be recognised.
    let mut sound_guess = None;
    for track in &movie.tracks {
        if &track.handler != b"soun" || track.table.sizes.count() == 0 {
            continue;
        }
        let decoders = track.descriptions().into_iter().map(|entry| {
            let compressed = &entry.kind == b"mp4a" && track.table.sizes.count() <= max_samples;
            Aac::new(aac_config(&entry).filter(|_| compressed)?)
        });
        let Some(decoders) = decoders.collect::<Option<Vec<Aac>>>() else {
            sound_guess = sound_guess.or(Some(Guess::SoundNotChecked));
            continue;
        };
        let samples = track.table.placed(usize::MAX);
        let mut state = Checked::default();
        for &(offset, size, entry) in &samples {
            tell(offset)?;
            let entry = usize::try_from(entry).map_or(0, |entry| entry.saturating_sub(1));
            let Some(aac) = decoders.get(entry) else {
                continue;
            };
            let (frame, read) = aac.frame(reader.peek(offset, aac.max_len()));
            reader.spend(to_u64(read));
            if reader.spent() {
                break;
            }
            let holds = frame.is_some_and(|frame| to_u64(frame.len) == size);
            state.add(offset, offset.saturating_add(size), holds);
        }
        if reader.spent() {
            sound_guess = sound_guess.or(Some(Guess::SoundNotChecked));
            continue;
        }
        // Damage, or an encoder that uses parts of AAC that are not
        // understood here.
        if state.bad.saturating_mul(2) > to_u64(samples.len()) {
            sound_guess = Some(Guess::SoundUnlikeAac);
            continue;
        }
        damaged = damaged.saturating_add(state.damaged);
        match state.trailing {
            Some(bad) if Some(bad.0) >= good_until => first_bad = earlier(first_bad, Some(bad)),
            Some(_) => damaged = damaged.saturating_add(state.bad.saturating_sub(state.damaged)),
            None => {}
        }
    }
    // Space that was never written, or the end of the file, may follow the
    // first bad sample. Anything else means that the index does not fit what
    // is there.
    let mut other_media = false;
    if let Some((from, to)) = first_bad {
        limit = from;
        let chunks = movie.tracks.iter().flat_map(|track| &track.table.chunks);
        let end = chunks.map(|c| c.offset.saturating_add(c.bytes)).max();
        other_media = !zeros(reader, to, end.unwrap_or(to), &mut tell)?;
        damaged = damaged.saturating_add(u64::from(other_media));
    }
    // Zeros right before the first bad frame were never written either.
    if limit < size
        && let Some(from) = good_until.filter(|&from| from < limit)
        && zeros(reader, from, limit, &mut tell)?
    {
        limit = from;
    }
    if whole && limit == size {
        let why = if damaged > 0 {
            format!("its index is whole, but {damaged} of its samples are damaged")
        } else if sound_guess == Some(Guess::SoundUnlikeAac) {
            "its index is whole, but most of its sound does not have the expected form".to_owned()
        } else {
            let what = match (video_unchecked, sound_guess.is_some()) {
                (true, true) => "video and sound",
                (true, false) => "video",
                (false, true) => "sound",
                (false, false) => return Err(Error::NothingToRepair),
            };
            format!("its index is whole, but its {what} could not be checked for damage")
        };
        return Err(Error::Unsupported(why));
    }
    let scale = movie.timescale;
    for track in &mut movie.tracks {
        track.table.cut(1, limit);
        let media = track.table.shown_until();
        for edit in &mut track.edits {
            if let Some(start) = edit.start {
                let left = rescale(media.saturating_sub(start), track.timescale, scale);
                edit.duration = edit.duration.min(left);
            }
        }
    }
    let used: u64 = movie
        .tracks
        .iter()
        .fold(0, |n, track| n.saturating_add(track.table.bytes()));
    // Sharing bytes between tracks is possible on paper only, and would let
    // a small file ask for a huge one.
    if used == 0 || used > size {
        return Ok(Kept::Nothing);
    }
    let after = counts(&movie);
    let mut counted = movie.tracks.iter().zip(before.iter().zip(&after));
    if counted
        .any(|(track, (&before, &after))| &track.handler == b"vide" && before > 0 && after == 0)
    {
        return Ok(Kept::Nothing);
    }

    let mut report = Report {
        method: Method::KeptIndex,
        video: None,
        sound: SoundReport::NotRecorded,
        media_bytes: parts.media.iter().fold(0, |n, (from, to)| {
            n.saturating_add(to.saturating_sub(*from))
        }),
        used_bytes: used,
        damaged_places: damaged,
        skipped_bytes: 0,
        tail_bytes: 0,
        last_frame_cut: after != before,
        stopped_early: false,
        guesses: Vec::new(),
        output_bytes: 0,
    };
    report.skipped_bytes = report.media_bytes.saturating_sub(used);
    if video_unchecked {
        report.guesses.push(Guess::VideoNotChecked);
    }
    report.guesses.extend(sound_guess);
    if movie.tracks.iter().any(Track::has_details) {
        report.guesses.push(Guess::DetailsLeftOut);
    }
    for (track, &recorded) in movie.tracks.iter().zip(&before) {
        let samples = track.table.sizes.count();
        let duration_ms = rescale(track.table.duration(), track.timescale, 1000);
        let Some(entry) = track.entry() else { continue };
        if &track.handler == b"vide" && report.video.is_none() {
            let size = |at| crate::boxes::be16(entry.body, at).map_or(0, u32::from);
            report.video = Some(VideoReport {
                codec: codec_name(&entry.kind),
                frames: samples,
                keyframes: track
                    .table
                    .sync
                    .as_ref()
                    .map_or(samples, |sync| to_u64(sync.len())),
                duration_ms,
                width: size(24),
                height: size(26),
            });
        } else if &track.handler == b"soun" && report.sound == SoundReport::NotRecorded {
            report.sound = if samples > 0 {
                SoundReport::Found {
                    codec: codec_name(&entry.kind),
                    samples,
                    duration_ms,
                }
            } else if recorded > 0 {
                SoundReport::NotFound {
                    reason: "all of it lies in the part that is missing".to_owned(),
                }
            } else {
                SoundReport::NotRecorded
            };
        }
    }
    // An index too odd to be written again is no better than none.
    let Ok(plan) = finish(movie, parts.ftyp.clone(), report, true) else {
        return Ok(Kept::Nothing);
    };
    Ok(if other_media {
        Kept::Start(Box::new(plan))
    } else {
        Kept::Whole(Box::new(plan))
    })
}

/// The place that comes first, of those there are.
fn earlier(a: Option<(u64, u64)>, b: Option<(u64, u64)>) -> Option<(u64, u64)> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

fn codec_name(kind: &[u8; 4]) -> String {
    match kind {
        b"avc1" | b"avc3" => "H.264".to_owned(),
        b"hvc1" | b"hev1" => "H.265".to_owned(),
        b"mp4a" => "AAC".to_owned(),
        b"sowt" | b"twos" | b"lpcm" | b"ipcm" | b"in24" | b"in32" | b"fl32" | b"raw " => {
            "PCM".to_owned()
        }
        kind => kind.escape_ascii().to_string(),
    }
}

/// Refuses when what was found speaks against the reference.
fn matches_reference(
    reference: &Reference,
    walked: &Walked,
    video: &Video,
    reader: &mut Reader<'_>,
    parts: &Parts,
) -> Result<(), Error> {
    // Where the recording starts with a picture that contradicts the
    // reference, that is the clearest reason for whatever else speaks against
    // it.
    let conflict = video.conflict.as_ref().filter(|_| !walked.agrees);
    let starts = walked.starts_disputed == Some(true);
    let clearest = conflict.filter(|_| starts);
    let mismatch = |why: String| {
        let why = clearest.map_or(why, |conflict| conflict.why.clone());
        Err(Error::ReferenceMismatch(why))
    };
    let frames = walked.video_sizes.len();
    // Damaged places and space that was reserved may hold parts of another
    // video, whose sets say nothing about this recording. It is refused only
    // when they cannot be from there: when nothing else is found, or when the
    // recording starts with them, there are several, and they come with more
    // than three quarters of the frames. Otherwise the report has a doubt.
    if let Some(conflict) = conflict {
        let most = walked.undisputed.saturating_mul(4) < frames;
        if walked.undisputed == 0 || (conflict.pictures >= 2 && starts && most) {
            return mismatch(conflict.why.clone());
        }
    }
    if frames == 0 {
        let video = parts.media.iter().any(|&(at, _)| any_video(reader, at));
        return if video {
            mismatch(
                "the recording holds video, but not with the codec and settings of the reference"
                    .to_owned(),
            )
        } else if reader.spent() {
            mismatch("no video was found that fits it, and there may be none".to_owned())
        } else {
            Err(Error::NoVideo)
        };
    }
    if frames >= 8 && reference.numbered && walked.jumps.saturating_mul(10) > frames {
        return mismatch("the frame numbers only make sense with other codec settings".to_owned());
    }
    if walked.sliced_otherwise.saturating_mul(2) > frames {
        return mismatch(
            "the pictures are divided differently, so their size is probably different".to_owned(),
        );
    }
    let used: u64 = walked.runs.iter().map(|run| run.bytes).sum();
    if walked.damaged_bytes > used {
        return mismatch("less than half of the recording can be read with it".to_owned());
    }
    Ok(())
}

/// Builds the plan for a recording whose media was walked. `disputed` says that
/// some of it needs other settings than the reference's.
fn build(
    reference: Reference,
    mut walked: Walked,
    ranges: &[(u64, u64)],
    head: Vec<u8>,
    disputed: bool,
) -> Result<Plan, Error> {
    let lost = || Error::CheckFailed("its index could not be written".to_owned());
    let mut guesses = Vec::new();
    let Reference {
        mut movie,
        video_track,
        video,
        audio,
        others,
        frame_time,
        total_time,
        steady,
        proved,
        numbered,
        step,
        ..
    } = reference;
    // Frames that are not there although nothing between the others looks
    // damaged.
    let missing = step
        .map_or(0, |step| holes(&walked.order, step, &walked.skipped_at))
        .max(if numbered { to_u64(walked.jumps) } else { 0 });
    let damaged = walked.skips.saturating_add(missing);
    let chunks = |audio: bool| -> Vec<Chunk> {
        walked
            .runs
            .iter()
            .filter(|run| run.audio == audio)
            .map(|run| Chunk {
                offset: run.offset,
                samples: run.samples,
                bytes: run.bytes,
                entry: 1,
            })
            .collect()
    };
    let video_chunks = chunks(false);
    let sound_chunks = chunks(true);

    // Sound first: its length may decide the frame rate.
    let mut sound = SoundReport::NotRecorded;
    let mut sound_track = None;
    let mut late = None;
    match audio {
        Some(Err(reason)) => {
            sound = SoundReport::NotFound {
                reason: reason.to_owned(),
            };
        }
        Some(Ok(_)) if sound_chunks.is_empty() => {
            sound = SoundReport::NotFound {
                reason: "no sound was found between the video frames".to_owned(),
            };
        }
        Some(Ok(audio)) => {
            let track = movie.tracks.get(audio.track).ok_or_else(lost)?;
            let video = movie.tracks.get(video_track).ok_or_else(lost)?;
            late = Some(Late::learn(video, track, movie.timescale));
            let track = new_sound(track, &audio, sound_chunks, &mut walked, movie.timescale);
            sound = SoundReport::Found {
                codec: track
                    .entry()
                    .map_or_else(String::new, |entry| codec_name(&entry.kind)),
                samples: track.table.sizes.count(),
                duration_ms: rescale(track.table.duration(), track.timescale, 1000),
            };
            sound_track = Some(track);
        }
        None => {}
    }

    let mut track = movie.tracks.get(video_track).cloned().ok_or_else(lost)?;
    let frames = u32::try_from(walked.video_sizes.len()).map_err(|_| lost())?;
    let mut each = frame_time;
    if steady {
        guesses.push(Guess::ConstantFrameRate);
    } else {
        let clean = damaged == 0 && walked.unsure == 0;
        let (length, scale, count) = match sound_track.as_ref().filter(|_| clean) {
            Some(sound) => {
                guesses.push(Guess::FrameRateFromSound);
                (sound.table.duration(), sound.timescale, u64::from(frames))
            }
            None => {
                guesses.push(Guess::AverageFrameRate);
                (total_time.0, track.timescale, total_time.1)
            }
        };
        // A finer time scale keeps the rounding of one frame from adding up.
        if let Some(finer) = track.timescale.checked_mul(1000) {
            track.timescale = finer;
        }
        each = rescale(length, scale, track.timescale)
            .checked_div(count)
            .and_then(|each| u32::try_from(each).ok())
            .ok_or_else(lost)?;
    }
    let each = each.max(1);

    // Display order.
    track.edits = Vec::new();
    let had_delays = track.table.delays.is_some();
    let mut delays = None;
    // How long after the start of the media the first frame is shown.
    let mut held = 0u64;
    if video.order_known() {
        match display_delays(&walked.order, each) {
            Some((_, 0)) => {}
            Some((list, delay)) => {
                delays = Some((0, list));
                held = u64::from(delay).saturating_mul(u64::from(each));
            }
            None => guesses.push(Guess::DisplayOrder),
        }
    } else if had_delays {
        guesses.push(Guess::DisplayOrder);
    }
    // An edit list takes back the delay that reordering causes, except for
    // what the reference leaves of it.
    let kept = late
        .as_ref()
        .map_or(0, |late| late.kept(held, track.timescale));
    if late.is_some_and(|late| late.differs(kept, track.timescale)) {
        guesses.push(Guess::SoundStart);
    }
    if held > kept {
        let length = u64::from(frames).saturating_mul(u64::from(each));
        track.edits.push(Edit {
            duration: rescale(
                length.saturating_add(kept),
                track.timescale,
                movie.timescale,
            ),
            start: Some(held.saturating_sub(kept)),
            rate: NORMAL,
        });
    }
    if walked.sync.is_empty() {
        walked.sync.push(1);
        guesses.push(Guess::NoKeyframe);
    }
    let keyframes = to_u64(walked.sync.len());
    track.table = Table {
        sizes: Sizes::Each(std::mem::take(&mut walked.video_sizes)),
        chunks: video_chunks,
        times: vec![(frames, each)],
        delays,
        sync: (keyframes < u64::from(frames)).then(|| std::mem::take(&mut walked.sync)),
    };
    if disputed {
        guesses.push(Guess::SettingsDisputed);
    } else if !walked.confirmed {
        guesses.push(Guess::SettingsNotConfirmed);
    }
    if turned(&track.template).unwrap_or(false) {
        guesses.push(Guess::Rotation);
    }
    if others {
        guesses.push(Guess::OtherTracksLeftOut);
    }
    if !proved {
        guesses.push(Guess::ReferenceUneven);
    }
    if walked.last_sound {
        guesses.push(Guess::LastSound);
    }
    if walked.unsure > 0 {
        guesses.push(Guess::UnusualGaps);
    }
    let doubt = damaged > 0 || walked.unsure > 0 || walked.drifts;
    if doubt && sound_track.is_some() {
        guesses.push(Guess::SoundMayDrift);
    }

    let (width, height) = video.dimensions();
    let media_bytes = ranges.iter().fold(0u64, |n, (from, to)| {
        n.saturating_add(to.saturating_sub(*from))
    });
    let used_bytes = walked
        .runs
        .iter()
        .fold(0u64, |n, run| n.saturating_add(run.bytes));
    let report = Report {
        method: Method::Rebuilt,
        video: Some(VideoReport {
            codec: if video.hevc() { "H.265" } else { "H.264" }.to_owned(),
            frames: u64::from(frames),
            keyframes,
            duration_ms: rescale(track.table.duration(), track.timescale, 1000),
            width,
            height,
        }),
        sound,
        media_bytes,
        used_bytes,
        damaged_places: damaged,
        skipped_bytes: walked.skipped_bytes,
        tail_bytes: media_bytes
            .saturating_sub(used_bytes)
            .saturating_sub(walked.skipped_bytes),
        last_frame_cut: walked.cut,
        stopped_early: walked.limited,
        guesses,
        output_bytes: 0,
    };
    movie.tracks = std::iter::once(track).chain(sound_track).collect();
    finish(movie, head, report, false)
}

/// How sound and picture of the reference start.
struct Late {
    /// How much longer than for the sound there is nothing at first for the
    /// picture, in microseconds. Nothing in the media of a recording tells.
    empty: i64,
    /// How much later than its media starts the first picture is shown, in
    /// the time scale of the video. Less than nothing when frames are left
    /// out at the start, since they take the sound with them.
    shown: i64,
    timescale: u32,
    /// The edit lists do more than set the start.
    cut: bool,
}

impl Late {
    fn learn(video: &Track, sound: &Track, movie_scale: u32) -> Self {
        // How much of nothing comes first, and where the media starts.
        let start = |track: &Track| {
            let mut empty = 0u64;
            for edit in &track.edits {
                match edit.start {
                    None => empty = empty.saturating_add(edit.duration),
                    Some(start) => return (empty, start),
                }
            }
            (empty, 0)
        };
        let (video_empty, video_start) = start(video);
        let micros = |empty: u64| signed(rescale(empty, movie_scale, 1_000_000));
        let played = |track: &Track| track.edits.iter().filter(|e| e.start.is_some()).count();
        Self {
            // The silence at the start of the sound is kept as it is.
            empty: micros(video_empty).saturating_sub(micros(start(sound).0)),
            shown: first_shown(&video.table).saturating_sub(signed(video_start)),
            timescale: video.timescale,
            cut: played(video) > 1 || played(sound) > 1,
        }
    }

    /// How much of `held`, the delay that reordering causes in the new
    /// video, stays there. Only reordering is the same in every recording of
    /// a camera.
    fn kept(&self, held: u64, timescale: u32) -> u64 {
        let shown = u64::try_from(self.shown).unwrap_or(0);
        rescale(shown, self.timescale, timescale).min(held)
    }

    /// Whether the new video, which starts `kept` late, may not start as in
    /// the reference.
    fn differs(&self, kept: u64, timescale: u32) -> bool {
        let shown = signed(rescale(
            self.shown.unsigned_abs(),
            self.timescale,
            1_000_000,
        ));
        let shown = if self.shown < 0 {
            shown.saturating_neg()
        } else {
            shown
        };
        let rest = shown.saturating_sub(signed(rescale(kept, timescale, 1_000_000)));
        // The movie's time scale is often no finer than a millisecond.
        let apart = |micros: i64| micros.unsigned_abs() > 2_000;
        // What is empty counts even where the rest makes up for it.
        apart(self.empty) || apart(self.empty.saturating_add(rest)) || self.cut
    }
}

fn signed(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// When the first frame to be shown is shown, in the track's time scale.
fn first_shown(table: &Table) -> i64 {
    let Some((_, delays)) = &table.delays else {
        return 0;
    };
    let few = MAX_DELAY.saturating_mul(2);
    let each = |list: &[(u32, u32)]| -> Vec<u32> {
        let all = list.iter().flat_map(|&(count, value)| {
            let count = usize::try_from(count).unwrap_or(few).min(few);
            std::iter::repeat_n(value, count)
        });
        all.take(few).collect()
    };
    let mut decoded = 0i64;
    let mut first = None;
    for (delay, time) in each(delays).into_iter().zip(each(&table.times)) {
        let shown = decoded.saturating_add(i64::from(delay.cast_signed()));
        first = Some(first.map_or(shown, |first: i64| first.min(shown)));
        decoded = decoded.saturating_add(i64::from(time));
    }
    first.unwrap_or(0)
}

/// The new sound track, modelled on the reference's.
fn new_sound(
    model: &Track,
    audio: &Audio,
    chunks: Vec<Chunk>,
    walked: &mut Walked,
    movie_scale: u32,
) -> Track {
    let sizes = match audio.sound {
        Sound::Aac { .. } => Sizes::Each(std::mem::take(&mut walked.audio_sizes)),
        Sound::Pcm { frame } => Sizes::Fixed {
            size: frame,
            written: frame,
            count: chunks
                .iter()
                .fold(0, |n, chunk| n.saturating_add(u64::from(chunk.samples))),
        },
    };
    let mut track = model.clone();
    let each = common_time(&model.table.times).0.max(1);
    let count = u32::try_from(sizes.count()).unwrap_or(u32::MAX);
    track.table = Table {
        sizes,
        chunks,
        times: vec![(count, each)],
        delays: None,
        sync: None,
    };
    // Encoders put a moment of silence first, which the reference says to
    // leave out.
    let silence = model.edits.iter().find_map(|edit| edit.start).unwrap_or(0);
    let length = track.table.duration();
    track.edits = if silence > 0 && silence < length {
        vec![Edit {
            duration: rescale(length.saturating_sub(silence), track.timescale, movie_scale),
            start: Some(silence),
            rate: NORMAL,
        }]
    } else {
        Vec::new()
    };
    track
}

/// How much later than decoded each frame is shown, from keys that sort the
/// frames into display order, and by how many frames all are held back.
/// `None` when no decoder could show them in that order.
fn display_delays(keys: &[(u32, i64)], each: u32) -> Option<(Vec<(u32, u32)>, u32)> {
    let mut shown: Vec<usize> = (0..keys.len()).collect();
    shown.sort_by_key(|&frame| keys.get(frame));
    let mut rank = vec![0usize; keys.len()];
    let mut hold = 0usize;
    for (place, &frame) in shown.iter().enumerate() {
        *rank.get_mut(frame)? = place;
        hold = hold.max(frame.saturating_sub(place));
    }
    if hold > MAX_DELAY {
        return None;
    }
    let mut out: Vec<(u32, u32)> = Vec::new();
    for (frame, &place) in rank.iter().enumerate() {
        let later = place.checked_add(hold)?.checked_sub(frame)?;
        let later = u32::try_from(later).ok()?.checked_mul(each)?;
        match out.last_mut() {
            Some(last) if last.1 == later => last.0 = last.0.checked_add(1)?,
            _ => out.push((1, later)),
        }
    }
    Some((out, u32::try_from(hold).ok()?))
}

/// Whether the track's picture is shown turned or mirrored.
fn turned(template: &[u8]) -> Option<bool> {
    let tkhd = dig(template, &[b"tkhd"])?;
    let at = if *tkhd.first()? == 1 { 52usize } else { 40 };
    let matrix = tkhd.get(at..at.checked_add(20)?)?;
    let straight = [NORMAL, 0, 0, 0, NORMAL];
    Some(
        matrix
            .chunks_exact(4)
            .zip(straight)
            .any(|(have, want)| have != want.to_be_bytes()),
    )
}

/// Lays out the new file: `ftyp`, the media in the order it was recorded,
/// and the index.
fn finish(
    mut movie: Movie,
    mut head: Vec<u8>,
    mut report: Report,
    whole: bool,
) -> Result<Plan, Error> {
    let used = report.used_bytes;
    match u32::try_from(used.saturating_add(8)) {
        Ok(size) => {
            put32(&mut head, size);
            head.extend_from_slice(b"mdat");
        }
        Err(_) => {
            put32(&mut head, 1);
            head.extend_from_slice(b"mdat");
            head.extend_from_slice(&used.saturating_add(16).to_be_bytes());
        }
    }
    let mut chunks: Vec<&mut Chunk> = movie
        .tracks
        .iter_mut()
        .flat_map(|track| track.table.chunks.iter_mut())
        .collect();
    chunks.sort_by_key(|chunk| chunk.offset);
    let mut pieces: Vec<(u64, u64)> = Vec::new();
    let mut to = to_u64(head.len());
    for chunk in chunks {
        match pieces.last_mut() {
            Some(last) if last.0.saturating_add(last.1) == chunk.offset => {
                last.1 = last.1.saturating_add(chunk.bytes);
            }
            _ => pieces.push((chunk.offset, chunk.bytes)),
        }
        chunk.offset = to;
        to = to.saturating_add(chunk.bytes);
    }
    let index = movie
        .write(whole)
        .ok_or_else(|| Error::Unsupported("it is too long for one index".to_owned()))?;
    if !reads_back(&index, &movie) {
        return Err(Error::Unsupported(
            "its index is built in an unusual way".to_owned(),
        ));
    }
    report.output_bytes = to.saturating_add(to_u64(index.len()));
    Ok(Plan {
        head,
        pieces,
        index,
        movie,
        report,
    })
}
