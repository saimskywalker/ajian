//! From what was found to a new file.

use std::io::Write;
use std::ops::ControlFlow;

use ajian_formats::Measure;
use ajian_io::ReadAt;

use crate::boxes::{dig, put32};
use crate::index::{Chunk, Edit, Movie, Sizes, Table, Track, pcm_frame, rescale};
use crate::locate::{self, Parts};
use crate::nal::{Video, any_video};
use crate::reader::{Reader, to_u64};
use crate::reference::{Audio, Reference, Sound, common_time};
use crate::report::{Guess, Method, Report, SoundReport, VideoReport};
use crate::walk::{Walked, walk};
use crate::{Error, Limits, Progress, Stage};

/// How much is copied at a time.
const COPY: usize = 1 << 20;
/// Normal speed in an edit list.
const NORMAL: u32 = 0x1_0000;
/// The most frames a decoder may hold back to put them in display order.
const MAX_DELAY: usize = 16;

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

/// A reader that may handle each byte of `source` a bounded number of times.
fn bounded(source: &dyn ReadAt) -> Reader<'_> {
    Reader::new(
        source,
        source.size().saturating_mul(32).saturating_add(4 << 20),
    )
}

impl Plan {
    /// Works out how to repair the recording in `broken`. Only reads.
    pub fn new(
        broken: &dyn ReadAt,
        reference: Option<&dyn ReadAt>,
        limits: &Limits,
        progress: &mut dyn FnMut(Progress) -> ControlFlow<()>,
    ) -> Result<Self, Error> {
        let mut reader = bounded(broken);
        let parts = locate::locate(&mut reader, limits.max_index, limits.max_samples);
        fail_on_read_error(&mut reader)?;
        let mut parts = parts?;
        if let Some(movie) = parts.movie.take()
            && let Some(plan) = keep_index(broken, &mut reader, &parts, movie, limits.max_samples)?
        {
            fail_on_read_error(&mut reader)?;
            return Ok(plan);
        }
        let reference = reference.ok_or(Error::ReferenceNeeded)?;
        let mut good = bounded(reference);
        let good_parts = locate::locate(&mut good, limits.max_index, limits.max_samples);
        fail_on_read_error(&mut good)?;
        let good_parts = good_parts.map_err(|error| match error {
            Error::Unsupported(why) => Error::UnusableReference(why),
            error => error,
        })?;
        let movie = good_parts.movie.ok_or_else(|| {
            Error::UnusableReference("it has no readable index itself".to_owned())
        })?;
        let learned = Reference::learn(movie, &mut good);
        fail_on_read_error(&mut good)?;
        let learned = learned?;

        let max_samples = usize::try_from(limits.max_samples).unwrap_or(usize::MAX);
        let walked = walk(&learned, &mut reader, &parts.media, max_samples, progress);
        fail_on_read_error(&mut reader)?;
        let (walked, video) = walked?;
        matches_reference(&learned, &walked, &video, &mut bounded(broken), &parts)?;
        let head = if parts.ftyp.is_empty() {
            good_parts.ftyp
        } else {
            parts.ftyp
        };
        build(learned, walked, &parts.media, head)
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
        let mut reader = bounded(output);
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

/// Repairs a recording that has a readable index. `Ok(None)` when the index
/// does not fit the media, so that it is no better than none.
fn keep_index(
    broken: &dyn ReadAt,
    reader: &mut Reader<'_>,
    parts: &Parts,
    mut movie: Movie,
    max_samples: u64,
) -> Result<Option<Plan>, Error> {
    let size = reader.size();
    let before: u64 = movie.tracks.iter().map(|t| t.table.sizes.count()).sum();
    for track in &movie.tracks {
        let entry = track.entry();
        let kind = entry.map_or([0; 4], |entry| entry.kind);
        if matches!(&kind, b"encv" | b"enca") {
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
    if last.is_some_and(|last| last <= size) && matches!(measure(broken), Measure::Complete { .. })
    {
        return Err(Error::NothingToRepair);
    }
    for track in &mut movie.tracks {
        track.table.cut(1, size);
    }

    // Space the camera reserved but never wrote reads as zeros or as older
    // data. The frames at the end that do not hold together are dropped.
    let mut limit = size;
    let mut damaged = 0u64;
    for track in &movie.tracks {
        let video = track
            .entry()
            .and_then(|entry| Video::new(entry.kind, entry.body));
        let Some(video) = video else { continue };
        if track.table.sizes.count() > max_samples {
            return Ok(None);
        }
        let mut trailing = None;
        let mut broken_here = 0u64;
        let samples = track.table.samples(usize::MAX);
        for &(offset, size) in &samples {
            let sound = size == 0 || video.chains(reader, offset, offset.saturating_add(size));
            if reader.spent() {
                return Ok(None);
            }
            if sound {
                damaged = damaged.saturating_add(broken_here);
                broken_here = 0;
                trailing = None;
            } else {
                broken_here = broken_here.saturating_add(1);
                trailing.get_or_insert(offset);
            }
        }
        if let Some(offset) = trailing {
            limit = limit.min(offset);
        }
        if damaged.saturating_mul(2) > to_u64(samples.len()) {
            return Ok(None);
        }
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
        return Ok(None);
    }
    let after: u64 = movie.tracks.iter().map(|t| t.table.sizes.count()).sum();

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
        last_frame_cut: after < before,
        stopped_early: false,
        guesses: Vec::new(),
        output_bytes: 0,
    };
    report.skipped_bytes = report.media_bytes.saturating_sub(used);
    for track in &movie.tracks {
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
            report.sound = SoundReport::Found {
                codec: codec_name(&entry.kind),
                samples,
                duration_ms,
            };
        }
    }
    // An index too odd to be written again is no better than none.
    Ok(finish(movie, parts.ftyp.clone(), report, true).ok())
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
    let mismatch = |why: String| Err(Error::ReferenceMismatch(why));
    let frames = walked.video_sizes.len();
    if let Some((width, height)) = video.conflict
        && !walked.confirmed
    {
        let (own_width, own_height) = reference.video.dimensions();
        return mismatch(if (width, height) == (own_width, own_height) {
            "the recording was made with other codec settings".to_owned()
        } else {
            format!(
                "the recording is {width}x{height}, but the reference is {own_width}x{own_height}"
            )
        });
    }
    if frames == 0 {
        let video = parts.media.iter().any(|&(at, _)| any_video(reader, at));
        return if video {
            mismatch(
                "the recording holds video, but not with the codec and settings of the reference"
                    .to_owned(),
            )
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
    let explained = reference.others || matches!(reference.audio, Some(Err(_)));
    if !explained && walked.skipped_bytes > used {
        return mismatch("less than half of the recording can be read with it".to_owned());
    }
    Ok(())
}

/// Builds the plan for a recording whose media was walked.
fn build(
    reference: Reference,
    mut walked: Walked,
    ranges: &[(u64, u64)],
    head: Vec<u8>,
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
        ..
    } = reference;
    let chunks = |audio: bool| -> Vec<Chunk> {
        walked
            .runs
            .iter()
            .filter(|run| run.audio == audio)
            .map(|run| Chunk {
                offset: run.offset,
                samples: run.samples,
                bytes: run.bytes,
            })
            .collect()
    };
    let video_chunks = chunks(false);
    let sound_chunks = chunks(true);

    // Sound first: its length may decide the frame rate.
    let mut sound = SoundReport::NotRecorded;
    let mut sound_track = None;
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
    } else if let Some(sound) = sound_track.as_ref().filter(|_| walked.skips == 0) {
        // A finer time scale keeps the rounding of one frame from adding up.
        if let Some(finer) = track.timescale.checked_mul(1000) {
            track.timescale = finer;
        }
        let length = rescale(sound.table.duration(), sound.timescale, track.timescale);
        each = length
            .checked_div(u64::from(frames))
            .and_then(|each| u32::try_from(each).ok())
            .ok_or_else(lost)?;
        guesses.push(Guess::FrameRateFromSound);
    } else {
        let (total, count) = total_time;
        each = total
            .checked_div(count)
            .and_then(|each| u32::try_from(each).ok())
            .ok_or_else(lost)?;
        guesses.push(Guess::AverageFrameRate);
    }
    let each = each.max(1);

    // Display order.
    track.edits = Vec::new();
    let had_delays = track.table.delays.is_some();
    let mut delays = None;
    if video.order_known() {
        match display_delays(&walked.order, each) {
            Some((_, 0)) => {}
            Some((list, delay)) => {
                delays = Some((0, list));
                track.edits.push(Edit {
                    duration: rescale(
                        u64::from(frames).saturating_mul(u64::from(each)),
                        track.timescale,
                        movie.timescale,
                    ),
                    start: Some(u64::from(delay).saturating_mul(u64::from(each))),
                    rate: NORMAL,
                });
            }
            None => guesses.push(Guess::DisplayOrder),
        }
    } else if had_delays {
        guesses.push(Guess::DisplayOrder);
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
    if !walked.confirmed {
        guesses.push(Guess::SettingsNotConfirmed);
    }
    if turned(&track.template).unwrap_or(false) {
        guesses.push(Guess::Rotation);
    }
    if others {
        guesses.push(Guess::OtherTracksLeftOut);
    }
    if walked.skips > 0 && sound_track.is_some() {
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
        damaged_places: walked.skips,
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
