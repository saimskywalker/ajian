//! Putting back MP4 files whose clusters interleave with other files, on
//! disks built here: whole files in several patterns, damaged files and
//! hostile ones.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use std::time::{Duration, Instant};

use ajian_formats::{Format, Measure};
use ajian_io::MemSource;
use ajian_model::Extent;
use ajian_rebuild::{Limits, Rebuilt, rebuild_mp4};

// ---- Random numbers --------------------------------------------------------

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// A number in `lo..=hi`.
    fn range(&mut self, lo: usize, hi: usize) -> usize {
        lo + (self.next() % (hi - lo + 1) as u64) as usize
    }

    /// Bytes as compressed media has them, without zeros, so that no
    /// `00 00 0x` appears inside a NAL unit.
    fn nonzero(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| (self.next() % 255 + 1) as u8).collect()
    }

    fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| (self.next() >> 24) as u8).collect()
    }
}

// ---- An MP4 builder --------------------------------------------------------

fn bx(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out
}

fn full(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    bx(kind, &[&[0, 0, 0, 0], body].concat())
}

fn be32(n: usize) -> [u8; 4] {
    (n as u32).to_be_bytes()
}

#[derive(Clone, Copy)]
struct Spec {
    seed: u64,
    frames: usize,
    moov_first: bool,
    audio: bool,
    hevc: bool,
    /// Bytes in each NAL length.
    len_size: u8,
    /// Smallest and largest NAL unit.
    nal: (usize, usize),
    /// Every fifth frame has more than one NAL unit.
    multi_nal: bool,
    /// Chunk offsets as `co64`.
    wide: bool,
}

const SPEC: Spec = Spec {
    seed: 1,
    frames: 120,
    moov_first: false,
    audio: true,
    hevc: false,
    len_size: 4,
    nal: (60, 300),
    multi_nal: true,
    wide: false,
};

/// A track: its samples, grouped in chunks.
struct Track {
    video: bool,
    chunks: Vec<Vec<Vec<u8>>>,
}

fn nal_unit(spec: &Spec, rng: &mut Rng, header: &[u8]) -> Vec<u8> {
    let len = rng.range(spec.nal.0, spec.nal.1);
    let payload = rng.nonzero(len);
    let unit = [header, &payload].concat();
    let len = (unit.len() as u32).to_be_bytes();
    [&len[4 - spec.len_size as usize..], &unit].concat()
}

fn tracks(spec: &Spec) -> Vec<Track> {
    let mut rng = Rng::new(spec.seed);
    let mut video = Track {
        video: true,
        chunks: Vec::new(),
    };
    let mut audio = Track {
        video: false,
        chunks: Vec::new(),
    };
    let mut frame = 0;
    while frame < spec.frames {
        let per_chunk = rng.range(1, 2).min(spec.frames - frame);
        let mut chunk = Vec::new();
        for _ in 0..per_chunk {
            let (key, other, sei) = if spec.hevc {
                (
                    &[0x26u8, 0x01][..],
                    &[0x02u8, 0x01][..],
                    &[0x4Eu8, 0x01][..],
                )
            } else {
                (&[0x65u8][..], &[0x41u8][..], &[0x06u8][..])
            };
            let mut sample = Vec::new();
            if spec.multi_nal && frame % 5 == 0 {
                sample.extend(nal_unit(spec, &mut rng, sei));
            }
            sample.extend(nal_unit(
                spec,
                &mut rng,
                if frame % 30 == 0 { key } else { other },
            ));
            chunk.push(sample);
            frame += 1;
        }
        video.chunks.push(chunk);
        if spec.audio {
            let samples = rng.range(1, 2);
            audio.chunks.push(
                (0..samples)
                    .map(|_| {
                        let len = rng.range(40, 120);
                        rng.bytes(len)
                    })
                    .collect(),
            );
        }
    }
    if spec.audio {
        vec![video, audio]
    } else {
        vec![video]
    }
}

fn sample_entry(spec: &Spec, video: bool) -> Vec<u8> {
    if !video {
        let mut body = vec![0u8; 6];
        body.extend_from_slice(&[0, 1]);
        body.extend_from_slice(&[0; 8]);
        body.extend_from_slice(&[0, 2, 0, 16, 0, 0, 0, 0]);
        body.extend_from_slice(&(48_000u32 << 16).to_be_bytes());
        body.extend(full(b"esds", &[3, 25, 0, 1, 0]));
        return bx(b"mp4a", &body);
    }
    let mut body = vec![0u8; 6];
    body.extend_from_slice(&[0, 1]);
    body.extend_from_slice(&[0; 16]);
    body.extend_from_slice(&[0x05, 0x00, 0x02, 0xD0]);
    body.extend_from_slice(&[0, 0x48, 0, 0, 0, 0x48, 0, 0]);
    body.extend_from_slice(&[0; 4]);
    body.extend_from_slice(&[0, 1]);
    body.extend_from_slice(&[0; 32]);
    body.extend_from_slice(&[0, 0x18, 0xFF, 0xFF]);
    if spec.hevc {
        let mut config = vec![1u8; 23];
        config[21] = 0x0C | (spec.len_size - 1);
        config[22] = 0;
        body.extend(bx(b"hvcC", &config));
        bx(b"hvc1", &body)
    } else {
        let config = [
            1,
            0x64,
            0,
            0x1F,
            0xFC | (spec.len_size - 1),
            0xE1,
            0,
            4,
            0x67,
            0x64,
            0,
            0x1F,
            1,
            0,
            2,
            0x68,
            0xEE,
        ];
        body.extend(bx(b"avcC", &config));
        body.extend(bx(b"pasp", &[0, 0, 0, 1, 0, 0, 0, 1]));
        bx(b"avc1", &body)
    }
}

fn trak(spec: &Spec, track: &Track, offsets: &[usize], id: u8) -> Vec<u8> {
    let sizes: Vec<usize> = track.chunks.iter().flatten().map(Vec::len).collect();
    let mut tkhd = vec![0u8; 80];
    tkhd[11] = id;
    let mdhd = [
        &[0u8; 8][..],
        &be32(30_000),
        &be32(sizes.len() * 1000),
        &[0x55, 0xC4, 0, 0],
    ]
    .concat();
    let handler = if track.video { b"vide" } else { b"soun" };
    let hdlr = [&[0u8; 4][..], handler, &[0; 12], b"Track\0"].concat();
    let header = if track.video {
        full(b"vmhd", &[0, 0, 0, 0, 0, 0, 0, 0])
    } else {
        full(b"smhd", &[0, 0, 0, 0])
    };
    let dinf = bx(
        b"dinf",
        &full(b"dref", &[&be32(1)[..], &full(b"url ", &[])].concat()),
    );
    let stsd = full(
        b"stsd",
        &[&be32(1)[..], &sample_entry(spec, track.video)].concat(),
    );
    let stts = full(b"stts", &[be32(1), be32(sizes.len()), be32(1000)].concat());
    // One stsc entry per change of samples per chunk.
    let mut stsc_entries: Vec<[usize; 2]> = Vec::new();
    for (i, chunk) in track.chunks.iter().enumerate() {
        if stsc_entries
            .last()
            .is_none_or(|last| last[1] != chunk.len())
        {
            stsc_entries.push([i + 1, chunk.len()]);
        }
    }
    let mut stsc = be32(stsc_entries.len()).to_vec();
    for [first, per] in &stsc_entries {
        stsc.extend([be32(*first), be32(*per), be32(1)].concat());
    }
    let stsc = full(b"stsc", &stsc);
    let mut stsz = [be32(0), be32(sizes.len())].concat();
    for size in &sizes {
        stsz.extend(be32(*size));
    }
    let stsz = full(b"stsz", &stsz);
    let stco = if spec.wide {
        let mut body = be32(offsets.len()).to_vec();
        for offset in offsets {
            body.extend((*offset as u64).to_be_bytes());
        }
        full(b"co64", &body)
    } else {
        let mut body = be32(offsets.len()).to_vec();
        for offset in offsets {
            body.extend(be32(*offset));
        }
        full(b"stco", &body)
    };
    let mut stbl = [stsd, stts].concat();
    if track.video {
        stbl.extend(full(b"stss", &[be32(1), be32(1)].concat()));
    }
    stbl.extend([stsc, stsz, stco].concat());
    let minf = bx(b"minf", &[header, dinf, bx(b"stbl", &stbl)].concat());
    let mdia = bx(
        b"mdia",
        &[full(b"mdhd", &mdhd), bx(b"hdlr", &hdlr), minf].concat(),
    );
    bx(b"trak", &[full(b"tkhd", &tkhd), mdia].concat())
}

fn moov(spec: &Spec, tracks: &[Track], offsets: &[Vec<usize>]) -> Vec<u8> {
    let mut mvhd = vec![0u8; 96];
    mvhd[11] = 0xE8;
    mvhd[95] = 3;
    let mut body = full(b"mvhd", &mvhd);
    for (i, (track, offsets)) in tracks.iter().zip(offsets).enumerate() {
        body.extend(trak(spec, track, offsets, i as u8 + 1));
    }
    body.extend(bx(b"udta", &bx(b"free", b"made here")));
    bx(b"moov", &body)
}

/// An MP4 file as `spec` says.
fn build(spec: &Spec) -> Vec<u8> {
    let tracks = tracks(spec);
    let ftyp = bx(b"ftyp", b"isom\0\0\x02\0isomavc1");
    // Chunks are written in turn, one of each track.
    let longest = tracks.iter().map(|t| t.chunks.len()).max().unwrap();
    let mut order = Vec::new();
    for c in 0..longest {
        for (t, track) in tracks.iter().enumerate() {
            if c < track.chunks.len() {
                order.push((t, c));
            }
        }
    }
    let layout = |media_start: usize| {
        let mut offsets: Vec<Vec<usize>> = tracks.iter().map(|_| Vec::new()).collect();
        let mut data = Vec::new();
        for &(t, c) in &order {
            offsets[t].push(media_start + data.len());
            for sample in &tracks[t].chunks[c] {
                data.extend_from_slice(sample);
            }
        }
        (offsets, data)
    };
    if spec.moov_first {
        let size = moov(spec, &tracks, &layout(0).0).len();
        let start = ftyp.len() + size + 8;
        let (offsets, data) = layout(start);
        [ftyp, moov(spec, &tracks, &offsets), bx(b"mdat", &data)].concat()
    } else {
        let start = ftyp.len() + 8 + 8;
        let (offsets, data) = layout(start);
        let free = bx(b"free", &[]);
        [
            ftyp,
            free,
            bx(b"mdat", &data),
            moov(spec, &tracks, &offsets),
        ]
        .concat()
    }
}

// ---- Disks -----------------------------------------------------------------

/// Files written into clusters in turns, the way two cameras or a camera
/// and its proxy recorder share a card.
struct Disk {
    bytes: Vec<u8>,
    starts: Vec<u64>,
    cs: usize,
}

/// Writes `files` in turns after `lead` clusters of other data; `turn` says
/// how many clusters file `f` writes in its next turn. The rest of a file's
/// last cluster holds what was there before.
///
/// A camera writes the index of a recording in one go when it closes the
/// file, so the turn that reaches the index writes the whole rest.
fn interleave(
    files: &[&[u8]],
    cs: usize,
    lead: usize,
    turn: &mut dyn FnMut(usize) -> usize,
) -> Disk {
    interleave_with(files, cs, lead, true, turn)
}

/// [`interleave`], and with `whole_index` false the index is written in
/// turns like the media.
fn interleave_with(
    files: &[&[u8]],
    cs: usize,
    lead: usize,
    whole_index: bool,
    turn: &mut dyn FnMut(usize) -> usize,
) -> Disk {
    let mut rng = Rng::new(99);
    let mut bytes = rng.nonzero(lead * cs);
    let mut pos = vec![0usize; files.len()];
    let mut starts = vec![0u64; files.len()];
    while pos.iter().zip(files).any(|(p, f)| p < &f.len()) {
        for (f, file) in files.iter().enumerate() {
            if pos[f] >= file.len() {
                continue;
            }
            if pos[f] == 0 {
                starts[f] = bytes.len() as u64;
            }
            let mut end = (pos[f] + turn(f) * cs).min(file.len());
            if whole_index && end > index_at(file) {
                end = file.len();
            }
            bytes.extend_from_slice(&file[pos[f]..end]);
            let slack = (cs - (end - pos[f]) % cs) % cs;
            bytes.extend(rng.nonzero(slack));
            pos[f] = end;
        }
    }
    bytes.extend(rng.nonzero(8 * cs));
    Disk { bytes, starts, cs }
}

/// Where the `moov` after the media starts, or the end of a file whose
/// index comes first.
fn index_at(file: &[u8]) -> usize {
    let mut pos = 0;
    let mut found = file.len();
    while pos + 8 <= file.len() {
        let size = u32::from_be_bytes(file[pos..pos + 4].try_into().unwrap()) as usize;
        if &file[pos + 4..pos + 8] == b"mdat" {
            found = pos + size;
        }
        if size < 8 {
            break;
        }
        pos += size;
    }
    found
}

impl Disk {
    fn rebuild(&self, files: usize) -> Vec<Option<Rebuilt>> {
        self.rebuild_with(files, &Limits::default())
    }

    fn rebuild_with(&self, files: usize, limits: &Limits) -> Vec<Option<Rebuilt>> {
        let source = MemSource::new(self.bytes.clone());
        let free = [Extent::new(0, self.bytes.len() as u64)];
        rebuild_mp4(
            &source,
            &self.starts[..files],
            self.cs as u64,
            0,
            &free,
            limits,
        )
    }

    fn read(&self, rebuilt: &Rebuilt) -> Vec<u8> {
        let mut out = Vec::new();
        for extent in &rebuilt.extents {
            out.extend_from_slice(
                &self.bytes[extent.offset as usize..(extent.offset + extent.len) as usize],
            );
        }
        assert_eq!(out.len() as u64, rebuilt.len);
        out
    }

    /// Asserts that every file came back exactly.
    fn assert_whole(&self, originals: &[&[u8]]) {
        let results = self.rebuild(originals.len());
        for (i, (original, result)) in originals.iter().zip(&results).enumerate() {
            let result = result
                .as_ref()
                .unwrap_or_else(|| panic!("file {i} was not put back"));
            assert!(self.read(result) == *original, "file {i} differs");
        }
    }
}

fn mp4() -> &'static dyn Format {
    *ajian_formats::all()
        .iter()
        .find(|f| f.extension() == "mp4")
        .unwrap()
}

fn whole(file: &[u8]) -> bool {
    mp4().measure(&MemSource::new(file.to_vec()), 0, u64::MAX)
        == Measure::Complete {
            len: file.len() as u64,
        }
}

fn spec(seed: u64) -> Spec {
    Spec { seed, ..SPEC }
}

// ---- Normal cases ----------------------------------------------------------

#[test]
fn the_builder_makes_whole_files() {
    for spec in [
        SPEC,
        Spec {
            moov_first: true,
            ..SPEC
        },
        Spec {
            hevc: true,
            len_size: 2,
            wide: true,
            ..SPEC
        },
    ] {
        assert!(whole(&build(&spec)));
    }
}

#[test]
fn one_file_in_one_piece() {
    let a = build(&SPEC);
    let disk = interleave(&[&a], 512, 3, &mut |_| 1000);
    disk.assert_whole(&[&a]);
}

#[test]
fn strict_alternation_cluster_by_cluster() {
    let a = build(&spec(1));
    let b = build(&spec(2));
    let disk = interleave(&[&a, &b], 512, 5, &mut |_| 1);
    disk.assert_whole(&[&a, &b]);
}

#[test]
fn runs_of_two_to_five_clusters() {
    for seed in 0..6 {
        let a = build(&spec(10 + seed));
        let b = build(&spec(20 + seed));
        let mut rng = Rng::new(seed);
        let disk = interleave(&[&a, &b], 512, 2, &mut |_| rng.range(2, 5));
        disk.assert_whole(&[&a, &b]);
    }
}

#[test]
fn long_runs_with_larger_clusters_and_big_samples() {
    let big = |seed| Spec {
        seed,
        frames: 200,
        nal: (2000, 9000),
        ..SPEC
    };
    let a = build(&big(3));
    let b = build(&big(4));
    let disk = interleave(&[&a, &b], 4096, 1, &mut |_| 8);
    disk.assert_whole(&[&a, &b]);
}

#[test]
fn one_file_ends_earlier() {
    let a = build(&Spec {
        frames: 40,
        ..spec(5)
    });
    let b = build(&Spec {
        frames: 200,
        ..spec(6)
    });
    let mut rng = Rng::new(7);
    let disk = interleave(&[&a, &b], 512, 4, &mut |_| rng.range(1, 3));
    disk.assert_whole(&[&a, &b]);
}

#[test]
fn three_recordings_at_once() {
    let a = build(&spec(30));
    let b = build(&spec(31));
    let c = build(&Spec {
        hevc: true,
        ..spec(32)
    });
    let mut rng = Rng::new(8);
    let disk = interleave(&[&a, &b, &c], 512, 4, &mut |_| rng.range(2, 4));
    disk.assert_whole(&[&a, &b, &c]);
}

#[test]
fn a_foreign_file_mixed_in() {
    // A document with zero padding: no NAL unit can hold its bytes.
    let foreign: Vec<u8> = (0..60_000)
        .map(|i| {
            if i % 64 < 40 {
                b'a' + (i % 26) as u8
            } else {
                0
            }
        })
        .collect();
    let a = build(&spec(40));
    let b = build(&spec(41));
    let mut rng = Rng::new(9);
    let disk = interleave(&[&a, &b, &foreign], 512, 4, &mut |_| rng.range(2, 4));
    disk.assert_whole(&[&a, &b]);
}

#[test]
fn moov_first() {
    let first = |seed| Spec {
        moov_first: true,
        ..spec(seed)
    };
    let a = build(&first(50));
    let b = build(&first(51));
    // The index must lie in one piece at the start.
    let mut turns = [0usize; 2];
    let disk = interleave(&[&a, &b], 4096, 2, &mut |f| {
        turns[f] += 1;
        if turns[f] == 1 { 3 } else { 1 + turns[f] % 3 }
    });
    disk.assert_whole(&[&a, &b]);
}

#[test]
fn moov_first_and_moov_last_together() {
    let a = build(&Spec {
        moov_first: true,
        ..spec(52)
    });
    let b = build(&spec(53));
    let disk = interleave(&[&a, &b], 4096, 2, &mut |_| 2);
    disk.assert_whole(&[&a, &b]);
}

#[test]
fn an_index_split_in_two() {
    // Runs of 16 clusters; the second file's index crosses from one of its
    // runs into the next.
    let a = build(&spec(60));
    for frames in [100, 110, 120, 130, 140] {
        let b = build(&Spec { frames, ..spec(61) });
        let disk = interleave_with(&[&a, &b], 512, 2, false, &mut |_| 16);
        disk.assert_whole(&[&a, &b]);
    }
}

#[test]
fn an_index_in_many_pieces_is_given_up() {
    // Only two pieces are tried; more is beyond what is searched.
    let a = build(&spec(62));
    let b = build(&spec(63));
    let disk = interleave_with(&[&a, &b], 512, 2, false, &mut |_| 1);
    let started = Instant::now();
    assert_eq!(disk.rebuild(2), vec![None, None]);
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn h265_with_two_byte_lengths_and_wide_offsets() {
    let hevc = |seed| Spec {
        hevc: true,
        len_size: 2,
        wide: true,
        ..spec(seed)
    };
    let a = build(&hevc(70));
    let b = build(&hevc(71));
    let mut rng = Rng::new(10);
    let disk = interleave(&[&a, &b], 512, 1, &mut |_| rng.range(2, 4));
    disk.assert_whole(&[&a, &b]);
}

#[test]
fn free_space_with_clusters_in_use_between() {
    // The files lie in the free clusters only; clusters in use (another
    // file that was not deleted) sit between them and are skipped.
    let a = build(&spec(80));
    let b = build(&spec(81));
    let cs = 512usize;
    let disk = interleave(&[&a, &b], cs, 2, &mut |_| 3);
    // Put a used cluster after every 7th cluster of the disk.
    let mut bytes = Vec::new();
    let mut free = Vec::new();
    let mut starts = Vec::new();
    for (i, cluster) in disk.bytes.chunks(cs).enumerate() {
        let at = bytes.len() as u64;
        if disk.starts.contains(&((i * cs) as u64)) {
            starts.push(at);
        }
        free.push(Extent::new(at, cs as u64));
        bytes.extend_from_slice(cluster);
        if i % 7 == 6 {
            bytes.extend(vec![0u8; cs]);
        }
    }
    let source = MemSource::new(bytes.clone());
    let results = rebuild_mp4(&source, &starts, cs as u64, 0, &free, &Limits::default());
    for (original, result) in [&a, &b].into_iter().zip(results) {
        let result = result.unwrap();
        let mut got = Vec::new();
        for extent in &result.extents {
            got.extend_from_slice(
                &bytes[extent.offset as usize..(extent.offset + extent.len) as usize],
            );
        }
        assert!(got == *original);
    }
}

/// The answer is either the file exactly or nothing, whatever the pattern.
#[test]
fn never_a_wrong_file() {
    let mut rebuilt = 0;
    for seed in 0..40u64 {
        let mut rng = Rng::new(seed + 1000);
        let a = build(&Spec {
            frames: rng.range(20, 150),
            moov_first: seed % 5 == 0,
            ..spec(seed + 100)
        });
        let b = build(&Spec {
            frames: rng.range(20, 150),
            nal: (100, 1500),
            ..spec(seed + 200)
        });
        let noise = Rng::new(seed).nonzero(20_000);
        let cs = [512, 1024, 4096][(seed % 3) as usize];
        let most = rng.range(1, 6);
        let mut runs = Rng::new(seed + 7);
        let files: Vec<&[u8]> = if seed % 4 == 0 {
            vec![&a, &b, &noise]
        } else {
            vec![&a, &b]
        };
        let disk = interleave_with(&files, cs, 3, seed % 3 != 1, &mut |_| runs.range(1, most));
        for (original, result) in [&a, &b].iter().zip(disk.rebuild(2)) {
            if let Some(result) = result {
                assert!(
                    disk.read(&result) == **original,
                    "seed {seed} gave a wrong file"
                );
                rebuilt += 1;
            }
        }
    }
    // Most patterns have enough to go on.
    eprintln!("{rebuilt} of 80 put back");
    assert!(rebuilt >= 40, "only {rebuilt} of 80 files put back");
}

// ---- Damaged and hostile input ---------------------------------------------

fn two_files(a: &[u8], b: &[u8]) -> Disk {
    interleave(&[a, b], 512, 2, &mut |_| 3)
}

#[test]
fn no_index_no_file() {
    let a = build(&spec(90));
    let b = build(&spec(91));
    // The first file loses its index: overwritten with zeros.
    let mut cut = a.clone();
    let moov = cut.len() - (cut.windows(4).rposition(|w| w == b"moov").unwrap() - 4);
    let len = cut.len();
    cut[len - moov..].fill(0);
    let disk = two_files(&cut, &b);
    let results = disk.rebuild(2);
    assert!(results[0].is_none());
    // The other one still comes back.
    assert!(disk.read(results[1].as_ref().unwrap()) == b);
}

#[test]
fn chunk_offsets_beyond_the_file() {
    let mut a = build(&spec(92));
    let at = a.windows(4).rposition(|w| w == b"stco").unwrap() + 12;
    a[at..at + 4].copy_from_slice(&u32::MAX.to_be_bytes());
    let b = build(&spec(93));
    let disk = two_files(&a, &b);
    assert!(disk.rebuild(2)[0].is_none());
}

#[test]
fn nal_lengths_that_lie() {
    let mut a = build(&Spec {
        multi_nal: false,
        ..spec(94)
    });
    // The length of a sample halfway through the media.
    let tracks_start = 48;
    let mut pos = tracks_start + a.len() / 3;
    // Walk to a NAL length: find the next video sample start by its header.
    while !(a[pos..pos + 2] == [0, 0] && a[pos + 4] == 0x41) {
        pos += 1;
    }
    a[pos + 2] ^= 0x10;
    let b = build(&spec(95));
    let disk = two_files(&a, &b);
    let results = disk.rebuild(2);
    assert!(results[0].is_none());
}

#[test]
fn all_zero_clusters() {
    let source = MemSource::new(vec![0; 1 << 20]);
    let free = [Extent::new(0, 1 << 20)];
    let started = Instant::now();
    let results = rebuild_mp4(
        &source,
        &[0, 4096, 65536],
        512,
        0,
        &free,
        &Limits::default(),
    );
    assert_eq!(results, vec![None, None, None]);
    assert!(started.elapsed() < Duration::from_secs(5));

    // Zero clusters inside the files are foreign data and are skipped.
    let a = build(&spec(96));
    let b = build(&spec(97));
    let zeros = vec![0u8; 3000];
    let disk = interleave(&[&a, &b, &zeros], 512, 2, &mut |_| 2);
    disk.assert_whole(&[&a, &b]);
}

#[test]
fn a_huge_sample_count() {
    let mut a = build(&spec(98));
    // stsz with one size for all samples and four billion of them.
    let at = a.windows(4).position(|w| w == b"stsz").unwrap() + 4;
    a[at + 4..at + 8].copy_from_slice(&1000u32.to_be_bytes());
    a[at + 8..at + 12].copy_from_slice(&u32::MAX.to_be_bytes());
    let b = build(&spec(99));
    let disk = two_files(&a, &b);
    let started = Instant::now();
    assert!(disk.rebuild(2)[0].is_none());
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn starts_that_are_not_files() {
    let a = build(&spec(100));
    let disk = interleave(&[&a], 512, 4, &mut |_| 2);
    let source = MemSource::new(disk.bytes.clone());
    let size = disk.bytes.len() as u64;
    let free = [Extent::new(0, size)];
    let limits = Limits::default();
    // Not on a cluster, outside the source, outside free space, noise.
    for start in [1, size + 512, u64::MAX, 512] {
        assert_eq!(
            rebuild_mp4(&source, &[start], 512, 0, &free, &limits),
            vec![None]
        );
    }
    assert_eq!(
        rebuild_mp4(&source, &[2048], 512, 0, &[], &limits),
        vec![None]
    );
    // Cluster sizes that cannot be used.
    for cs in [0, 1, 100, 1 << 40] {
        assert_eq!(
            rebuild_mp4(&source, &[2048], cs, 0, &free, &limits),
            vec![None]
        );
    }
    // The same start twice is one file.
    let results = rebuild_mp4(&source, &[2048, 2048], 512, 0, &free, &limits);
    assert!(results[0].is_some());
    assert!(results[1].is_none());
}

#[test]
fn small_limits_end_the_work_early() {
    let a = build(&spec(101));
    let b = build(&spec(102));
    let disk = two_files(&a, &b);
    for limits in [
        Limits {
            max_read: 10 * 512,
            ..Limits::default()
        },
        Limits {
            max_gap: 1,
            ..Limits::default()
        },
        Limits {
            max_samples: 10,
            ..Limits::default()
        },
        Limits {
            max_span: 10,
            ..Limits::default()
        },
        Limits {
            max_index: 100,
            ..Limits::default()
        },
    ] {
        assert_eq!(disk.rebuild_with(2, &limits), vec![None, None]);
    }
}

#[test]
fn noise_after_a_real_head() {
    // A sound head and then noise: no index is found, quickly.
    let a = build(&spec(103));
    let mut bytes = a[..600].to_vec();
    bytes.extend(Rng::new(5).bytes(2 << 20));
    let disk = Disk {
        bytes,
        starts: vec![0],
        cs: 512,
    };
    let started = Instant::now();
    assert_eq!(disk.rebuild(1), vec![None]);
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn a_moov_first_that_claims_to_be_huge() {
    // `ftyp`, then a `moov` header whose size no disk holds: the 32-bit
    // maximum, and a 64-bit size like the one the fuzz target found. The
    // file is refused without trying to allocate that much.
    let ftyp = bx(b"ftyp", b"isom\0\0\0\0isommp41");
    let huge_32 = [&u32::MAX.to_be_bytes()[..], b"moov"].concat();
    let huge_64 = [
        &1u32.to_be_bytes()[..],
        b"moov",
        &0x1818_18bb_c601_4000u64.to_be_bytes(),
    ]
    .concat();
    for moov in [huge_32, huge_64] {
        let mut bytes = [&ftyp[..], &moov].concat();
        bytes.extend(Rng::new(7).bytes(8192));
        let disk = Disk {
            bytes,
            starts: vec![0],
            cs: 512,
        };
        let started = Instant::now();
        assert_eq!(disk.rebuild(1), vec![None]);
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}

#[test]
fn a_moov_header_everywhere() {
    // Every cluster claims to hold the index where the file's index would
    // start; none parses. The number of tries is bounded.
    let a = build(&spec(104));
    let moov_at = a.windows(4).rposition(|w| w == b"moov").unwrap() - 4;
    let phase = moov_at % 512;
    let mut bytes = a[..moov_at - phase].to_vec();
    let mut fake = Rng::new(6).bytes(512);
    fake[phase..phase + 8].copy_from_slice(&[0, 0, 0x10, 0, b'm', b'o', b'o', b'v']);
    for _ in 0..2000 {
        bytes.extend_from_slice(&fake);
    }
    let disk = Disk {
        bytes,
        starts: vec![0],
        cs: 512,
    };
    let started = Instant::now();
    assert_eq!(disk.rebuild(1), vec![None]);
    assert!(started.elapsed() < Duration::from_secs(10));
}
