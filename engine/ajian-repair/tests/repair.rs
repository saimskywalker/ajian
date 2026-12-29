//! Repairs of recordings made here: whole, cut off, damaged, hostile, and
//! with references that do not fit.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use std::ops::ControlFlow;
use std::path::PathBuf;

use ajian_io::{MemSource, ReadAt};
use ajian_repair::{
    Error, Guess, Limits, Method, Plan, Progress, Report, SoundReport, Stage, repair_file,
};

mod made;
use made::{Audio, Codec, Made, PER_CHUNK, SPEC, Spec, bx, make, noise, words};

fn go(_: Progress) -> ControlFlow<()> {
    ControlFlow::Continue(())
}

/// Repairs `broken` in memory and lets the crate check the result.
fn repair(broken: &[u8], reference: Option<&[u8]>) -> Result<(Vec<u8>, Report), Error> {
    let broken = MemSource::new(broken.to_vec());
    let reference = reference.map(|data| MemSource::new(data.to_vec()));
    let reference = reference.as_ref().map(|source| source as &dyn ReadAt);
    let plan = Plan::new(&broken, reference, &Limits::default(), &mut go)?;
    let mut out = Vec::new();
    plan.write(&broken, &mut out, &mut go)?;
    plan.check(&broken, &MemSource::new(out.clone()), &mut go)?;
    assert_eq!(out.len() as u64, plan.report().output_bytes);
    Ok((out, plan.report().clone()))
}

fn sound_samples(report: &Report) -> u64 {
    match &report.sound {
        SoundReport::Found { samples, .. } => *samples,
        _ => 0,
    }
}

/// The recording and a reference from the same camera.
fn pair(spec: &Spec) -> (Made, Made) {
    let reference = Spec {
        frames: 30,
        seed: spec.seed + 100,
        ..spec.clone()
    };
    (make(spec), make(&reference))
}

// ---- A small, separate reader of the output --------------------------------

fn be32(data: &[u8], at: usize) -> usize {
    u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as usize
}

/// The body of the box at `path`; a number picks one of several.
fn dig<'a>(mut data: &'a [u8], path: &[(&[u8; 4], usize)]) -> &'a [u8] {
    for &(kind, mut nth) in path {
        let mut at = 0;
        loop {
            let size = be32(data, at);
            if &data[at + 4..at + 8] == kind {
                if nth == 0 {
                    data = &data[at + 8..at + size];
                    break;
                }
                nth -= 1;
            }
            at += size;
        }
    }
    data
}

fn table<'a>(file: &'a [u8], track: usize, kind: &[u8; 4]) -> &'a [u8] {
    dig(
        file,
        &[
            (b"moov", 0),
            (b"trak", track),
            (b"mdia", 0),
            (b"minf", 0),
            (b"stbl", 0),
            (kind, 0),
        ],
    )
}

/// The bytes of every sample of a track, found through the index.
fn samples(file: &[u8], track: usize) -> Vec<&[u8]> {
    let (stsz, stsc, stco) = (
        table(file, track, b"stsz"),
        table(file, track, b"stsc"),
        table(file, track, b"stco"),
    );
    let mut out = Vec::new();
    let mut per_chunk = 0;
    for chunk in 0..be32(stco, 4) {
        for run in 0..be32(stsc, 4) {
            if be32(stsc, 8 + run * 12) == chunk + 1 {
                per_chunk = be32(stsc, 12 + run * 12);
            }
        }
        let mut at = be32(stco, 8 + chunk * 4);
        for _ in 0..per_chunk {
            let size = match be32(stsz, 4) {
                0 => be32(stsz, 12 + out.len() * 4),
                size => size,
            };
            out.push(&file[at..at + size]);
            at += size;
        }
    }
    assert_eq!(out.len(), be32(stsz, 8));
    out
}

/// The repaired file must hold exactly the first `video` frames and `sound`
/// samples of the recording, with the original sync samples and delays.
fn assert_holds(file: &[u8], made: &Made, video: usize, sound: usize) {
    let original = |list: &[(usize, usize)], n: usize| -> Vec<Vec<u8>> {
        list[..n]
            .iter()
            .map(|&(at, len)| made.data[at..at + len].to_vec())
            .collect()
    };
    for (track, list, n) in [(0, &made.video, video), (1, &made.sound, sound)] {
        if n > 0 {
            let (have, want) = (samples(file, track), original(list, n));
            let same = have.iter().zip(&want).take_while(|(a, b)| a == b).count();
            assert_eq!(
                (same, have.len()),
                (n, n),
                "track {track}: same samples, and how many there are"
            );
        }
    }
    let stss = table(file, 0, b"stss");
    let sync: Vec<usize> = (0..be32(stss, 4)).map(|i| be32(stss, 8 + i * 4)).collect();
    let expected: Vec<usize> = (0..video).step_by(12).map(|n| n + 1).collect();
    assert_eq!(sync, expected);
}

fn delays(file: &[u8]) -> Vec<u32> {
    let ctts = table(file, 0, b"ctts");
    (0..be32(ctts, 4))
        .flat_map(|i| {
            let (n, delay) = (be32(ctts, 8 + i * 8), be32(ctts, 12 + i * 8));
            std::iter::repeat_n(delay as u32 / 1000, n)
        })
        .collect()
}

/// How long the video is shown, in milliseconds, and where it starts.
fn edit(file: &[u8]) -> (usize, usize) {
    let path = [(b"moov", 0), (b"trak", 0), (b"edts", 0), (b"elst", 0)];
    let elst = dig(file, &path);
    assert_eq!((elst[0], be32(elst, 4)), (1, 1));
    (be32(elst, 12), be32(elst, 20))
}

// ---- Rebuilding the index --------------------------------------------------

#[test]
fn every_kind_of_recording_gets_all_of_its_frames_back() {
    for codec in [Codec::Avc, Codec::Hevc] {
        for audio in [Audio::None, Audio::Aac, Audio::Pcm] {
            for b_frames in [false, true] {
                for slices in [1, 4] {
                    for sets_inside in [false, true] {
                        let spec = Spec {
                            codec,
                            audio,
                            b_frames,
                            slices,
                            sets_inside,
                            ..SPEC
                        };
                        let name = format!(
                            "{codec:?} {audio:?} b={b_frames} slices={slices} sets={sets_inside}"
                        );
                        let (made, good) = pair(&spec);
                        let (file, report) = repair(&made.headless(), Some(&good.data))
                            .unwrap_or_else(|error| panic!("{name}: {error}"));
                        assert_holds(&file, &made, spec.frames, made.sound.len());
                        assert_eq!(report.method, Method::Rebuilt, "{name}");
                        assert_eq!(report.used_bytes, report.media_bytes, "{name}");
                        assert_eq!(report.damaged_places, 0, "{name}");
                        assert!(!report.last_frame_cut, "{name}");
                        assert_eq!(sound_samples(&report), made.sound.len() as u64, "{name}");
                        let video = report.video.unwrap();
                        assert_eq!(video.frames, 60, "{name}");
                        assert_eq!(video.keyframes, 5, "{name}");
                        assert_eq!(video.duration_ms, 2000, "{name}");
                        assert_eq!((video.width, video.height), (1920, 1088), "{name}");
                        assert_eq!(
                            report.guesses.contains(&Guess::SettingsNotConfirmed),
                            !sets_inside,
                            "{name}"
                        );
                        if b_frames {
                            assert_eq!(delays(&file), made.delays, "{name}");
                            assert_eq!(edit(&file), (2000, 1000), "{name}");
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn a_recording_cut_anywhere_keeps_the_frames_before_the_cut() {
    for audio in [Audio::Aac, Audio::Pcm] {
        let (made, good) = pair(&Spec { audio, ..SPEC });
        let whole = made.media.1 - made.media.0;
        for step in 1..60 {
            let len = whole * step / 60 + step % 5;
            let end = made.media.0 + len;
            let video = made.video.iter().filter(|(at, n)| at + n <= end).count();
            let sound = made.sound.iter().filter(|(at, n)| at + n <= end).count();
            if video == 0 {
                let nothing = repair(&made.cut(len), Some(&good.data));
                assert!(matches!(nothing, Err(Error::NoVideo)));
                continue;
            }
            let (file, report) = repair(&made.cut(len), Some(&good.data)).unwrap();
            assert_holds(&file, &made, video, sound);
            assert_eq!(report.damaged_places, 0);
            assert_eq!(report.used_bytes + report.tail_bytes, report.media_bytes);
            // The start of a frame is recognised as long as its header is there.
            let (at, _) = made.video[video.min(made.video.len() - 1)];
            if video < made.video.len() && end > at + 100 {
                assert!(report.last_frame_cut, "cut at {len}");
            }
        }
    }
}

#[test]
fn a_header_that_was_never_written_does_not_matter() {
    let (made, good) = pair(&SPEC);
    // Neither the type nor the size of `mdat` is there.
    let mut data = made.headless();
    data[made.media.0 - 8..made.media.0].fill(0);
    let (file, _) = repair(&data, Some(&good.data)).unwrap();
    assert_holds(&file, &made, 60, made.sound.len());
    // A size that was reserved for the header alone.
    let mut data = made.headless();
    data[made.media.0 - 5] = 8;
    let (file, _) = repair(&data, Some(&good.data)).unwrap();
    assert_holds(&file, &made, 60, made.sound.len());
    // Everything before the media is gone; the reference has the file type.
    let (file, _) = repair(&made.headless()[made.media.0..], Some(&good.data)).unwrap();
    assert_holds(&file, &made, 60, made.sound.len());
    assert_eq!(&file[4..12], b"ftypisom");
}

#[test]
fn space_that_was_reserved_but_not_written_is_left_out() {
    let (made, good) = pair(&SPEC);
    let mut data = made.headless();
    data.resize(data.len() + (20 << 20), 0);
    let (file, report) = repair(&data, Some(&good.data)).unwrap();
    assert_holds(&file, &made, 60, made.sound.len());
    assert_eq!(report.tail_bytes, 20 << 20);
}

#[test]
fn damage_in_the_middle_is_skipped_and_reported() {
    for codec in [Codec::Avc, Codec::Hevc] {
        let (made, good) = pair(&Spec { codec, ..SPEC });
        let mut data = made.headless();
        // Three frames and the sound between them.
        let (from, to) = (made.video[20].0 + 5, made.video[23].0);
        data[from..to].fill(0);
        let (file, report) = repair(&data, Some(&good.data)).unwrap();
        assert_eq!(report.video.as_ref().unwrap().frames, 57);
        assert_eq!(samples(&file, 0).len(), 57);
        assert_eq!(report.damaged_places, 1);
        assert!(report.skipped_bytes > 0);
        assert!(report.guesses.contains(&Guess::SoundMayDrift));
    }
}

#[test]
fn unknown_tracks_between_the_frames_are_left_out() {
    let (made, good) = pair(&Spec { other: 700, ..SPEC });
    let (file, report) = repair(&made.headless(), Some(&good.data)).unwrap();
    assert_holds(&file, &made, 60, made.sound.len());
    assert_eq!(report.skipped_bytes, 700 * (60 / PER_CHUNK) as u64);
    assert_eq!(report.damaged_places, 0);
    assert!(report.guesses.contains(&Guess::OtherTracksLeftOut));
}

#[test]
fn sound_that_cannot_be_found_is_said_to_be_missing() {
    let (made, good) = pair(&Spec {
        audio: Audio::Opus,
        ..SPEC
    });
    let (file, report) = repair(&made.headless(), Some(&good.data)).unwrap();
    assert_holds(&file, &made, 60, 0);
    assert!(matches!(report.sound, SoundReport::NotFound { .. }));
}

// ---- References that do not fit --------------------------------------------

fn mismatch(broken: &Spec, reference: &Spec) -> String {
    match repair(&make(broken).headless(), Some(&make(reference).data)) {
        Err(Error::ReferenceMismatch(why)) => why,
        other => panic!(
            "{:?} {:?} by {:?} {:?} slices={}: {:?}",
            broken.codec,
            (broken.width, broken.frame_num_bits),
            reference.codec,
            (reference.width, reference.frame_num_bits),
            broken.slices,
            other.map(|(_, report)| report)
        ),
    }
}

#[test]
fn a_reference_with_other_settings_is_refused() {
    let hevc = Spec {
        codec: Codec::Hevc,
        ..SPEC
    };
    let four = Spec { slices: 4, ..SPEC };
    let inside = Spec {
        sets_inside: true,
        ..SPEC
    };
    let small = |spec: &Spec| Spec {
        width: 1280,
        height: 720,
        ..spec.clone()
    };
    assert!(mismatch(&SPEC, &hevc).contains("codec"));
    assert!(mismatch(&hevc, &SPEC).contains("codec"));
    assert!(mismatch(&four, &small(&four)).contains("divided differently"));
    let why = mismatch(&inside, &small(&inside));
    assert!(
        why.contains("1920x1088") && why.contains("1280x720"),
        "{why}"
    );
    let bits = Spec {
        frame_num_bits: 9,
        ..SPEC
    };
    mismatch(&SPEC, &bits);
    mismatch(&bits, &SPEC);
}

#[test]
fn another_picture_size_that_leaves_no_trace_is_not_hidden() {
    let small = Spec {
        width: 1280,
        height: 720,
        ..SPEC
    };
    let (_, report) = repair(&make(&SPEC).headless(), Some(&make(&small).data)).unwrap();
    assert!(report.guesses.contains(&Guess::SettingsNotConfirmed));
}

#[test]
fn a_reference_must_be_healthy_itself() {
    let (made, good) = pair(&SPEC);
    let broken = made.headless();
    assert!(matches!(repair(&broken, None), Err(Error::ReferenceNeeded)));
    for bad in [good.headless(), Vec::new(), noise(100_000, 5)] {
        assert!(matches!(
            repair(&broken, Some(&bad)),
            Err(Error::UnusableReference(_))
        ));
    }
    // An index that points to noise.
    let mut lying = good.data.clone();
    let media = noise(good.media.1 - good.media.0, 9);
    lying[good.media.0..good.media.1].copy_from_slice(&media);
    assert!(matches!(
        repair(&broken, Some(&lying)),
        Err(Error::UnusableReference(_))
    ));
}

#[test]
fn garbage_is_not_a_recording() {
    let good = make(&SPEC);
    let noisy = noise(3 << 20, 3);
    let titled = [&good.data[..good.media.0], &noisy].concat();
    let zeros = vec![0; 3 << 20];
    let ones = vec![0xFF; 1 << 20];
    for data in [&noisy, &titled, &zeros, &ones, &Vec::new(), &vec![0; 7]] {
        assert!(matches!(
            repair(data, Some(&good.data)),
            Err(Error::NoVideo)
        ));
    }
}

// ---- Recordings that still have an index -----------------------------------

/// The recording with its index in front of the media.
fn index_first(made: &Made) -> Vec<u8> {
    let mut moov = made.moov.clone();
    let shift = moov.len() as u32;
    let mut at = 0;
    while let Some(place) = moov[at..].windows(4).position(|w| w == b"stco") {
        at += place + 4;
        for i in 0..be32(&moov, at + 4) {
            let entry = at + 8 + i * 4;
            let new = be32(&moov, entry) as u32 + shift;
            moov[entry..entry + 4].copy_from_slice(&new.to_be_bytes());
        }
    }
    let ftyp = made.media.0 - 8;
    let media = &made.data[ftyp..made.media.1];
    [&made.data[..ftyp], &moov, media].concat()
}

#[test]
fn an_index_in_front_is_cut_to_the_media_that_is_there() {
    let made = make(&Spec {
        b_frames: true,
        ..SPEC
    });
    let data = index_first(&made);
    assert!(matches!(repair(&data, None), Err(Error::NothingToRepair)));
    let shift = made.moov.len();
    for step in 2..20 {
        let end = made.media.0 + (made.media.1 - made.media.0) * step / 20;
        let video = made.video.iter().filter(|(at, n)| at + n <= end).count();
        let sound = made.sound.iter().filter(|(at, n)| at + n <= end).count();
        let (file, report) = repair(&data[..end + shift], None).unwrap();
        assert_eq!(report.method, Method::KeptIndex);
        assert_holds(&file, &made, video, sound);
        assert_eq!(delays(&file), made.delays[..video]);
        assert!(edit(&file).0 >= (video - 1) * 1000 / 30);
        assert!(report.guesses.is_empty());
        assert!(report.last_frame_cut);
    }
}

#[test]
fn an_index_behind_media_of_unknown_size_is_found() {
    // Large enough that the index is not in the first piece that is read.
    let made = make(&Spec {
        slices: 8,
        frames: 200,
        b_frames: true,
        ..SPEC
    });
    assert!(made.data.len() > 2 << 20);
    for size in [[0; 4], [0x7F; 4], [0, 0, 0, 8]] {
        let mut data = made.data.clone();
        data[made.media.0 - 8..made.media.0 - 4].copy_from_slice(&size);
        let (file, report) = repair(&data, None).unwrap();
        assert_eq!(report.method, Method::KeptIndex);
        assert_holds(&file, &made, 200, made.sound.len());
        // All frames are shown: 200 frames of 1/30 s, after a delay of one.
        assert_eq!(edit(&file), (6666, 1000));
    }
}

#[test]
fn an_index_that_cannot_be_written_again_counts_as_lost() {
    // Found by fuzzing: without `tkhd` the edit list had no place to go.
    let made = make(&Spec {
        b_frames: true,
        ..SPEC
    });
    let mut data = made.data.clone();
    data[made.media.0 - 8..made.media.0 - 4].fill(0);
    let at = data.windows(4).rposition(|w| w == b"tkhd").unwrap();
    data[at] = b'x';
    assert!(matches!(repair(&data, None), Err(Error::ReferenceNeeded)));
    let (file, report) = repair(&data, Some(&made.data)).unwrap();
    assert_eq!(report.method, Method::Rebuilt);
    assert_holds(&file, &made, 60, made.sound.len());
}

#[test]
fn an_index_over_media_that_was_never_written_loses_its_empty_end() {
    let made = make(&SPEC);
    let mut data = made.data.clone();
    data[made.media.0 - 8..made.media.0 - 4].fill(0);
    let (from, _) = made.video[40];
    data[from..made.media.1].fill(0);
    let (file, _) = repair(&data, None).unwrap();
    assert_eq!(samples(&file, 0).len(), 40);
}

#[test]
fn fragmented_recordings_are_refused() {
    let made = make(&SPEC);
    let data = [
        &made.data[..made.media.0 - 8],
        &bx(b"moof", &words(&[0, 0])),
        &made.headless()[made.media.0 - 8..],
    ]
    .concat();
    assert!(matches!(
        repair(&data, Some(&made.data)),
        Err(Error::Unsupported(_))
    ));
}

// ---- Files on disk ---------------------------------------------------------

/// A folder of its own for one test, removed at the end.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("ajian-repair-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn file(&self, name: &str, data: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, data).unwrap();
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn files_are_repaired_and_nothing_is_ever_overwritten() {
    let folder = Folder::new("files");
    let (made, good) = pair(&SPEC);
    let headless = made.headless();
    let broken = folder.file("broken.mp4", &headless);
    let reference = folder.file("good.mp4", &good.data);
    let output = folder.0.join("fixed.mp4");
    let limits = Limits::default();
    let mut stages = Vec::new();
    let mut run = |output: &PathBuf| {
        repair_file(&broken, Some(&reference), output, &limits, &mut |p| {
            if stages.last() != Some(&p.stage) {
                stages.push(p.stage);
            }
            go(p)
        })
    };
    let report = run(&output).unwrap();
    let file = std::fs::read(&output).unwrap();
    assert_eq!(file.len() as u64, report.output_bytes);
    assert_holds(&file, &made, 60, made.sound.len());
    for taken in [&output, &broken, &reference] {
        assert!(matches!(run(taken), Err(Error::OutputExists(_))));
    }
    assert_eq!(stages, [Stage::Reading, Stage::Writing, Stage::Checking]);
    assert!(std::fs::read(&broken).unwrap() == headless);
    assert!(std::fs::read(&reference).unwrap() == good.data);
    assert!(std::fs::read(&output).unwrap() == file);
}

#[test]
fn stopping_leaves_no_file_behind() {
    let folder = Folder::new("stop");
    let (made, good) = pair(&SPEC);
    let broken = folder.file("broken.mp4", &made.headless());
    let reference = folder.file("good.mp4", &good.data);
    let output = folder.0.join("fixed.mp4");
    for stage in [Stage::Reading, Stage::Writing, Stage::Checking] {
        let outcome = repair_file(
            &broken,
            Some(&reference),
            &output,
            &Limits::default(),
            &mut |p| {
                if p.stage == stage {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            },
        );
        assert!(matches!(outcome, Err(Error::Cancelled)));
        assert!(!output.exists());
    }
}

// ---- Hostile input ---------------------------------------------------------

#[test]
fn damaged_bytes_never_panic_and_never_pass_as_whole() {
    let small = Spec {
        frames: 14,
        b_frames: true,
        ..SPEC
    };
    let (made, good) = pair(&small);
    let index = good.media.1..good.data.len();
    for seed in 0..400u64 {
        let picks = noise(24, seed + 1);
        let place = |i: usize, len: usize| be32(&picks, i * 4) % len;
        // The index of the reference, and the media of the recording.
        let mut reference = good.data.clone();
        let mut broken = made.headless();
        for i in 0..(seed % 4) as usize {
            reference[index.start + place(i, index.len())] = picks[20 + i];
        }
        for i in 0..(seed % 3) as usize {
            let at = place(i + 3, broken.len());
            broken[at] = picks[22 + i % 2];
        }
        // `repair` runs the crate's own check on every file it gets.
        if let Ok((file, report)) = repair(&broken, Some(&reference)) {
            assert_eq!(samples(&file, 0).len() as u64, report.video.unwrap().frames);
        }
        // The index of a recording that has one.
        let mut own = index_first(&made);
        let end = own.len() - 5000;
        for i in 0..=(seed % 4) as usize {
            let at = made.media.0 + place(i, made.moov.len());
            own[at] = picks[20 + i % 4];
        }
        let _ = repair(&own[..end], Some(&good.data));
    }
}

#[test]
fn an_index_that_claims_billions_of_frames_is_not_believed() {
    let made = make(&SPEC);
    let mut data = made.data.clone();
    data[made.media.0 - 8..made.media.0 - 4].fill(0);
    // The first `stbl` says: 3 000 000 000 frames of one byte in one chunk.
    let many = 3_000_000_000;
    let place = |data: &[u8], kind: &[u8; 4]| {
        let at = made.media.1;
        at + data[at..].windows(4).position(|w| w == kind).unwrap() + 4
    };
    for (kind, at, value) in [
        (b"stts", 8, many),
        (b"stss", 4, 0),
        (b"stsc", 12, many),
        (b"stsz", 4, 1),
        (b"stsz", 8, many),
        (b"stco", 4, 1),
    ] {
        let at = place(&data, kind) + at;
        data[at..at + 4].copy_from_slice(&u32::to_be_bytes(value));
    }
    assert!(matches!(repair(&data, None), Err(Error::ReferenceNeeded)));
}

#[test]
fn media_made_to_be_slow_ends_the_search() {
    // Every four bytes look like the start of a long frame.
    let good = make(&SPEC);
    let slow: Vec<u8> = [0, 0x10, 0, 0x65].repeat(1 << 18);
    let begun = std::time::Instant::now();
    let _ = repair(&slow, Some(&good.data));
    let nested: Vec<u8> = made::noise(1 << 20, 4)
        .iter()
        .enumerate()
        .map(|(i, &b)| {
            if i % 6 < 5 {
                [0, 0, 0x40, 0, 0x65][i % 6]
            } else {
                b | 1
            }
        })
        .collect();
    let _ = repair(&nested, Some(&good.data));
    assert!(begun.elapsed().as_secs() < 60);
}
