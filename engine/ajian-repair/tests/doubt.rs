//! Whatever a repair cannot be sure of must be in its report. Each test
//! damages a recording in a way that once came back as a clean repair.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use ajian_io::MemSource;
use ajian_repair::{Error, Guess, Limits, Method, Plan, Report, SoundReport};

mod made;
use made::{Audio, Codec, Made, Place, SPEC, Spec, bx, make, noise, words};
mod tools;
use tools::{be32, pair, repair, samples};

/// Whether the report warns about this recording in particular, beyond what
/// is said of every rebuilt recording.
fn doubts(report: &Report) -> bool {
    report.damaged_places > 0
        || report.stopped_early
        || report.guesses.iter().any(|guess| {
            !matches!(
                guess,
                Guess::ConstantFrameRate
                    | Guess::AverageFrameRate
                    | Guess::FrameRateFromSound
                    | Guess::SettingsNotConfirmed
                    | Guess::OtherTracksLeftOut
                    | Guess::DetailsLeftOut
                    | Guess::SoundNotChecked
            )
        })
}

/// Whether every sample in the file is one of the recording, in order, and
/// none in the middle is missing.
fn right(file: &[u8], made: &Made, sound: bool) -> bool {
    let same = |track: usize, list: &[(usize, usize)]| {
        samples(file, track)
            .iter()
            .zip(list)
            .all(|(have, &(at, len))| *have == &made.data[at..at + len])
    };
    same(0, &made.video) && (!sound || same(1, &made.sound))
}

fn overwrite(data: &mut [u8], at: usize, len: usize, seed: u64) {
    data[at..at + len].copy_from_slice(&noise(len, seed));
}

// ---- Damage that looks like something else ---------------------------------

#[test]
fn a_damaged_frame_does_not_become_uncompressed_sound() {
    let (made, good) = pair(&Spec {
        audio: Audio::Pcm,
        ..SPEC
    });
    let mut tried = 0;
    for &(at, len) in made.video[2..].iter().filter(|(_, len)| len % 4 == 0) {
        let mut data = made.headless();
        overwrite(&mut data, at, 40, at as u64);
        let (file, report) = repair(&data, Some(&good.data)).unwrap();
        assert!(right(&file, &made, false) || doubts(&report));
        assert!(report.damaged_places > 0, "frame of {len} bytes at {at}");
        // None of its bytes are played as sound.
        let part = &made.data[at + 100..at + 104];
        assert!(!samples(&file, 1).contains(&part));
        tried += 1;
    }
    assert!(tried > 5);
}

#[test]
fn sound_lost_beside_an_unknown_track_is_reported() {
    for audio in [Audio::Aac, Audio::Pcm] {
        for (place, other_every) in [
            (Place::BeforeSound, 1),
            (Place::AfterSound, 1),
            (Place::AfterSound, 5),
            (Place::Around, 1),
        ] {
            for other in [700, 2500, 9000] {
                let (made, good) = pair(&Spec {
                    audio,
                    other,
                    other_every,
                    other_place: place,
                    ..SPEC
                });
                let name = format!("{audio:?} {place:?} {other_every} {other}");
                let per_chunk = if audio == Audio::Aac { 3 } else { 1600 };
                // One chunk of sound, then one frame of video.
                let sound = made.sound[per_chunk * 7].0;
                for at in [sound, made.video[13].0, made.video[14].0] {
                    let mut data = made.headless();
                    overwrite(&mut data, at, 60, at as u64);
                    let (file, report) = repair(&data, Some(&good.data)).unwrap();
                    let has_sound = matches!(report.sound, SoundReport::Found { .. });
                    assert!(
                        doubts(&report) || right(&file, &made, has_sound),
                        "{name}: {report:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn chunks_with_other_settings_keep_them_or_are_refused() {
    let made = make(&SPEC);
    // The second half of the video uses a second description.
    let index = made.media.1;
    let mut data = made.data.clone();
    data[made.media.0 - 8..made.media.0 - 4].fill(0);
    let find = |data: &[u8], kind: &[u8; 4]| {
        index + data[index..].windows(4).position(|w| w == kind).unwrap()
    };
    let grow = |data: &mut Vec<u8>, at: usize, more: &[u8], parents: &[usize]| {
        data.splice(at..at, more.iter().copied());
        for &parent in parents {
            let size = be32(data, parent - 4) + more.len();
            data[parent - 4..parent].copy_from_slice(&(size as u32).to_be_bytes());
        }
    };
    let kinds = [b"moov", b"trak", b"mdia", b"minf", b"stbl"];
    let parents: Vec<usize> = kinds.iter().map(|kind| find(&data, kind)).collect();
    let stsd = find(&data, b"stsd");
    let entry = data[stsd + 12..stsd - 4 + be32(&data, stsd - 4)].to_vec();
    let end = stsd - 4 + be32(&data, stsd - 4);
    let mut boxes = parents.clone();
    boxes.push(stsd);
    grow(&mut data, end, &entry, &boxes);
    data[stsd + 8..stsd + 12].copy_from_slice(&2u32.to_be_bytes());
    let stsc = find(&data, b"stsc");
    boxes.pop();
    boxes.push(stsc);
    let end = stsc - 4 + be32(&data, stsc - 4);
    grow(&mut data, end, &words(&[16, 2, 2]), &boxes);
    data[stsc + 8..stsc + 12].copy_from_slice(&2u32.to_be_bytes());

    match repair(&data, None) {
        Ok((file, report)) => {
            assert_eq!(report.method, Method::KeptIndex);
            let stsc = tools::table(&file, 0, b"stsc");
            assert_eq!(stsc[8..], words(&[1, 2, 1, 16, 2, 2]));
        }
        Err(error) => assert!(matches!(error, Error::Unsupported(_)), "{error}"),
    }
}

#[test]
fn an_index_that_fits_no_frame_gives_way_to_the_reference() {
    // The index of another recording lies behind the media, as when a card
    // is used again.
    let (made, other) = pair(&Spec { frames: 60, ..SPEC });
    let stale = make(&Spec {
        frames: 50,
        audio: Audio::Aac,
        slices: 2,
        ..SPEC
    });
    let mut moov = stale.moov.clone();
    // Its first sound lies before its first frame.
    let mut at = 0;
    for shift in [1000, 0] {
        at += moov[at..].windows(4).position(|w| w == b"stco").unwrap() + 4;
        for i in 0..be32(&moov, at + 4) {
            let entry = at + 8 + i * 4;
            let new = match (shift, i) {
                (0, 0) => made.media.0,
                _ => be32(&moov, entry) + shift,
            };
            moov[entry..entry + 4].copy_from_slice(&(new as u32).to_be_bytes());
        }
    }
    let mut data = made.headless();
    data.extend(&moov);
    let (file, report) = repair(&data, Some(&other.data)).unwrap();
    assert_eq!(report.method, Method::Rebuilt, "{report:?}");
    assert!(right(&file, &made, true));
    assert_eq!(report.video.unwrap().frames, 60);
    assert!(matches!(repair(&data, None), Err(Error::ReferenceNeeded)));
}

#[test]
fn a_recording_with_an_empty_end_is_not_called_whole() {
    let made = make(&SPEC);
    let mut data = made.data.clone();
    let (from, _) = made.video[40];
    data[from..made.media.1].fill(0);
    let (file, report) = repair(&data, None).unwrap();
    assert_eq!(report.method, Method::KeptIndex);
    assert_eq!(samples(&file, 0).len(), 40);
}

#[test]
fn a_whole_index_over_damaged_frames_is_not_called_whole() {
    let made = make(&SPEC);
    let mut data = made.data.clone();
    overwrite(&mut data, made.video[30].0, 60, 5);
    assert!(matches!(repair(&data, None), Err(Error::Unsupported(_))));
}

#[test]
fn frames_behind_a_large_damaged_region_are_not_dropped_in_silence() {
    for codec in [Codec::Avc, Codec::Hevc] {
        let (made, good) = pair(&Spec { codec, ..SPEC });
        let whole = made.headless();
        let at = made.video[24].0;
        let data = [&whole[..at], &noise(12 << 20, 8), &whole[at..]].concat();
        let (file, report) = repair(&data, Some(&good.data)).unwrap();
        assert!(right(&file, &made, true));
        assert_eq!(samples(&file, 0).len(), 60);
        assert_eq!(report.damaged_places, 1);
    }
}

#[test]
fn sound_that_is_cut_to_nothing_is_not_found() {
    let made = make(&SPEC);
    let mut data = made.data.clone();
    data[made.media.0 - 8..made.media.0 - 4].fill(0);
    // Only the first two frames are there; the sound follows them.
    data[made.sound[0].0..made.media.1].fill(0);
    let (_, report) = repair(&data, None).unwrap();
    assert!(matches!(report.sound, SoundReport::NotFound { .. }));
}

#[test]
fn every_bad_frame_makes_an_index_worthless() {
    let made = make(&Spec {
        audio: Audio::None,
        ..SPEC
    });
    let mut data = made.data.clone();
    let (from, to) = made.media;
    overwrite(&mut data, from, to - from, 3);
    assert!(matches!(repair(&data, None), Err(Error::ReferenceNeeded)));
}

#[test]
fn random_damage_is_never_passed_over_in_silence() {
    let (mut wrong, mut silent) = (0, Vec::new());
    for codec in [Codec::Avc, Codec::Hevc] {
        for audio in [Audio::None, Audio::Aac, Audio::Pcm] {
            for (other, other_varies) in [(0, 0), (1200, 0), (1200, 900)] {
                let (made, good) = pair(&Spec {
                    codec,
                    audio,
                    other,
                    other_varies,
                    ..SPEC
                });
                let whole = made.headless();
                for seed in 0..12u64 {
                    let picks = noise(16, seed + 40);
                    let mut data = whole.clone();
                    let room = made.media.1 - made.media.0;
                    let at = made.media.0 + be32(&picks, 0) % (1 << 24) % room;
                    let len = 1 + (be32(&picks, 4) % (1 << 24) % 30_000) / (1 << (seed % 8));
                    let len = len.min(made.media.1 - at);
                    // Overwritten, never written, or missing.
                    match seed % 3 {
                        0 => overwrite(&mut data, at, len, seed),
                        1 => data[at..at + len].fill(0),
                        _ => {
                            data.drain(at..at + len);
                        }
                    }
                    let Ok((file, report)) = repair(&data, Some(&good.data)) else {
                        continue;
                    };
                    let has_sound = matches!(report.sound, SoundReport::Found { .. });
                    let complete = samples(&file, 0).len() == made.video.len()
                        && right(&file, &made, has_sound)
                        && (!has_sound || samples(&file, 1).len() == made.sound.len());
                    if !complete {
                        wrong += 1;
                        if !doubts(&report) && !damage_in_content(&made, &file, has_sound) {
                            silent.push(format!(
                                "{codec:?} {audio:?} {other} {other_varies} seed {seed} \
                                 at {at} len {len}: {report:?}"
                            ));
                        }
                    }
                }
            }
        }
    }
    assert!(wrong > 60, "{wrong}");
    assert!(
        silent.is_empty(),
        "{} of {wrong}: {silent:#?}",
        silent.len()
    );
}

/// Whether every sample is where it was and as long as it was, so that only
/// the inside of some is damaged. That cannot be seen without decoding.
fn damage_in_content(made: &Made, file: &[u8], sound: bool) -> bool {
    let same = |track: usize, list: &[(usize, usize)]| {
        let have = samples(file, track);
        have.len() == list.len()
            && have
                .iter()
                .zip(list)
                .all(|(have, want)| have.len() == want.1)
    };
    same(0, &made.video) && (!sound || same(1, &made.sound))
}

// ---- What the output says --------------------------------------------------

/// The time scale of a track, and how long each of its samples lasts.
fn times(file: &[u8], track: usize) -> (usize, Vec<usize>) {
    let path = [(b"moov", 0), (b"trak", track), (b"mdia", 0), (b"mdhd", 0)];
    let mdhd = tools::dig(file, &path);
    let scale = be32(mdhd, if mdhd[0] == 1 { 20 } else { 12 });
    let stts = tools::table(file, track, b"stts");
    let list = (0..be32(stts, 4)).flat_map(|i| {
        let (count, each) = (be32(stts, 8 + i * 8), be32(stts, 12 + i * 8));
        std::iter::repeat_n(each, count)
    });
    (scale, list.collect())
}

#[test]
fn times_are_those_of_the_recording() {
    for (audio, each, count) in [(Audio::Aac, 1024, 90), (Audio::Pcm, 1, 48_000)] {
        let (made, good) = pair(&Spec { audio, ..SPEC });
        let (file, _) = repair(&made.headless(), Some(&good.data)).unwrap();
        assert_eq!(times(&file, 0), (30_000, vec![1000; 60]));
        assert_eq!(times(&file, 1), (48_000, vec![each; count]));
    }
}

#[test]
fn a_varying_frame_rate_becomes_an_even_one_of_the_same_length() {
    // 1150 ticks of 30000 on average.
    for (audio, guess) in [
        (Audio::None, Guess::AverageFrameRate),
        (Audio::Pcm, Guess::FrameRateFromSound),
    ] {
        let (made, good) = pair(&Spec {
            audio,
            uneven: true,
            ..SPEC
        });
        let (file, report) = repair(&made.headless(), Some(&good.data)).unwrap();
        assert!(report.guesses.contains(&guess), "{report:?}");
        let (scale, list) = times(&file, 0);
        let seconds = list.iter().sum::<usize>() as f64 / scale as f64;
        // The uncompressed sound of the synthetic recording lasts one second.
        let want = if audio == Audio::None { 2.3 } else { 1.0 };
        assert!((seconds - want).abs() < 0.0001, "{seconds}");
    }
}

#[test]
fn offsets_of_64_bits_are_read() {
    let (made, good) = pair(&Spec {
        long_offsets: true,
        ..SPEC
    });
    let (file, _) = repair(&made.headless(), Some(&good.data)).unwrap();
    assert!(right(&file, &made, true));
    let mut data = made.data.clone();
    data[made.media.0 - 8..made.media.0 - 4].fill(0);
    let (file, report) = repair(&data, None).unwrap();
    assert_eq!(report.method, Method::KeptIndex);
    assert_eq!(samples(&file, 0).len(), 60);
    assert!(right(&file, &made, true));
}

#[test]
fn units_of_high_types_and_ends_of_sequences_belong_to_their_frame() {
    for codec in [Codec::Avc, Codec::Hevc] {
        let (made, good) = pair(&Spec {
            codec,
            trailing_units: true,
            ..SPEC
        });
        let (file, report) = repair(&made.headless(), Some(&good.data)).unwrap();
        assert_eq!(samples(&file, 0).len(), 60);
        assert!(right(&file, &made, true));
        assert!(!doubts(&report), "{report:?}");
    }
}

#[test]
fn parameter_sets_in_the_recording_hold_for_all_slices_and_confirm_only_when_equal() {
    for codec in [Codec::Avc, Codec::Hevc] {
        let good = make(&Spec {
            codec,
            slices: 4,
            sets_inside: true,
            frames: 30,
            ..SPEC
        });
        for pps_id in [0, 1] {
            let made = make(&Spec {
                codec,
                slices: 4,
                sets_inside: true,
                pps_id,
                ..SPEC
            });
            let (file, report) = repair(&made.headless(), Some(&good.data)).unwrap();
            assert_eq!(samples(&file, 0).len(), 60);
            assert!(right(&file, &made, true));
            let doubt = report.guesses.contains(&Guess::SettingsNotConfirmed);
            assert_eq!(doubt, pps_id == 1, "{codec:?} {pps_id}");
        }
    }
}

#[test]
fn details_that_are_left_out_are_reported() {
    let made = make(&SPEC);
    let at = made.moov.windows(4).position(|w| w == b"stts").unwrap() - 4;
    let mut moov = made.moov.clone();
    let more = bx(b"sdtp", &[0; 64]);
    moov.splice(at..at, more.iter().copied());
    let mut from = 0;
    for kind in [b"moov", b"trak", b"mdia", b"minf", b"stbl"] {
        from += moov[from..].windows(4).position(|w| w == kind).unwrap();
        let size = (be32(&moov, from - 4) + more.len()) as u32;
        moov[from - 4..from].copy_from_slice(&size.to_be_bytes());
    }
    let (_, report) = repair(&[made.headless(), moov].concat(), None).unwrap();
    assert_eq!(report.guesses, [Guess::DetailsLeftOut]);
}

#[test]
fn frames_keep_their_display_order_beside_damaged_sound() {
    for codec in [Codec::Avc, Codec::Hevc] {
        let (made, good) = pair(&Spec {
            codec,
            b_frames: true,
            ..SPEC
        });
        // Between a frame and the B-frame that is shown before it.
        for chunk in 0..24 {
            let mut data = made.headless();
            overwrite(&mut data, made.sound[chunk * 3 + 1].0, 60, 9);
            let (file, report) = repair(&data, Some(&good.data)).unwrap();
            assert_eq!(report.damaged_places, 1, "{codec:?} {chunk}");
            assert_eq!(tools::delays(&file), made.delays, "{codec:?} {chunk}");
        }
    }
}

#[test]
fn sound_as_long_as_a_chunk_of_another_track_is_not_dropped_in_silence() {
    for uneven in [false, true] {
        let spec = Spec {
            other: 700,
            other_alone: true,
            uneven,
            ..SPEC
        };
        // Every chunk of sound in turn is as long as the other track's.
        let sizes: Vec<usize> = make(&spec)
            .sound
            .chunks(3)
            .map(|chunk| chunk.iter().map(|sample| sample.1).sum())
            .collect();
        for &other in &sizes {
            let (made, good) = pair(&Spec {
                other,
                ..spec.clone()
            });
            let (file, report) = repair(&made.headless(), Some(&good.data)).unwrap();
            assert!(right(&file, &made, true), "{other}: {report:?}");
            assert_eq!(samples(&file, 1).len(), made.sound.len(), "{other}");
            // With an uneven frame rate nothing says whether sound is lost.
            if uneven {
                assert!(report.guesses.contains(&Guess::SoundMayDrift));
            }
        }
    }
}

/// The recording with its video said to be of a type that is not understood.
fn unknown_video(made: &Made) -> Vec<u8> {
    let mut data = made.data.clone();
    let at = data.windows(4).rposition(|w| w == b"avc1").unwrap();
    data[at..at + 4].copy_from_slice(b"apcn");
    data
}

#[test]
fn video_that_cannot_be_checked_is_reported() {
    let made = make(&SPEC);
    let data = unknown_video(&made);
    assert!(matches!(repair(&data, None), Err(Error::Unsupported(_))));
    // Reserved, but written only in part.
    let mut empty = data.clone();
    empty[made.video[40].0..made.media.1].fill(0);
    let (file, report) = repair(&empty, None).unwrap();
    assert_eq!(samples(&file, 0).len(), 40);
    assert!(report.guesses.contains(&Guess::VideoNotChecked));
    let mut open = data;
    open[made.media.0 - 8..made.media.0 - 4].fill(0);
    let (_, report) = repair(&open, None).unwrap();
    assert!(report.guesses.contains(&Guess::VideoNotChecked));
}

#[test]
fn damage_before_the_last_sound_is_counted() {
    let (made, good) = pair(&SPEC);
    let mut data = made.headless();
    overwrite(&mut data, made.video[58].0, 60, 4);
    overwrite(&mut data, made.video[59].0, 60, 5);
    let (file, report) = repair(&data, Some(&good.data)).unwrap();
    assert_eq!(samples(&file, 0).len(), 58);
    assert_eq!(samples(&file, 1).len(), 90);
    assert_eq!(report.damaged_places, 1);
}

#[test]
fn an_index_that_fits_only_the_start_gives_way_to_a_reference() {
    let (made, good) = pair(&SPEC);
    let mut data = made.data.clone();
    data[made.media.0 - 8..made.media.0 - 4].fill(0);
    data.drain(made.video[20].0 + 50..made.video[21].0 + 90);
    let (_, report) = repair(&data, None).unwrap();
    assert_eq!(report.method, Method::KeptIndex);
    // The header of the next frame is still there.
    assert_eq!(report.video.unwrap().frames, 21);
    assert!(report.damaged_places > 0);
    let (_, report) = repair(&data, Some(&good.data)).unwrap();
    assert_eq!(report.method, Method::Rebuilt, "{report:?}");
    // One frame has the start of the first and the end of the second.
    assert_eq!(report.video.unwrap().frames, 59);
    assert_eq!((report.damaged_places, report.tail_bytes), (1, 0));
    // A reference that does not match does not take the start away.
    let other = make(&Spec {
        codec: Codec::Hevc,
        ..SPEC
    });
    let (_, report) = repair(&data, Some(&other.data)).unwrap();
    assert_eq!(report.method, Method::KeptIndex);
    assert!(report.guesses.contains(&Guess::ReferenceNotUsed));
}

#[test]
fn starts_that_differ_in_the_reference_are_reported() {
    let (made, good) = pair(&Spec {
        b_frames: true,
        ..SPEC
    });
    let has = |reference: &[u8]| {
        let (_, report) = repair(&made.headless(), Some(reference)).unwrap();
        report.guesses.contains(&Guess::SoundStart)
    };
    assert!(!has(&good.data));
    // The video starts two frames after the first one that could be shown.
    let elst = good.data.windows(4).rposition(|w| w == b"elst").unwrap() + 4;
    let mut data = good.data.clone();
    data[elst + 12..elst + 16].copy_from_slice(&3000u32.to_be_bytes());
    assert!(has(&data));
    // The video starts with nothing at all.
    data[elst + 12..elst + 16].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(has(&data));
}

#[test]
fn a_long_stretch_of_sound_keeps_to_the_limits() {
    let (made, _) = pair(&SPEC);
    let good = make(&Spec { frames: 10, ..SPEC });
    let mut data = made.data[..made.video[2].0].to_vec();
    data[made.media.0 - 8..made.media.0 - 4].fill(0);
    for _ in 0..5 {
        for &(at, len) in &made.sound {
            data.extend(&made.data[at..at + len]);
        }
    }
    let limits = Limits {
        max_samples: 40,
        ..Limits::default()
    };
    let (broken, good) = (MemSource::new(data), MemSource::new(good.data));
    let mut totals = Vec::new();
    let plan = Plan::new(&broken, Some(&good), &limits, &mut |progress| {
        totals.push(progress.total);
        tools::go(progress)
    });
    let report = plan.unwrap().report().clone();
    assert!(report.stopped_early);
    assert_eq!(tools::sound_samples(&report), 40);
    // Learning from the reference and trying it out have progress of their own.
    totals.dedup();
    assert_eq!(totals.len(), 3);
}

/// When the first frame is shown and how the video is edited, in the ticks
/// of the video.
fn shown(file: &[u8]) -> (Vec<u32>, Option<(usize, usize)>) {
    let has_edit = file.windows(4).any(|w| w == b"elst");
    (tools::delays(file), has_edit.then(|| tools::edit(file)))
}

#[test]
fn a_picture_that_starts_late_through_reordering_keeps_its_distance_to_the_sound() {
    let (made, good) = pair(&Spec {
        b_frames: true,
        no_edits: true,
        ..SPEC
    });
    let late = |data: &[u8], reference: &[u8]| {
        let (file, report) = repair(data, Some(reference)).unwrap();
        (file, report.guesses.contains(&Guess::SoundStart))
    };
    // The same delays as in the recording's own index, and no edit list.
    let (file, reported) = late(&made.headless(), &good.data);
    assert!(!reported);
    assert_eq!(shown(&file), shown(&made.data));
    assert_eq!(shown(&file), (made.delays.clone(), None));

    // An edit list that takes back half of the delay.
    let (_, edited) = pair(&Spec {
        b_frames: true,
        ..SPEC
    });
    let mut data = edited.data.clone();
    let elst = data.windows(4).rposition(|w| w == b"elst").unwrap() + 4;
    data[elst + 12..elst + 16].copy_from_slice(&500u32.to_be_bytes());
    let (file, reported) = late(&made.headless(), &data);
    assert!(!reported);
    assert_eq!(shown(&file).1.unwrap().1, 500);

    // Two frames need no reordering, so there is no delay to keep.
    let cut = made.cut(made.video[2].0 - made.media.0);
    let (_, reported) = late(&cut, &good.data);
    assert!(reported);
    // Without sound there is nothing to be apart from.
    let silent = |spec: &Spec| {
        pair(&Spec {
            audio: Audio::None,
            ..spec.clone()
        })
    };
    let (made, good) = silent(&Spec {
        b_frames: true,
        no_edits: true,
        ..SPEC
    });
    assert!(!late(&made.headless(), &good.data).1);
}

#[test]
fn a_whole_file_with_sound_that_cannot_be_checked_says_so() {
    for audio in [Audio::Pcm, Audio::Opus] {
        let made = make(&Spec { audio, ..SPEC });
        let error = repair(&made.data, None).unwrap_err();
        let text = error.to_string();
        assert!(matches!(error, Error::Unsupported(_)), "{audio:?}: {text}");
        assert!(text.contains("whole") && text.contains("sound"), "{text}");
        let error = repair(&unknown_video(&made), None).unwrap_err();
        assert!(error.to_string().contains("video and sound"), "{error}");
    }
    for audio in [Audio::None, Audio::Aac] {
        let made = make(&Spec { audio, ..SPEC });
        let outcome = repair(&made.data, None);
        assert!(matches!(outcome, Err(Error::NothingToRepair)));
    }
}

/// Repairs until `stop` says so.
fn stopped(broken: Vec<u8>, reference: &[u8], mut stop: impl FnMut(u64, u64) -> bool) -> bool {
    let (broken, good) = (MemSource::new(broken), MemSource::new(reference.to_vec()));
    let plan = Plan::new(&broken, Some(&good), &Limits::default(), &mut |progress| {
        if stop(progress.done, progress.total) {
            std::ops::ControlFlow::Break(())
        } else {
            std::ops::ControlFlow::Continue(())
        }
    });
    matches!(plan, Err(Error::Cancelled))
}

#[test]
fn reading_an_empty_end_can_be_stopped() {
    let (made, good) = pair(&SPEC);
    let mut data = made.headless();
    data.resize(data.len() + (20 << 20), 0);
    // The end is read twice: for frames, and to see that it is empty.
    let (size, mut last, mut again) = (data.len() as u64, 0, false);
    assert!(stopped(data, &good.data, |done, total| {
        if total == size {
            again |= done < last;
            last = done;
        }
        again && done > 8 << 20
    }));
}

#[test]
fn learning_from_the_reference_can_be_stopped() {
    let (made, good) = pair(&SPEC);
    let size = good.data.len() as u64;
    assert!(stopped(made.headless(), &good.data, |_, total| total == size));
}

/// `parts` of the media, each in an `mdat` of its own, without an index.
fn in_parts(made: &Made, parts: &[&[u8]]) -> Vec<u8> {
    let mut data = made.data[..made.media.0 - 8].to_vec();
    for part in parts {
        data.extend(bx(b"mdat", part));
    }
    data
}

#[test]
fn a_frame_cut_off_before_more_media_is_not_forgotten() {
    let (made, good) = pair(&SPEC);
    let first = &made.data[made.media.0..made.video[20].0 + 40];
    // Nothing follows: the last frame is the one that was cut.
    let data = in_parts(&made, &[first, &[0; 64]]);
    let (_, report) = repair(&data, Some(&good.data)).unwrap();
    assert_eq!(report.video.as_ref().unwrap().frames, 20);
    assert!(report.last_frame_cut, "{report:?}");
    // Frames follow: one is missing between them.
    let rest = &made.data[made.video[22].0..made.media.1];
    let data = in_parts(&made, &[first, rest]);
    let (_, report) = repair(&data, Some(&good.data)).unwrap();
    assert_eq!(report.video.as_ref().unwrap().frames, 58);
    assert!(!report.last_frame_cut, "{report:?}");
    assert_eq!(report.damaged_places, 1, "{report:?}");
}

#[test]
fn a_mismatch_is_seen_after_a_long_search() {
    let good = make(&SPEC);
    let other = make(&Spec {
        codec: Codec::Hevc,
        ..SPEC
    });
    let mut data = other.headless();
    data.extend(made::nested(1 << 20));
    let error = repair(&data, Some(&good.data)).unwrap_err();
    assert!(matches!(error, Error::ReferenceMismatch(_)), "{error}");
}

#[test]
fn a_few_more_frames_are_not_worth_the_sound_or_the_timing() {
    let method = |spec: &Spec, at: usize| {
        let (made, good) = pair(spec);
        let mut data = made.data.clone();
        data[made.media.0 - 8..made.media.0 - 4].fill(0);
        data.drain(made.video[at].0 + 50..made.video[at + 1].0 + 90);
        let (_, report) = repair(&data, Some(&good.data)).unwrap();
        // The report says when there was more to have.
        assert_eq!(
            report.guesses.contains(&Guess::RebuildGivesLittle),
            report.method == Method::KeptIndex
        );
        report.method
    };
    // This sound can be kept, but not found again.
    let opus = Spec {
        audio: Audio::Opus,
        ..SPEC
    };
    assert_eq!(method(&opus, 54), Method::KeptIndex);
    assert_eq!(method(&opus, 14), Method::Rebuilt);
    // Only the index knows how long each frame is shown.
    let uneven = Spec {
        uneven: true,
        ..SPEC
    };
    assert_eq!(method(&uneven, 56), Method::KeptIndex);
    assert_eq!(method(&uneven, 14), Method::Rebuilt);
    // With an even frame rate, every frame more is a gain.
    assert_eq!(method(&SPEC, 56), Method::Rebuilt);
}

#[test]
fn sound_that_starts_late_in_the_reference_is_always_reported() {
    let spec = Spec {
        b_frames: true,
        no_edits: true,
        ..SPEC
    };
    let (made, _) = pair(&spec);
    let repaired = |sound_late: u32| {
        let (_, good) = pair(&Spec {
            sound_late,
            ..spec.clone()
        });
        let (file, report) = repair(&made.headless(), Some(&good.data)).unwrap();
        (shown(&file), report.guesses.contains(&Guess::SoundStart))
    };
    // The picture is 33 ms late, so the sound still comes first. The delay of
    // the picture is in every recording, that of the sound may not be.
    for (late, reported) in [(0, false), (1, false), (20, true), (33, true), (60, true)] {
        let whole = (made.delays.clone(), None);
        assert_eq!(repaired(late), (whole, reported), "{late} ms");
    }
    // Two frames need no reordering. That they start with the sound, as in
    // this reference, is chance.
    let cut = made.cut(made.video[2].0 - made.media.0);
    let (_, good) = pair(&Spec {
        sound_late: 33,
        ..spec.clone()
    });
    let (_, report) = repair(&cut, Some(&good.data)).unwrap();
    assert!(report.guesses.contains(&Guess::SoundStart));
}

#[test]
fn a_coarse_time_scale_does_not_hide_that_sound_starts_late() {
    let made = make(&SPEC);
    for (sound_late, reported) in [(0, false), (39, true)] {
        let mut good = make(&Spec { sound_late, ..SPEC });
        // The video counts in frames, 25 in a second.
        let find = |kind: &[u8; 4]| good.data.windows(4).position(|w| w == kind).unwrap() + 4;
        let (mdhd, stts) = (find(b"mdhd"), find(b"stts"));
        assert_eq!(be32(&good.data, stts + 4), 1);
        good.data[mdhd + 12..mdhd + 16].copy_from_slice(&25u32.to_be_bytes());
        good.data[stts + 12..stts + 16].copy_from_slice(&1u32.to_be_bytes());
        let (_, report) = repair(&made.headless(), Some(&good.data)).unwrap();
        assert_eq!(report.guesses.contains(&Guess::SoundStart), reported);
    }
}

/// Counts the bytes read from it.
struct Counted(MemSource, std::sync::atomic::AtomicU64);

impl ajian_io::ReadAt for Counted {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> ajian_io::Result<usize> {
        let read = self.0.read_at(offset, buf)?;
        self.1
            .fetch_add(read as u64, std::sync::atomic::Ordering::Relaxed);
        Ok(read)
    }

    fn size(&self) -> u64 {
        self.0.size()
    }
}

#[test]
fn looking_for_other_video_ends_soon() {
    let good = make(&SPEC);
    // Each piece of media starts a frame that is far too long for it, and
    // breaks the rules only at its end.
    let mut data = good.data[..good.media.0 - 8].to_vec();
    for _ in 0..100 {
        data.extend(bx(b"mdat", &[0, 0x80, 0, 0, 0x65, 0xFF, 0xFF, 0xFF]));
    }
    let mut rest = vec![0xFF; 9 << 20];
    rest[(8 << 20) - 1700..(8 << 20) - 1697].copy_from_slice(&[0, 0, 1]);
    data.extend(bx(b"free", &rest));
    let broken = Counted(MemSource::new(data), Default::default());
    let read = || broken.1.load(std::sync::atomic::Ordering::Relaxed);
    let mut told = 0;
    let good = MemSource::new(good.data);
    let plan = Plan::new(&broken, Some(&good), &Limits::default(), &mut |progress| {
        told = read();
        tools::go(progress)
    });
    // Nobody is asked whether to go on from here.
    let after = (read() - told) >> 20;
    assert!(after < 80, "{after} MiB");
    let error = plan.err().unwrap();
    assert!(matches!(error, Error::ReferenceMismatch(_)), "{error}");
}

/// A recording of 1280x720 with its parameter sets in the media.
fn small(codec: Codec) -> Spec {
    Spec {
        codec,
        width: 1280,
        height: 720,
        sets_inside: true,
        ..SPEC
    }
}

#[test]
fn a_size_that_the_recording_itself_denies_is_not_written() {
    let refused =
        |broken: &[u8], reference: &Spec| match repair(broken, Some(&make(reference).data)) {
            Err(Error::ReferenceMismatch(why)) => why,
            other => panic!("{:?}", other.map(|(_, report)| report)),
        };
    for codec in [Codec::Avc, Codec::Hevc] {
        // The reference has its own parameter sets in the index alone.
        let large = Spec { codec, ..SPEC };
        let made = make(&small(codec));
        let mut damaged = made.headless();
        // The first parameter sets are lost, the next ones are not.
        overwrite(&mut damaged, made.media.0, 40, 3);
        for broken in [made.headless(), damaged] {
            let why = refused(&broken, &large);
            assert!(
                why.contains("1280x720") && why.contains("1920x1088"),
                "{why}"
            );
        }
    }
    // The same size, but frame numbers of another length.
    let made = make(&Spec {
        frame_num_bits: 9,
        sets_inside: true,
        ..SPEC
    });
    let why = refused(&made.headless(), &SPEC);
    assert!(why.contains("other codec settings"), "{why}");
    let made = make(&Spec {
        profile: 66,
        sets_inside: true,
        ..SPEC
    });
    let why = refused(&made.headless(), &SPEC);
    assert!(why.contains("another profile"), "{why}");
}

#[test]
fn parameter_sets_that_only_the_recording_has_inside_are_kept() {
    for codec in [Codec::Avc, Codec::Hevc] {
        let good = make(&Spec {
            codec,
            seed: 9,
            ..SPEC
        });
        for (pps_id, spare_set) in [(0, false), (1, false), (0, true)] {
            let made = make(&Spec {
                codec,
                sets_inside: true,
                pps_id,
                spare_set,
                ..SPEC
            });
            let (file, report) = repair(&made.headless(), Some(&good.data)).unwrap();
            assert!(right(&file, &made, true));
            assert_eq!(samples(&file, 0).len(), 60);
            assert!(!doubts(&report), "{report:?}");
            let doubt = report.guesses.contains(&Guess::SettingsNotConfirmed);
            assert_eq!(doubt, pps_id == 1 || spare_set, "{codec:?} {pps_id}");
        }
    }
}

/// Puts `old` over `data` from `at` on, as when space on a card was used
/// before.
fn leave(data: &mut [u8], at: usize, old: &[u8]) {
    data[at..at + old.len()].copy_from_slice(old);
}

#[test]
fn remains_of_another_video_never_refuse_a_recording() {
    for codec in [Codec::Avc, Codec::Hevc] {
        // One key frame at the start only, several, and sets in the media.
        for (group, sets_inside) in [(60, false), (12, false), (12, true), (60, true)] {
            let spec = Spec {
                codec,
                group,
                sets_inside,
                ..SPEC
            };
            let (made, good) = pair(&spec);
            let outside = pair(&Spec {
                sets_inside: false,
                ..spec.clone()
            })
            .1;
            let other = make(&Spec {
                frames: 40,
                group: 5,
                // No frame is as long as the one it is written over. If it
                // were, it would look like the recording's own.
                spare_set: true,
                ..small(codec)
            });
            let old = |frames: usize, cut: usize| {
                let (at, len) = other.video[frames - 1];
                &other.data[other.media.0..at + len - len / 4 * cut]
            };
            // One key frame, and a longer piece with several, whole or cut off
            // within a key frame, whose length then covers good frames.
            for (frames, cut) in [(1, 0), (13, 0), (1, 1), (1, 3), (11, 1), (11, 3)] {
                for place in [0, 1, 12, 30, 45] {
                    let mut data = made.headless();
                    let at = made.video[place].0;
                    let room = data.len() - at;
                    let old = old(frames, cut);
                    let old = &old[..old.len().min(room)];
                    leave(&mut data, at, old);
                    for good in [&good, &outside] {
                        let name =
                            format!("{codec:?} {group} {sets_inside} {frames}-{cut} at {place}");
                        let (file, report) = repair(&data, Some(&good.data))
                            .unwrap_or_else(|error| panic!("{name}: {error}"));
                        let found = samples(&file, 0);
                        let own = made.video.iter().filter(|&&(at, len)| {
                            let frame = &made.data[at..at + len];
                            data[at..at + len] == *frame && found.contains(&frame)
                        });
                        let left = made
                            .video
                            .iter()
                            .filter(|&&(at, len)| data[at..at + len] == made.data[at..at + len]);
                        // The two beside the damage may be lost with it.
                        assert!(own.count() + 2 >= left.count(), "{name}");
                        assert!(doubts(&report), "{name}");
                        let warned = report.guesses.contains(&Guess::SettingsDisputed);
                        // A picture that is cut off may not be recognised. It
                        // is damage then, which the report names.
                        assert!(warned || cut > 0, "{name}: {report:?}");
                    }
                }
            }
            // An older and longer recording behind the frames.
            let mut data = made.headless();
            data.resize(data.len() + 5000, 0);
            for _ in 0..5 {
                data.extend(&other.data[other.media.0..other.media.1]);
            }
            let (file, report) = repair(&data, Some(&good.data)).unwrap();
            assert!(samples(&file, 0).len() >= 60 && doubts(&report));
        }
    }
}

#[test]
fn a_recording_is_refused_only_when_most_of_it_speaks_against_the_reference() {
    for codec in [Codec::Avc, Codec::Hevc] {
        let good = make(&Spec {
            codec,
            seed: 9,
            ..SPEC
        });
        let reason = |data: &[u8]| match repair(data, Some(&good.data)) {
            Err(Error::ReferenceMismatch(why)) => Some(why),
            Ok((_, report)) => {
                assert!(report.guesses.contains(&Guess::SettingsDisputed));
                None
            }
            Err(other) => panic!("{other}"),
        };
        // Another size. The frames between two damaged places say nothing
        // about it, but all others do.
        let group = |group| Spec {
            group,
            ..small(codec)
        };
        let other = make(&group(20));
        let mut data = other.headless();
        for place in [5, 12] {
            overwrite(&mut data, other.video[place].0 + 2, 700, 5);
        }
        let why = reason(&data).unwrap();
        assert!(why.contains("1280x720"), "{why}");
        // The end of a good recording behind an old one of three times its
        // length. One old key frame is not enough to refuse it.
        let old_then = |old: usize, own: &Spec| {
            let old = make(&group(old));
            let own = make(own);
            let (at, _) = own.video[48];
            // Where the new one starts, the old one is cut off.
            let mut data = old.data[old.media.0..old.media.1 - 700].to_vec();
            data.extend(&own.data[at..own.media.1]);
            data
        };
        let own = Spec { codec, ..SPEC };
        assert_eq!(reason(&old_then(60, &own)), None);
        // Nor are several, when its own sets are the reference's.
        let own = Spec {
            sets_inside: true,
            group: 12,
            ..own
        };
        assert_eq!(reason(&old_then(12, &own)), None);
    }
}

/// Recordings whose chunks lie apart in different ways.
fn layouts() -> Vec<Spec> {
    let varied = Spec {
        other: 1200,
        other_varies: 900,
        ..SPEC
    };
    let mut all = vec![
        varied.clone(),
        Spec {
            other: 1200,
            ..SPEC
        },
        Spec {
            per_chunk: 1,
            ..SPEC
        },
        Spec {
            per_chunk: 1,
            ..varied.clone()
        },
        Spec {
            other_alone: true,
            ..varied.clone()
        },
        Spec {
            other_every: 3,
            ..varied.clone()
        },
    ];
    for other_place in [Place::AfterSound, Place::Around] {
        all.push(Spec {
            other_place,
            ..varied.clone()
        });
    }
    for audio in [Audio::Pcm, Audio::Opus, Audio::None] {
        for spec in [&SPEC, &varied] {
            all.push(Spec {
                audio,
                ..spec.clone()
            });
        }
    }
    all
}

#[test]
fn remains_are_told_apart_whatever_lies_between_the_frames() {
    let mut wrong = Vec::new();
    for layout in layouts() {
        for codec in [Codec::Avc, Codec::Hevc] {
            // The other video may be of the same camera.
            let other = make(&Spec {
                group: 5,
                spare_set: true,
                ..Spec {
                    width: 1280,
                    height: 720,
                    sets_inside: true,
                    codec,
                    ..layout.clone()
                }
            });
            for (group, sets_inside) in [(60, false), (12, false), (60, true)] {
                let (made, good) = pair(&Spec {
                    codec,
                    group,
                    sets_inside,
                    ..layout.clone()
                });
                // With one key frame, and with three.
                for frames in [1, 11] {
                    for (cut, place) in [(0, 0), (700, 0), (700, 20)] {
                        let (at, len) = other.video[frames - 1];
                        let old = &other.data[other.media.0..at + len - cut.min(len / 2)];
                        let mut data = made.headless();
                        leave(&mut data, made.video[place].0, old);
                        let name = format!(
                            "{codec:?} {group} {sets_inside} {frames}-{cut} {place} {layout:?}"
                        );
                        match repair(&data, Some(&good.data)) {
                            Ok((_, report)) if doubts(&report) => {}
                            other => wrong.push((name, other.map(|(_, report)| report))),
                        }
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} wrong: {wrong:#?}", wrong.len());
}

#[test]
fn another_size_is_refused_whatever_lies_between_the_frames() {
    let mut wrong = Vec::new();
    for layout in layouts() {
        for codec in [Codec::Avc, Codec::Hevc] {
            let good = make(&Spec {
                codec,
                seed: 9,
                ..layout.clone()
            });
            let made = make(&Spec {
                codec,
                width: 1280,
                height: 720,
                sets_inside: true,
                ..layout.clone()
            });
            let mut damaged = made.headless();
            overwrite(&mut damaged, made.video[30].0 + 2, 900, 5);
            for data in [made.headless(), damaged] {
                match repair(&data, Some(&good.data)) {
                    Err(Error::ReferenceMismatch(why)) => {
                        assert!(why.contains("1280x720"), "{why} {layout:?}");
                    }
                    other => {
                        let name = format!("{codec:?} {layout:?}");
                        wrong.push((name, other.map(|(_, report)| report)));
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} wrong: {wrong:#?}", wrong.len());
}

#[test]
fn an_edge_that_looks_like_a_usual_gap_does_not_refuse_a_recording() {
    for codec in [Codec::Avc, Codec::Hevc] {
        let old = make(&small(codec));
        let old = &old.data[old.video[0].0..][..old.video[0].1];
        // Another track whose chunks have one of a few sizes, each of them
        // many times.
        let sizes = Spec {
            codec,
            audio: Audio::None,
            other: 1200,
            other_varies: 20,
            ..SPEC
        };
        let own = make(&Spec {
            group: 60,
            ..sizes.clone()
        });
        let good = make(&Spec {
            frames: 600,
            seed: 9,
            ..sizes
        });
        let mut data = [old, &noise(1207, 3)].concat();
        data.extend(&own.data[own.video[2].0..own.media.1]);
        let (_, report) = repair(&data, Some(&good.data)).unwrap();
        assert!(report.guesses.contains(&Guess::SettingsDisputed));
        // Without anything at the edge, the key frames that follow and have
        // no sets tell the two apart.
        let (own, good) = pair(&Spec { codec, ..SPEC });
        let mut data = old.to_vec();
        data.extend(&own.data[own.video[1].0..own.media.1]);
        let (_, report) = repair(&data, Some(&good.data)).unwrap();
        assert!(report.guesses.contains(&Guess::SettingsDisputed));
    }
}

#[test]
fn sets_are_seen_where_a_usual_gap_seems_to_reach_past_them() {
    for codec in [Codec::Avc, Codec::Hevc] {
        let long = Spec {
            codec,
            audio: Audio::None,
            other: 1200,
            other_varies: 100,
            per_chunk: 1,
            ..SPEC
        };
        let good = make(&Spec {
            frames: 1200,
            seed: 9,
            ..long.clone()
        });
        let made = make(&Spec {
            width: 1280,
            height: 720,
            sets_inside: true,
            frames: 240,
            ..long
        });
        match repair(&made.headless(), Some(&good.data)) {
            Err(Error::ReferenceMismatch(why)) => assert!(why.contains("1280x720"), "{why}"),
            other => panic!("{codec:?} {:?}", other.map(|(_, report)| report)),
        }
    }
}

#[test]
fn an_old_key_frame_is_not_shown_before_the_frames_ahead_of_it() {
    let spec = Spec {
        codec: Codec::Hevc,
        open_groups: true,
        ..SPEC
    };
    let (made, good) = pair(&spec);
    let old = make(&Spec {
        frames: 260,
        group: 10,
        seed: 5,
        ..spec
    });
    // Its number, 250 of 256, could also be meant as one before the first.
    let mut data = made.headless();
    data.truncate(made.video[10].0);
    data.extend(&old.data[old.video[250].0..old.media.1]);
    let (file, _) = repair(&data, Some(&good.data)).unwrap();
    assert_eq!(samples(&file, 0).len(), 20);
    // All frames are shown in the order they are stored.
    assert!(!file.windows(4).any(|kind| kind == b"ctts"));
}

#[test]
fn remains_do_not_change_the_order_of_the_frames() {
    let spec = Spec {
        codec: Codec::Hevc,
        b_frames: true,
        group: 60,
        ..SPEC
    };
    let (made, good) = pair(&spec);
    // The same size, but its slices have one more bit before their number.
    let other = make(&Spec {
        extra_bits: 1,
        sets_inside: true,
        group: 5,
        ..spec
    });
    // Two key frames: the second does not follow damage.
    let (at, len) = other.video[6];
    let mut data = made.headless();
    leave(
        &mut data,
        made.video[20].0,
        &other.data[other.media.0..at + len],
    );
    let (file, report) = repair(&data, Some(&good.data)).unwrap();
    assert!(doubts(&report));
    let (have, want) = (tools::delays(&file), &made.delays);
    assert_eq!(have[have.len() - 12..], want[want.len() - 12..]);
}

#[test]
fn settings_that_change_do_not_refuse_the_part_before() {
    for codec in [Codec::Avc, Codec::Hevc] {
        let first = make(&Spec {
            codec,
            sets_inside: true,
            ..SPEC
        });
        let second = make(&small(codec));
        let mut data = first.headless();
        data.extend(&second.data[second.media.0..second.media.1]);
        for sets_inside in [false, true] {
            let good = make(&Spec {
                codec,
                sets_inside,
                seed: 9,
                ..SPEC
            });
            let (file, report) = repair(&data, Some(&good.data)).unwrap();
            for (have, &(at, len)) in samples(&file, 0).iter().zip(&first.video) {
                assert!(*have == &first.data[at..at + len]);
            }
            assert!(report.guesses.contains(&Guess::SettingsDisputed));
        }
    }
}

#[test]
fn sets_only_before_the_first_key_frame_give_the_warning() {
    for codec in [Codec::Avc, Codec::Hevc] {
        for group in [300, 60, 12] {
            let spec = Spec {
                group,
                frames: 300,
                ..small(codec)
            };
            let first = make(&spec);
            let rest = make(&Spec {
                sets_inside: false,
                ..spec
            });
            let mut data = first.data[first.video[0].0..][..first.video[0].1].to_vec();
            data.extend(&rest.data[rest.video[0].0 + rest.video[0].1..rest.media.1]);
            let good = make(&Spec { codec, ..SPEC });
            match repair(&data, Some(&good.data)) {
                Ok((_, report)) => {
                    assert!(report.guesses.contains(&Guess::SettingsDisputed));
                    assert!(!report.guesses.contains(&Guess::SettingsNotConfirmed));
                }
                // With one key frame, nothing says that it may be right.
                Err(Error::ReferenceMismatch(_)) => assert_eq!(group, 300, "{codec:?}"),
                Err(error) => panic!("{codec:?} {group}: {error}"),
            }
        }
    }
}

#[test]
fn remains_do_not_replace_the_picture_parameter_sets() {
    let (made, good) = pair(&Spec { group: 60, ..SPEC });
    // The same size, but coded another way under the same number.
    let other = make(&Spec {
        plain_coding: true,
        sets_inside: true,
        ..SPEC
    });
    let (start, len) = other.video[0];
    let mut data = made.headless();
    leave(&mut data, made.video[20].0, &other.data[start..start + len]);
    let (file, report) = repair(&data, Some(&good.data)).unwrap();
    let found = samples(&file, 0);
    let lost = made
        .video
        .iter()
        .filter(|&&(at, len)| !found.contains(&&made.data[at..at + len]));
    let lost = lost.count();
    // As many as the old frame covers, and those beside it.
    assert!(lost <= len / 1500 + 2 && doubts(&report), "{lost} lost");
    // A recording that was made that way keeps its own sets after damage.
    let made = make(&Spec {
        plain_coding: true,
        sets_inside: true,
        ..SPEC
    });
    let mut data = made.headless();
    overwrite(&mut data, made.media.0, 60, 2);
    let (file, _) = repair(&data, Some(&good.data)).unwrap();
    let last = made.video[59];
    assert_eq!(
        samples(&file, 0).last(),
        Some(&&made.data[last.0..last.0 + last.1])
    );
    assert!(samples(&file, 0).len() >= 47);
}

#[test]
fn old_key_frames_at_uneven_distances_do_not_refuse_a_recording() {
    for codec in [Codec::Avc, Codec::Hevc] {
        let old = make(&small(codec));
        let old = &old.data[old.video[0].0..][..old.video[0].1];
        let sizes = Spec {
            codec,
            audio: Audio::None,
            other: 1200,
            other_varies: 20,
            frames: 300,
            group: 300,
            ..SPEC
        };
        let own = make(&sizes);
        let good = make(&Spec {
            frames: 600,
            seed: 9,
            ..sizes
        });
        // Each old key frame ends in a gap like many others. The last places
        // are nearly even, but not even enough.
        for places in [[0, 100, 250], [0, 2, 152], [0, 100, 224]] {
            let mut data = Vec::new();
            for (i, place) in places.into_iter().enumerate() {
                let next = places.get(i + 1);
                let end = next.map_or(own.media.1, |&next| own.video[next].0);
                data.extend([old, &noise(1207, 3)].concat());
                data.extend(&own.data[own.video[place + 2].0.min(end)..end]);
            }
            let (_, report) = repair(&data, Some(&good.data))
                .unwrap_or_else(|error| panic!("{codec:?} {places:?}: {error}"));
            assert!(report.guesses.contains(&Guess::SettingsDisputed));
        }
    }
}

#[test]
fn a_recording_is_not_said_to_contradict_when_it_does_not() {
    for codec in [Codec::Avc, Codec::Hevc] {
        let (made, good) = pair(&Spec { codec, ..SPEC });
        let (_, report) = repair(&made.headless(), Some(&good.data)).unwrap();
        assert!(report.guesses.contains(&Guess::SettingsNotConfirmed));
        assert!(!report.guesses.contains(&Guess::SettingsDisputed));
    }
}

#[test]
fn looking_back_from_a_key_frame_can_be_stopped() {
    let sizes = Spec {
        audio: Audio::None,
        other: 1200,
        other_varies: 20,
        ..SPEC
    };
    let good = make(&Spec {
        frames: 600,
        ..sizes
    });
    let (data, keys) = made::long_looks(&sizes);
    let size = data.len() as u64;
    let (broken, good) = (MemSource::new(data), MemSource::new(good.data));
    let mut asked = 0;
    let _ = Plan::new(&broken, Some(&good), &Limits::default(), &mut |progress| {
        asked += u32::from(progress.total == size);
        tools::go(progress)
    });
    // Between two frames alone, it would be asked once for each.
    assert!(
        asked > 2 * keys,
        "asked {asked} times for {keys} key frames"
    );
}

#[test]
fn a_damaged_first_box_is_not_copied() {
    for codec in [Codec::Avc, Codec::Hevc] {
        let (made, good) = pair(&Spec { codec, ..SPEC });
        for size in [8, 10, 15] {
            let mut data = made.cut(made.media.1 - made.media.0);
            assert_eq!(&data[4..8], b"ftyp");
            data[..4].copy_from_slice(&u32::to_be_bytes(size));
            let (file, _) = repair(&data, Some(&good.data)).unwrap();
            assert_eq!(&file[..16], &good.data[..16], "{codec:?} {size}");
        }
    }
}

#[test]
fn slow_media_can_be_stopped_at_any_time() {
    let good = make(&SPEC);
    let data = made::many_sets(3 << 20);
    let size = data.len() as u64;
    let (broken, good) = (MemSource::new(data), MemSource::new(good.data));
    let mut asked = 0;
    let _ = Plan::new(&broken, Some(&good), &Limits::default(), &mut |progress| {
        asked += u32::from(progress.total == size);
        tools::go(progress)
    });
    // Its size alone would give one.
    assert!(asked > 3, "asked {asked} times");
}

#[test]
fn what_only_looks_like_other_parameter_sets_does_not_refuse_a_recording() {
    for codec in [Codec::Avc, Codec::Hevc] {
        let (made, good) = pair(&Spec { codec, ..SPEC });
        let other = make(&Spec {
            frames: 13,
            ..small(codec)
        });
        // Only the sets, without a frame that needs them, in the middle of a
        // damaged frame.
        let (start, len) = other.video[0];
        let pps = start + 4 + be32(&other.data, start);
        let sets = &other.data[start..pps + 4 + be32(&other.data, pps)];
        let mut data = made.headless();
        let (at, _) = made.video[7];
        overwrite(&mut data, at, 600, 5);
        data[at + 100..][..sets.len()].copy_from_slice(sets);
        let (file, report) = repair(&data, Some(&good.data)).unwrap();
        assert!(samples(&file, 0).len() >= 58 && doubts(&report));
        // A place that holds a whole key frame of another recording, as when
        // a cluster was used again.
        let mut data = made.headless();
        data[at + 100..][..len].copy_from_slice(&other.data[start..start + len]);
        let (file, report) = repair(&data, Some(&good.data)).unwrap();
        assert!(samples(&file, 0).len() >= 45 && doubts(&report));
        // An older recording, left in space that was reserved.
        let mut data = made.headless();
        data.resize(data.len() + 5000, 0);
        data.extend(&other.data[other.media.0..other.media.1]);
        let (file, report) = repair(&data, Some(&good.data)).unwrap();
        assert!(samples(&file, 0).len() >= 60 && doubts(&report));
    }
}
