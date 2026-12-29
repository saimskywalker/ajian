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

use ajian_repair::{Error, Guess, Method, Report, SoundReport};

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
                    let room = made.media.1 - made.media.0 - 70_000;
                    let at = made.media.0 + be32(&picks, 0) % (1 << 24) % room;
                    let len = 1 + (be32(&picks, 4) % (1 << 24) % 30_000) / (1 << (seed % 8));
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
