//! MP4 and QuickTime: measuring and metadata on files built here, whole,
//! damaged and hostile.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use std::sync::Mutex;
use std::time::{Duration, Instant};

use ajian_formats::{Format, Measure, Metadata, Stamp};
use ajian_io::{MemSource, ReadAt};
use ajian_model::Kind;

/// Seconds from 1904-01-01 to 1970-01-01.
const EPOCH_1904: u64 = 2_082_844_800;
/// The Unix time the built files say they were made at.
const TAKEN: i64 = 1_700_000_000;

fn mp4() -> &'static dyn Format {
    *ajian_formats::all()
        .iter()
        .find(|format| format.extension() == "mp4")
        .unwrap()
}

fn measure(data: &[u8]) -> Measure {
    mp4().measure(&MemSource::new(data.to_vec()), 0, u64::MAX)
}

fn metadata(data: &[u8]) -> Metadata {
    mp4().metadata(&MemSource::new(data.to_vec()), 0, data.len() as u64)
}

fn complete(data: &[u8]) -> Measure {
    Measure::Complete {
        len: data.len() as u64,
    }
}

fn truncated(valid: usize) -> Measure {
    Measure::Truncated {
        valid: valid as u64,
    }
}

/// Bytes that look like nothing in particular.
fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect()
}

// ---- A small builder -------------------------------------------------------

fn bx(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out
}

/// A box with a 64-bit size.
fn bx64(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = 1u32.to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(&((body.len() + 16) as u64).to_be_bytes());
    out.extend_from_slice(body);
    out
}

/// A box that starts with a version and flags.
fn full(kind: &[u8; 4], version: u8, body: &[u8]) -> Vec<u8> {
    bx(kind, &[&[version, 0, 0, 0], body].concat())
}

fn ftyp(major: &[u8; 4]) -> Vec<u8> {
    bx(b"ftyp", &[&major[..], &[0, 0, 2, 0], b"isomiso2"].concat())
}

#[derive(Clone, Copy, PartialEq)]
enum Tags {
    None,
    /// `udta` with QuickTime texts.
    QuickTime,
    /// `meta` with `keys` and `ilst`, as phones write it.
    Keys,
    /// `udta/meta/ilst` with `data` boxes.
    Itunes,
}

#[derive(Clone, Copy)]
struct Spec {
    brand: &'static [u8; 4],
    /// Version 1 headers and 64-bit chunk offsets.
    wide: bool,
    created: u64,
    timescale: u32,
    duration: u64,
    width: u16,
    height: u16,
    chunks: u32,
    chunk_len: u32,
    tags: Tags,
    fragmented: bool,
}

const SPEC: Spec = Spec {
    brand: b"isom",
    wide: false,
    created: EPOCH_1904 + TAKEN as u64,
    timescale: 600,
    duration: 1500,
    width: 1920,
    height: 1080,
    chunks: 5,
    chunk_len: 400,
    tags: Tags::None,
    fragmented: false,
};

fn mvhd(spec: &Spec) -> Vec<u8> {
    let mut body = Vec::new();
    if spec.wide {
        body.extend_from_slice(&spec.created.to_be_bytes());
        body.extend_from_slice(&spec.created.to_be_bytes());
        body.extend_from_slice(&spec.timescale.to_be_bytes());
        body.extend_from_slice(&spec.duration.to_be_bytes());
    } else {
        body.extend_from_slice(&(spec.created as u32).to_be_bytes());
        body.extend_from_slice(&(spec.created as u32).to_be_bytes());
        body.extend_from_slice(&spec.timescale.to_be_bytes());
        body.extend_from_slice(&(spec.duration as u32).to_be_bytes());
    }
    body.extend_from_slice(&[0; 80]);
    full(b"mvhd", u8::from(spec.wide), &body)
}

fn tkhd(wide: bool, width: u16, height: u16) -> Vec<u8> {
    // Times, track number and duration, then 52 bytes up to the size.
    let mut body = vec![0u8; if wide { 32 } else { 20 }];
    body.extend_from_slice(&[0; 52]);
    body.extend_from_slice(&(u32::from(width) << 16).to_be_bytes());
    body.extend_from_slice(&(u32::from(height) << 16).to_be_bytes());
    full(b"tkhd", u8::from(wide), &body)
}

fn hdlr(handler: &[u8; 4]) -> Vec<u8> {
    full(b"hdlr", 0, &[&[0; 4][..], handler, &[0; 13]].concat())
}

/// A sample table whose chunks lie one after the other from `base`, two
/// samples to a chunk.
fn stbl(spec: &Spec, base: u64) -> Vec<u8> {
    let mut stsz = vec![0u8; 4];
    stsz.extend_from_slice(&(spec.chunks * 2).to_be_bytes());
    for _ in 0..spec.chunks * 2 {
        stsz.extend_from_slice(&(spec.chunk_len / 2).to_be_bytes());
    }
    let mut offsets = spec.chunks.to_be_bytes().to_vec();
    for chunk in 0..spec.chunks {
        let offset = base + u64::from(chunk * spec.chunk_len);
        if spec.wide {
            offsets.extend_from_slice(&offset.to_be_bytes());
        } else {
            offsets.extend_from_slice(&(offset as u32).to_be_bytes());
        }
    }
    let one_run = [1u32, 1, 2, 1].map(u32::to_be_bytes).concat();
    bx(
        b"stbl",
        &[
            full(b"stsd", 0, &[0; 4]),
            full(b"stsc", 0, &one_run),
            full(b"stsz", 0, &stsz),
            full(if spec.wide { b"co64" } else { b"stco" }, 0, &offsets),
        ]
        .concat(),
    )
}

fn text_item(kind: [u8; 4], text: &str) -> Vec<u8> {
    let data = [&[0, 0, 0, 1, 0, 0, 0, 0][..], text.as_bytes()].concat();
    bx(&kind, &bx(b"data", &data))
}

fn tags(kind: Tags) -> Vec<u8> {
    let mak = [0xA9, b'm', b'a', b'k'];
    let model = [0xA9, b'm', b'o', b'd'];
    let quicktime = |kind: [u8; 4], text: &str| {
        let head = [(text.len() as u16).to_be_bytes(), [0x15, 0xC7]].concat();
        bx(&kind, &[&head[..], text.as_bytes()].concat())
    };
    match kind {
        Tags::None => Vec::new(),
        Tags::QuickTime => bx(
            b"udta",
            &[quicktime(mak, "Acme"), quicktime(model, "Cam 9")].concat(),
        ),
        Tags::Itunes => {
            let list = [text_item(mak, "Acme"), text_item(model, "Cam 9")].concat();
            let meta = [hdlr(b"mdir"), bx(b"ilst", &list)].concat();
            bx(b"udta", &full(b"meta", 0, &meta))
        }
        Tags::Keys => {
            let names = [
                "com.apple.quicktime.software",
                "com.apple.quicktime.model",
                "com.apple.quicktime.make",
            ];
            let mut keys = (names.len() as u32).to_be_bytes().to_vec();
            for name in names {
                keys.extend_from_slice(&bx(b"mdta", name.as_bytes()));
            }
            let list = [
                text_item(1u32.to_be_bytes(), "17.1"),
                text_item(2u32.to_be_bytes(), "Cam 9"),
                text_item(3u32.to_be_bytes(), "Acme"),
            ]
            .concat();
            // QuickTime style: no version in front of the boxes.
            bx(
                b"meta",
                &[hdlr(b"mdta"), full(b"keys", 0, &keys), bx(b"ilst", &list)].concat(),
            )
        }
    }
}

fn moov(spec: &Spec, base: u64) -> Vec<u8> {
    let sound = bx(
        b"trak",
        &[tkhd(spec.wide, 0, 0), bx(b"mdia", &hdlr(b"soun"))].concat(),
    );
    let table = if spec.fragmented {
        let empty = |kind: &[u8; 4]| full(kind, 0, &[0; 8]);
        bx(
            b"stbl",
            &[empty(b"stsc"), empty(b"stsz"), empty(b"stco")].concat(),
        )
    } else {
        stbl(spec, base)
    };
    let video = bx(
        b"trak",
        &[
            tkhd(spec.wide, spec.width, spec.height),
            bx(b"mdia", &[hdlr(b"vide"), bx(b"minf", &table)].concat()),
        ]
        .concat(),
    );
    let mut body = [mvhd(spec), sound, video].concat();
    if spec.fragmented {
        body.extend_from_slice(&bx(b"mvex", &full(b"trex", 0, &[0; 20])));
    }
    body.extend_from_slice(&tags(spec.tags));
    bx(b"moov", &body)
}

fn payload(spec: &Spec) -> Vec<u8> {
    noise((spec.chunks * spec.chunk_len) as usize, 99)
}

/// `ftyp`, `mdat`, `moov`: how cameras write.
fn moov_last(spec: &Spec) -> Vec<u8> {
    let head = ftyp(spec.brand);
    let base = head.len() as u64 + 8;
    [head, bx(b"mdat", &payload(spec)), moov(spec, base)].concat()
}

/// As [`moov_last`], with a 64-bit `mdat` size.
fn moov_last_64(spec: &Spec) -> Vec<u8> {
    let head = ftyp(spec.brand);
    let base = head.len() as u64 + 16;
    [head, bx64(b"mdat", &payload(spec)), moov(spec, base)].concat()
}

/// `ftyp`, `moov`, `mdat`: prepared for streaming.
fn moov_first(spec: &Spec) -> Vec<u8> {
    let head = ftyp(spec.brand);
    let base = (head.len() + moov(spec, 0).len() + 8) as u64;
    [head, moov(spec, base), bx(b"mdat", &payload(spec))].concat()
}

/// `ftyp`, a short `moov`, then `moof`/`mdat` pairs and an `mfra`.
fn fragmented() -> Vec<u8> {
    let spec = Spec {
        fragmented: true,
        duration: 0,
        ..SPEC
    };
    let mut out = [ftyp(b"iso5"), moov(&spec, 0)].concat();
    for number in 1u32..=3 {
        let moof = bx(b"moof", &full(b"mfhd", 0, &number.to_be_bytes()));
        out.extend_from_slice(&moof);
        out.extend_from_slice(&bx(b"mdat", &noise(300, u64::from(number))));
    }
    out.extend_from_slice(&bx(b"mfra", &full(b"mfro", 0, &[0, 0, 0, 24])));
    out
}

/// Where the `mdat` of a [`moov_last`] file ends.
fn mdat_end(spec: &Spec) -> usize {
    ftyp(spec.brand).len() + 8 + payload(spec).len()
}

// ---- Whole files -----------------------------------------------------------

#[test]
fn whole_files_measure_to_their_exact_length() {
    let wide = Spec { wide: true, ..SPEC };
    let files = [
        moov_last(&SPEC),
        moov_first(&SPEC),
        moov_last_64(&SPEC),
        moov_last(&wide),
        moov_first(&wide),
        moov_last_64(&wide),
        fragmented(),
    ];
    for (number, file) in files.iter().enumerate() {
        assert_eq!(measure(file), complete(file), "file {number} alone");
        for seed in 1..=8 {
            let followed = [&file[..], &noise(3000, seed)].concat();
            assert_eq!(measure(&followed), complete(file), "file {number} + noise");
        }
        for next in &files {
            let followed = [&file[..], &next[..]].concat();
            assert_eq!(measure(&followed), complete(file), "file {number} + file");
        }
        let zeros = [&file[..], &[0u8; 512]].concat();
        assert_eq!(measure(&zeros), complete(file), "file {number} + zeros");
    }
}

#[test]
fn a_file_is_found_at_any_start() {
    let file = moov_last(&SPEC);
    let disk = [&noise(1536, 3)[..], &file, &noise(700, 4)].concat();
    let source = MemSource::new(disk);
    assert_eq!(mp4().measure(&source, 1536, u64::MAX), complete(&file));
    assert_eq!(
        mp4().measure(&source, 1536, file.len() as u64),
        complete(&file)
    );
}

#[test]
fn quicktime_without_ftyp_is_measured() {
    let spec = Spec {
        tags: Tags::QuickTime,
        ..SPEC
    };
    let file = [
        bx(b"wide", &[]),
        bx(b"mdat", &payload(&spec)),
        moov(&spec, 16),
    ]
    .concat();
    assert_eq!(measure(&file), complete(&file));
    assert_eq!(
        measure(&[&file[..], &noise(999, 5)].concat()),
        complete(&file)
    );
    // The next file has no `ftyp` either: its `wide` and `mdat` are not ours.
    assert_eq!(measure(&[&file[..], &file].concat()), complete(&file));
    let camera = moov_last(&SPEC);
    assert_eq!(measure(&[&camera[..], &file].concat()), complete(&camera));
    // `moov` first, still without `ftyp`.
    let base = moov(&spec, 0).len() as u64 + 8;
    let moov_start = [moov(&spec, base), bx(b"mdat", &payload(&spec))].concat();
    assert_eq!(measure(&moov_start), complete(&moov_start));
    // Without `ftyp` and without `moov` there is too little to go by.
    let no_index = [bx(b"wide", &[]), bx(b"mdat", &payload(&spec))].concat();
    assert_eq!(measure(&no_index), Measure::NoMatch);
    assert_eq!(measure(&no_index[..200]), Measure::NoMatch);
}

#[test]
fn padding_and_side_boxes_belong_to_the_file() {
    let head = ftyp(b"mp42");
    let free = bx(b"free", &[0; 24]);
    let base = (head.len() + free.len() + 8) as u64;
    let file = [
        head,
        free,
        bx(b"mdat", &payload(&SPEC)),
        moov(&SPEC, base),
        bx(b"uuid", &[9; 40]),
        bx(b"skip", &[0; 12]),
    ]
    .concat();
    assert_eq!(measure(&file), complete(&file));
    assert_eq!(
        measure(&[&file[..], &noise(64, 6)].concat()),
        complete(&file)
    );
}

#[test]
fn heic_pictures_are_measured() {
    let meta = full(b"meta", 0, &hdlr(b"pict"));
    let file = [ftyp(b"heic"), meta.clone(), bx(b"mdat", &noise(500, 7))].concat();
    assert_eq!(measure(&file), complete(&file));
    assert_eq!(
        measure(&[&file[..], &noise(500, 8)].concat()),
        complete(&file)
    );
    // In a video file, `meta` is no index.
    let video = [ftyp(b"isom"), meta, bx(b"mdat", &noise(500, 7))].concat();
    assert_eq!(measure(&video), truncated(video.len()));
}

#[test]
fn an_mdat_without_a_size_ends_where_the_index_says() {
    let mut file = moov_first(&SPEC);
    let mdat = file.len() - payload(&SPEC).len() - 8;
    file[mdat..mdat + 4].copy_from_slice(&[0; 4]);
    assert_eq!(measure(&file), complete(&file));
    assert_eq!(
        measure(&[&file[..], &noise(800, 9)].concat()),
        complete(&file)
    );
    // Cut short: the index points past what is there.
    assert_eq!(
        measure(&file[..file.len() - 100]),
        truncated(file.len() - 100)
    );
    // No index at all: nothing says where it ends.
    let open = [ftyp(b"isom"), bx(b"mdat", &[]), noise(800, 10)].concat();
    let mut open = open;
    let at = ftyp(b"isom").len();
    open[at..at + 4].copy_from_slice(&[0; 4]);
    assert_eq!(measure(&open), truncated(open.len()));
}

// ---- Damaged files ---------------------------------------------------------

#[test]
fn cut_inside_mdat_is_truncated_at_the_available_bytes() {
    let last = moov_last(&SPEC);
    let cut = mdat_end(&SPEC) - 700;
    assert_eq!(measure(&last[..cut]), truncated(cut));
    let wide = moov_last_64(&SPEC);
    assert_eq!(measure(&wide[..cut]), truncated(cut));
    let first = moov_first(&SPEC);
    assert_eq!(
        measure(&first[..first.len() - 700]),
        truncated(first.len() - 700)
    );
    // The same through a limit instead of the end of the source.
    let source = MemSource::new(last.clone());
    assert_eq!(mp4().measure(&source, 0, cut as u64), truncated(cut));
    // A fragmented file cut inside its last fragment.
    let fragments = fragmented();
    let cut = fragments.len() - 100;
    assert_eq!(measure(&fragments[..cut]), truncated(cut));
}

#[test]
fn missing_moov_is_truncated_at_the_end_of_mdat() {
    let file = moov_last(&SPEC);
    let end = mdat_end(&SPEC);
    // The data ends right before `moov`.
    assert_eq!(measure(&file[..end]), truncated(end));
    // Something else lies where `moov` should be.
    for seed in 1..=8 {
        let lost = [&file[..end], &noise(4000, seed)].concat();
        assert_eq!(measure(&lost), truncated(end));
    }
    assert_eq!(
        measure(&[&file[..end], &[0u8; 4096]].concat()),
        truncated(end)
    );
    // Another file starts there.
    assert_eq!(measure(&[&file[..end], &file].concat()), truncated(end));
}

#[test]
fn cut_inside_moov_is_truncated() {
    let file = moov_last(&SPEC);
    let cut = file.len() - 50;
    assert_eq!(measure(&file[..cut]), truncated(cut));
    let first = moov_first(&SPEC);
    let cut = ftyp(b"isom").len() + 60;
    assert_eq!(measure(&first[..cut]), truncated(cut));
}

#[test]
fn moov_without_its_mdat_is_truncated() {
    let first = moov_first(&SPEC);
    let moov_end = first.len() - payload(&SPEC).len() - 8;
    let lost = [&first[..moov_end], &noise(2000, 11)].concat();
    assert_eq!(measure(&lost), truncated(moov_end));
}

#[test]
fn no_proper_prefix_is_complete() {
    for file in [moov_last(&SPEC), moov_first(&SPEC), moov_last_64(&SPEC)] {
        for cut in 0..file.len() {
            let result = measure(&file[..cut]);
            assert!(
                !matches!(result, Measure::Complete { .. }),
                "cut at {cut} of {}: {result:?}",
                file.len()
            );
            if let Measure::Truncated { valid } = result {
                assert!(valid <= cut as u64);
            }
        }
    }
}

#[test]
fn media_beyond_the_end_is_truncated() {
    // The index points 1000 bytes further than the file is long.
    let head = ftyp(b"isom");
    let base = head.len() as u64 + 8 + 1000;
    let file = [head, bx(b"mdat", &payload(&SPEC)), moov(&SPEC, base)].concat();
    assert_eq!(measure(&file), truncated(file.len()));
    let wide = Spec { wide: true, ..SPEC };
    let head = ftyp(b"isom");
    let file = [
        head,
        bx(b"mdat", &payload(&wide)),
        moov(&wide, u64::MAX - 5000),
    ]
    .concat();
    assert_eq!(measure(&file), truncated(file.len()));
}

#[test]
fn a_damaged_moov_is_not_taken_as_one() {
    let file = moov_last(&SPEC);
    let end = mdat_end(&SPEC);
    let mut damaged = file.clone();
    let moov_len = file.len() - end;
    damaged[end + 8..].copy_from_slice(&noise(moov_len - 8, 12));
    assert_eq!(measure(&damaged), truncated(end));
}

// ---- Not this format -------------------------------------------------------

#[test]
fn noise_behind_a_signature_is_no_match() {
    for kind in [b"ftyp", b"moov", b"mdat", b"wide", b"free", b"skip"] {
        for seed in 1..=50 {
            let mut data = noise(4096, seed);
            data[4..8].copy_from_slice(kind);
            assert_eq!(measure(&data), Measure::NoMatch, "{kind:?} seed {seed}");
            // A sound size in front of noise is no better.
            data[..4].copy_from_slice(&24u32.to_be_bytes());
            assert_eq!(measure(&data), Measure::NoMatch, "{kind:?} seed {seed}");
        }
    }
}

#[test]
fn ftyp_alone_or_with_padding_is_no_match() {
    let head = ftyp(b"isom");
    assert_eq!(measure(&head), Measure::NoMatch);
    assert_eq!(
        measure(&[&head[..], &bx(b"free", &[0; 100])].concat()),
        Measure::NoMatch
    );
    assert_eq!(
        measure(&[&head[..], &noise(500, 13)].concat()),
        Measure::NoMatch
    );
    assert_eq!(measure(&[&head[..], &head].concat()), Measure::NoMatch);
}

#[test]
fn an_implausible_ftyp_is_no_match() {
    let rest = [bx(b"mdat", &[1; 64]), moov(&SPEC, 0)].concat();
    let huge = bx(b"ftyp", &[b'i'; 5000]);
    assert_eq!(measure(&[&huge[..], &rest].concat()), Measure::NoMatch);
    let tiny = bx(b"ftyp", b"isom");
    assert_eq!(measure(&[&tiny[..], &rest].concat()), Measure::NoMatch);
    let wide = bx64(b"ftyp", &[b'i'; 5000]);
    assert_eq!(measure(&[&wide[..], &rest].concat()), Measure::NoMatch);
}

#[test]
fn other_data_and_empty_sources_are_no_match() {
    assert_eq!(measure(&[]), Measure::NoMatch);
    assert_eq!(measure(&[0; 7]), Measure::NoMatch);
    assert_eq!(measure(&[0; 4096]), Measure::NoMatch);
    assert_eq!(measure(&bx(b"abcd", &[0; 100])), Measure::NoMatch);
    let source = MemSource::new(moov_last(&SPEC));
    assert_eq!(mp4().measure(&source, 0, 0), Measure::NoMatch);
    assert_eq!(mp4().measure(&source, 1 << 40, u64::MAX), Measure::NoMatch);
    assert_eq!(mp4().measure(&source, u64::MAX, u64::MAX), Measure::NoMatch);
}

// ---- Reads stay where they belong ------------------------------------------

/// A source that notes every read.
struct Logged {
    data: Vec<u8>,
    reads: Mutex<Vec<(u64, u64)>>,
}

impl ReadAt for Logged {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> ajian_io::Result<usize> {
        let start = (offset as usize).min(self.data.len());
        let n = buf.len().min(self.data.len() - start);
        buf[..n].copy_from_slice(&self.data[start..start + n]);
        self.reads
            .lock()
            .unwrap()
            .push((offset, offset + buf.len() as u64));
        Ok(n)
    }

    fn size(&self) -> u64 {
        self.data.len() as u64
    }
}

#[test]
fn nothing_is_read_past_the_limit_or_inside_mdat() {
    let spec = Spec {
        tags: Tags::Keys,
        ..SPEC
    };
    let file = moov_last(&spec);
    let start = 512u64;
    let source = Logged {
        data: [&noise(512, 14)[..], &file, &file].concat(),
        reads: Mutex::new(Vec::new()),
    };
    let media = (
        start + ftyp(b"isom").len() as u64 + 8,
        start + mdat_end(&spec) as u64,
    );
    for limit in [
        0,
        7,
        20,
        40,
        mdat_end(&spec) as u64 + 30,
        file.len() as u64,
        file.len() as u64 + 20,
    ] {
        source.reads.lock().unwrap().clear();
        let result = mp4().measure(&source, start, limit);
        let _ = mp4().metadata(&source, start, limit);
        match result {
            Measure::Complete { len } => assert!(len <= limit),
            Measure::Truncated { valid } => assert!(valid <= limit),
            Measure::NoMatch => {}
        }
        for &(from, to) in source.reads.lock().unwrap().iter() {
            assert!(from >= start && to <= start + limit, "limit {limit}");
            assert!(to <= media.0 || from >= media.1, "read inside mdat");
        }
    }
    assert_eq!(
        mp4().measure(&source, start, file.len() as u64 + 20),
        complete(&file)
    );
}

// ---- Metadata --------------------------------------------------------------

#[test]
fn metadata_from_the_movie_and_track_headers() {
    let expected = Metadata {
        taken: Some(Stamp {
            seconds: TAKEN,
            millis: None,
            offset: None,
            day_only: false,
        }),
        duration_ms: Some(2500),
        width: Some(1920),
        height: Some(1080),
        ..Metadata::default()
    };
    assert_eq!(metadata(&moov_last(&SPEC)), expected);
    assert_eq!(metadata(&moov_first(&SPEC)), expected);
    assert_eq!(metadata(&moov_last_64(&SPEC)), expected);
}

#[test]
fn metadata_from_version_1_headers() {
    let spec = Spec {
        wide: true,
        timescale: 90_000,
        duration: 90_000 * 7200,
        width: 3840,
        height: 2160,
        ..SPEC
    };
    let found = metadata(&moov_last(&spec));
    assert_eq!(
        found.taken.map(|t| (t.seconds, t.offset)),
        Some((TAKEN, None))
    );
    assert_eq!(found.duration_ms, Some(7_200_000));
    assert_eq!((found.width, found.height), (Some(3840), Some(2160)));
}

#[test]
fn unknown_times_and_durations_stay_unknown() {
    let unknown = |spec: Spec| metadata(&moov_last(&spec));
    assert_eq!(unknown(Spec { created: 0, ..SPEC }).taken, None);
    // A writer that counted from 1970 instead of 1904.
    let unix = Spec {
        created: 1_000_000,
        ..SPEC
    };
    assert_eq!(unknown(unix).taken, None);
    let no_scale = Spec {
        timescale: 0,
        ..SPEC
    };
    assert_eq!(unknown(no_scale).duration_ms, None);
    for wide in [false, true] {
        let endless = Spec {
            wide,
            duration: u64::MAX,
            ..SPEC
        };
        assert_eq!(unknown(endless).duration_ms, None);
        let far = Spec {
            wide,
            created: u64::MAX,
            ..SPEC
        };
        // Version 0 keeps 32 bits, which is the year 2040; version 1 keeps
        // a time no clock can show. Neither is believed.
        assert_eq!(unknown(far).taken, None);
    }
    assert_eq!(metadata(&fragmented()).duration_ms, None);
    assert_eq!(metadata(&fragmented()).width, Some(1920));
}

#[test]
fn device_from_every_place_it_is_written() {
    for tags in [Tags::QuickTime, Tags::Keys, Tags::Itunes] {
        let spec = Spec { tags, ..SPEC };
        for file in [moov_last(&spec), moov_first(&spec)] {
            assert_eq!(measure(&file), complete(&file));
            let found = metadata(&file);
            assert_eq!(found.device.as_deref(), Some("Acme Cam 9"));
            assert_eq!(
                found.taken.map(|t| (t.seconds, t.offset)),
                Some((TAKEN, None))
            );
        }
    }
    assert_eq!(metadata(&moov_last(&SPEC)).device, None);
}

#[test]
fn metadata_of_damaged_files_is_empty_or_partial() {
    let file = moov_last(&SPEC);
    assert_eq!(metadata(&file[..mdat_end(&SPEC)]), Metadata::default());
    assert_eq!(metadata(&noise(4096, 15)), Metadata::default());
    assert_eq!(metadata(&[]), Metadata::default());
    // Cut inside `moov`: a `moov` that is not whole is not read.
    assert_eq!(metadata(&file[..file.len() - 20]), Metadata::default());
}

// ---- Hostile input ---------------------------------------------------------

/// Runs both entry points and checks they answer soon and within bounds.
fn survives(data: Vec<u8>) -> Measure {
    let len = data.len() as u64;
    let source = MemSource::new(data);
    let started = Instant::now();
    let result = mp4().measure(&source, 0, u64::MAX);
    let _ = mp4().metadata(&source, 0, len);
    assert!(started.elapsed() < Duration::from_secs(10), "too slow");
    match result {
        Measure::Complete { len: found } => assert!(found <= len),
        Measure::Truncated { valid } => assert!(valid <= len),
        Measure::NoMatch => {}
    }
    result
}

#[test]
fn bad_box_sizes() {
    let head = ftyp(b"isom");
    for size in [0u32, 1, 2, 7] {
        for kind in [b"moov", b"mdat", b"free", b"uuid", b"moof"] {
            let mut second = size.to_be_bytes().to_vec();
            second.extend_from_slice(kind);
            let result = survives([&head[..], &second].concat());
            let open = size == 0 && kind == b"mdat";
            assert_eq!(result == Measure::NoMatch, !open, "{size} {kind:?}");
            survives([&head[..], &second, &noise(64, 16)].concat());
            survives(second);
        }
    }
    // 64-bit sizes: smaller than the header, and larger than anything.
    for large in [0u64, 15, u64::MAX, u64::MAX - 8, 1 << 63] {
        let mut second = 1u32.to_be_bytes().to_vec();
        second.extend_from_slice(b"mdat");
        second.extend_from_slice(&large.to_be_bytes());
        second.extend_from_slice(&[0; 32]);
        let data = [&head[..], &second].concat();
        let all = data.len();
        let expected = if large < 16 {
            Measure::NoMatch
        } else {
            truncated(all)
        };
        assert_eq!(survives(data), expected, "largesize {large}");
    }
}

#[test]
fn a_flood_of_tiny_boxes() {
    let mut data = ftyp(b"isom");
    for _ in 0..300_000 {
        data.extend_from_slice(&bx(b"free", &[]));
    }
    assert_eq!(survives(data.clone()), Measure::NoMatch);
    // The same inside `moov`: only so many are looked at.
    let inner = [&data[ftyp(b"isom").len()..], &mvhd(&SPEC)[..]].concat();
    let file = [ftyp(b"isom"), bx(b"moov", &inner), bx(b"mdat", &[0; 16])].concat();
    survives(file);
}

#[test]
fn deep_nesting() {
    for kind in [
        b"moov", b"trak", b"mdia", b"minf", b"stbl", b"udta", b"meta",
    ] {
        let mut nest = mvhd(&SPEC);
        for _ in 0..2000 {
            nest = bx(kind, &nest);
        }
        let file = [
            ftyp(b"isom"),
            bx(b"moov", &nest),
            bx(b"mdat", &[0; 16]),
            noise(100, 17),
        ]
        .concat();
        survives(file);
    }
}

#[test]
fn huge_entry_counts() {
    let max = u32::MAX.to_be_bytes();
    let lying = |kind: &[u8; 4]| full(kind, 0, &[&max[..], &max, &max, &[0; 64]].concat());
    let table = bx(
        b"stbl",
        &[
            lying(b"stsc"),
            lying(b"stsz"),
            lying(b"stco"),
            lying(b"co64"),
        ]
        .concat(),
    );
    let trak = bx(
        b"trak",
        &[
            tkhd(false, 640, 480),
            bx(b"mdia", &[hdlr(b"vide"), bx(b"minf", &table)].concat()),
        ]
        .concat(),
    );
    let meta = bx(
        b"meta",
        &[hdlr(b"mdta"), lying(b"keys"), bx(b"ilst", &lying(b"data"))].concat(),
    );
    let body = [mvhd(&SPEC), trak, meta.clone(), bx(b"udta", &meta)].concat();
    let file = [ftyp(b"isom"), bx(b"mdat", &[0; 256]), bx(b"moov", &body)].concat();
    // The tables cannot be believed, so they say nothing about the media.
    assert_eq!(survives(file.clone()), complete(&file));
    assert_eq!(metadata(&file).width, Some(640));
}

#[test]
fn a_sample_table_with_more_samples_than_are_added_up() {
    // One chunk of 5000 samples: only the last 1024 sizes are read.
    let mut stsz = vec![0u8; 4];
    stsz.extend_from_slice(&5000u32.to_be_bytes());
    stsz.extend_from_slice(&[0, 0, 0, 1].repeat(5000));
    let head = ftyp(b"isom");
    let base = head.len() as u32 + 8;
    let table = bx(
        b"stbl",
        &[
            full(
                b"stsc",
                0,
                &[1u32, 1, 5000, 1].map(u32::to_be_bytes).concat(),
            ),
            full(b"stsz", 0, &stsz),
            full(b"stco", 0, &[1u32, base].map(u32::to_be_bytes).concat()),
        ]
        .concat(),
    );
    let trak = bx(b"trak", &bx(b"mdia", &bx(b"minf", &table)));
    let body = [mvhd(&SPEC), trak].concat();
    let file = [head, bx(b"mdat", &[0; 5000]), bx(b"moov", &body)].concat();
    assert_eq!(survives(file.clone()), complete(&file));
}

#[test]
fn every_single_byte_changed() {
    let spec = Spec {
        tags: Tags::Keys,
        chunks: 2,
        chunk_len: 16,
        ..SPEC
    };
    let started = Instant::now();
    for file in [moov_last(&spec), moov_first(&spec), fragmented()] {
        let len = file.len() as u64;
        for at in 0..file.len() {
            for value in [0x00, 0x01, 0x07, 0x7F, 0x80, 0xFF] {
                let mut changed = file.clone();
                changed[at] = value;
                let source = MemSource::new(changed);
                match mp4().measure(&source, 0, u64::MAX) {
                    Measure::Complete { len: found } => assert!(found <= len),
                    Measure::Truncated { valid } => assert!(valid <= len),
                    Measure::NoMatch => {}
                }
                let _ = mp4().metadata(&source, 0, len);
            }
        }
    }
    assert!(started.elapsed() < Duration::from_secs(60), "too slow");
}

#[test]
fn hostile_text_is_cleaned_and_capped() {
    let mak = [0xA9, b'm', b'a', b'k'];
    let long = [&[0xFF, 0xFF, 0, 0][..], &[b'A'; 1000]].concat();
    let body = [mvhd(&SPEC), bx(b"udta", &bx(&mak, &long))].concat();
    let file = [ftyp(b"qt  "), bx(b"mdat", &[0; 16]), bx(b"moov", &body)].concat();
    let device = metadata(&file).device.unwrap();
    assert_eq!(device, "A".repeat(128));
    let odd = [&[0, 9, 0, 0][..], b"\0A\x01c\xFFme\n\0"].concat();
    let body = [mvhd(&SPEC), bx(b"udta", &bx(&mak, &odd))].concat();
    let file = [ftyp(b"qt  "), bx(b"mdat", &[0; 16]), bx(b"moov", &body)].concat();
    assert_eq!(metadata(&file).device.as_deref(), Some("Acme"));
}

fn identify(data: &[u8]) -> (&'static str, Kind) {
    let source = MemSource::new(data.to_vec());
    mp4().identify(&source, 0, data.len() as u64)
}

#[test]
fn the_major_brand_says_what_the_file_is() {
    for (brand, expected) in [
        (b"isom", ("mp4", Kind::Video)),
        (b"qt  ", ("mov", Kind::Video)),
        (b"M4A ", ("m4a", Kind::Audio)),
        (b"heic", ("heic", Kind::Photo)),
        (b"3gp4", ("3gp", Kind::Video)),
    ] {
        let file = moov_last(&Spec { brand, ..SPEC });
        assert_eq!(identify(&file), expected, "{brand:?}");
    }
}

#[test]
fn quicktime_without_ftyp_is_a_mov() {
    let file = [bx(b"wide", b""), bx(b"mdat", &noise(64, 3))].concat();
    assert_eq!(identify(&file), ("mov", Kind::Video));
    assert_eq!(identify(&file[..8]), ("mov", Kind::Video));
}
