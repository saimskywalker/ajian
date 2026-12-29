//! `Plan` never panics on a broken recording and a reference made of
//! arbitrary bytes, or of recordings with arbitrary damage, and a file it
//! writes passes its own check, measures as whole and is not larger than
//! the media it was made from and an index.

#![no_main]

use std::ops::ControlFlow;

use ajian_formats::Measure;
use ajian_io::{MemSource, ReadAt};
use ajian_repair::{Limits, Plan, Progress};
use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;

#[path = "../../ajian-repair/tests/made/mod.rs"]
mod made;

#[derive(Arbitrary, Debug)]
struct Input {
    /// Picks the kind of recording.
    kind: u8,
    keep_index: bool,
    cut: u16,
    /// Bytes to change: which file, where, and to what.
    changes: Vec<(bool, u32, u8)>,
    /// Bytes to put over the media.
    over: (u16, Vec<u8>),
    /// Used as they are instead of the made files, when not empty.
    broken: Vec<u8>,
    reference: Vec<u8>,
}

fn go(_: Progress) -> ControlFlow<()> {
    ControlFlow::Continue(())
}

fuzz_target!(|input: Input| {
    let spec = made::Spec {
        codec: if input.kind & 1 == 0 {
            made::Codec::Avc
        } else {
            made::Codec::Hevc
        },
        audio: match input.kind >> 1 & 3 {
            0 => made::Audio::None,
            1 => made::Audio::Aac,
            2 => made::Audio::Pcm,
            _ => made::Audio::Opus,
        },
        b_frames: input.kind & 8 != 0,
        slices: if input.kind & 16 == 0 { 1 } else { 2 },
        sets_inside: input.kind & 32 != 0,
        other: if input.kind & 64 == 0 { 0 } else { 40 },
        frames: 4,
        ..made::SPEC
    };
    let good = made::make(&spec);
    let mut reference = good.data.clone();
    let media = good.media.1 - good.media.0;
    let mut broken = if input.keep_index {
        let mut data = good.data.clone();
        data[good.media.0 - 8..good.media.0 - 4].fill(0);
        data
    } else {
        good.cut(usize::from(input.cut) % (media + 1))
    };
    let at = good.media.0 + usize::from(input.over.0);
    for (to, from) in broken.iter_mut().skip(at).zip(&input.over.1) {
        *to = *from;
    }
    for &(in_reference, at, value) in input.changes.iter().take(64) {
        let (file, from) = if in_reference {
            // Most of a recording is noise; its index is what matters.
            (&mut reference, good.media.1)
        } else {
            (&mut broken, 0)
        };
        let from = if at & 1 == 0 { 0 } else { from };
        let len = file.len().saturating_sub(from);
        if len > 0 {
            file[from + at as usize / 2 % len] = value;
        }
    }
    if !input.broken.is_empty() {
        broken = input.broken;
    }
    if !input.reference.is_empty() {
        reference = input.reference;
    }

    let limits = Limits {
        max_index: 1 << 20,
        max_samples: 1 << 14,
    };
    let broken = MemSource::new(broken);
    let reference = MemSource::new(reference);
    let Ok(plan) = Plan::new(&broken, Some(&reference), &limits, &mut go) else {
        return;
    };
    let mut out = Vec::new();
    plan.write(&broken, &mut out, &mut go)
        .expect("the media is there");
    let report = plan.report();
    assert_eq!(out.len() as u64, report.output_bytes);
    assert!(report.used_bytes <= broken.size());
    let out = MemSource::new(out);
    plan.check(&broken, &out, &mut go).expect("it reads back");
    let mp4 = ajian_formats::all()
        .iter()
        .find(|format| format.extension() == "mp4")
        .expect("MP4 is known");
    assert_eq!(
        mp4.measure(&out, 0, u64::MAX),
        Measure::Complete { len: out.size() }
    );
});
