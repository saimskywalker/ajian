//! Repairing in memory, and a small, separate reader of the output.

#![allow(dead_code, unreachable_pub)]

use std::ops::ControlFlow;

use ajian_io::{MemSource, ReadAt};
use ajian_repair::{Error, Limits, Plan, Progress, Report, SoundReport};

use crate::made::{Made, Spec, make};

pub fn go(_: Progress) -> ControlFlow<()> {
    ControlFlow::Continue(())
}

/// Repairs `broken` in memory and lets the crate check the result.
pub fn repair(broken: &[u8], reference: Option<&[u8]>) -> Result<(Vec<u8>, Report), Error> {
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

pub fn sound_samples(report: &Report) -> u64 {
    match &report.sound {
        SoundReport::Found { samples, .. } => *samples,
        _ => 0,
    }
}

/// The recording and a reference from the same camera.
pub fn pair(spec: &Spec) -> (Made, Made) {
    let reference = Spec {
        frames: 30,
        seed: spec.seed + 100,
        ..spec.clone()
    };
    (make(spec), make(&reference))
}

pub fn be32(data: &[u8], at: usize) -> usize {
    u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as usize
}

/// The body of the box at `path`; a number picks one of several.
pub fn dig<'a>(mut data: &'a [u8], path: &[(&[u8; 4], usize)]) -> &'a [u8] {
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

pub fn table<'a>(file: &'a [u8], track: usize, kind: &[u8; 4]) -> &'a [u8] {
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
pub fn samples(file: &[u8], track: usize) -> Vec<&[u8]> {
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
pub fn assert_holds(file: &[u8], made: &Made, video: usize, sound: usize) {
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

pub fn delays(file: &[u8]) -> Vec<u32> {
    let ctts = table(file, 0, b"ctts");
    (0..be32(ctts, 4))
        .flat_map(|i| {
            let (n, delay) = (be32(ctts, 8 + i * 8), be32(ctts, 12 + i * 8));
            std::iter::repeat_n(delay as u32 / 1000, n)
        })
        .collect()
}

/// How long the video is shown, in milliseconds, and where it starts.
pub fn edit(file: &[u8]) -> (usize, usize) {
    let path = [(b"moov", 0), (b"trak", 0), (b"edts", 0), (b"elst", 0)];
    let elst = dig(file, &path);
    assert_eq!((elst[0], be32(elst, 4)), (1, 1));
    (be32(elst, 12), be32(elst, 20))
}
