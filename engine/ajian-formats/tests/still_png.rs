//! PNG: files built here, whole, cut, damaged and hostile.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

mod still_util;

use ajian_formats::Measure;
use still_util::{assert_cut, assert_exact, measure, metadata, random};

const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// CRC-32 the slow way, one bit at a time.
fn crc32(data: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = (data.len() as u32).to_be_bytes().to_vec();
    out.extend(kind);
    out.extend(data);
    out.extend(crc32(&[&kind[..], data].concat()).to_be_bytes());
    out
}

fn header(width: u32, height: u32, depth: u8, color: u8) -> Vec<u8> {
    let mut data = width.to_be_bytes().to_vec();
    data.extend(height.to_be_bytes());
    data.extend([depth, color, 0, 0, 0]);
    chunk(b"IHDR", &data)
}

/// A picture with a text chunk and two data chunks of `data_len` bytes.
fn picture(width: u32, height: u32, data_len: usize) -> Vec<u8> {
    [
        SIGNATURE,
        &header(width, height, 8, 6),
        &chunk(b"tEXt", b"Comment\0made for a test"),
        &chunk(b"IDAT", &random(1, data_len)),
        &chunk(b"IDAT", &random(2, data_len)),
        &chunk(b"IEND", b""),
    ]
    .concat()
}

/// Where the chunks of `file` start.
fn chunk_starts(file: &[u8]) -> Vec<usize> {
    let mut starts = Vec::new();
    let mut pos = 8;
    while pos < file.len() {
        starts.push(pos);
        pos += 12 + u32::from_be_bytes(file[pos..pos + 4].try_into().unwrap()) as usize;
    }
    starts
}

#[test]
fn has_a_signature() {
    let signatures = still_util::format("png").signatures();
    assert_eq!(signatures.len(), 1);
    assert_eq!((signatures[0].offset, signatures[0].bytes), (0, SIGNATURE));
}

#[test]
fn complete_with_its_exact_length() {
    assert_exact("png", &picture(640, 480, 2000));
    assert_exact("png", &picture(1, 1, 0));
}

#[test]
fn chunks_longer_than_the_read_buffer() {
    assert_exact("png", &picture(4000, 3000, 200_000));
}

#[test]
fn cut_is_truncated_at_the_start_of_the_chunk() {
    let file = picture(640, 480, 2000);
    let starts = chunk_starts(&file);
    assert_eq!(starts.len(), 5);
    for (i, start) in starts.iter().enumerate().skip(1) {
        let end = starts.get(i + 1).copied().unwrap_or(file.len());
        let cuts = [*start, start + 1, start + 8, (start + end) / 2, end - 1];
        for valid in assert_cut("png", &file, &cuts) {
            assert_eq!(valid, *start as u64);
        }
    }
}

#[test]
fn cut_inside_the_header_is_no_match() {
    let file = picture(640, 480, 2000);
    for cut in [0, 4, 8, 20, 32] {
        assert_eq!(
            measure("png", &file[..cut]),
            Measure::NoMatch,
            "cut at {cut}"
        );
    }
}

#[test]
fn a_changed_byte_is_truncated_at_its_chunk() {
    let file = picture(640, 480, 2000);
    let starts = chunk_starts(&file);
    // In the data, in the type, in the CRC, in the length.
    for (chunk, offset) in [(1, 12), (2, 500), (2, 5), (3, 2011), (3, 3), (4, 9)] {
        let mut damaged = file.clone();
        damaged[starts[chunk] + offset] ^= 0x20;
        let expected = Measure::Truncated {
            valid: starts[chunk] as u64,
        };
        assert_eq!(
            measure("png", &damaged),
            expected,
            "chunk {chunk} byte {offset}"
        );
    }
}

#[test]
fn other_data_where_a_chunk_should_start_is_truncated_there() {
    let file = picture(640, 480, 2000);
    let starts = chunk_starts(&file);
    let fragment = [&file[..starts[3]], &random(5, 9000)].concat();
    assert_eq!(
        measure("png", &fragment),
        Measure::Truncated {
            valid: starts[3] as u64
        }
    );
}

#[test]
fn the_signature_alone_is_no_match() {
    for seed in 0..200 {
        let data = [SIGNATURE, &random(seed, 4000)].concat();
        assert_eq!(measure("png", &data), Measure::NoMatch, "seed {seed}");
    }
    assert_eq!(measure("png", SIGNATURE), Measure::NoMatch);
    assert_eq!(measure("png", b""), Measure::NoMatch);
    assert_eq!(measure("png", b"\x89PNG\r\n\x1a\r"), Measure::NoMatch);
}

#[test]
fn a_bad_header_chunk_is_no_match() {
    let rest = [chunk(b"IDAT", b"data"), chunk(b"IEND", b"")].concat();
    let with = |header: Vec<u8>| measure("png", &[SIGNATURE, &header, &rest].concat());
    assert!(matches!(with(header(1, 1, 8, 6)), Measure::Complete { .. }));
    assert_eq!(with(header(0, 1, 8, 6)), Measure::NoMatch);
    assert_eq!(with(header(1, 0, 8, 6)), Measure::NoMatch);
    assert_eq!(with(header(0x8000_0000, 1, 8, 6)), Measure::NoMatch);
    assert_eq!(with(header(1, 1, 3, 6)), Measure::NoMatch);
    assert_eq!(with(header(1, 1, 16, 3)), Measure::NoMatch);
    assert_eq!(with(header(1, 1, 8, 5)), Measure::NoMatch);
    // Right values, wrong CRC; and a first chunk that is not IHDR.
    let mut wrong_crc = header(1, 1, 8, 6);
    *wrong_crc.last_mut().unwrap() ^= 1;
    assert_eq!(with(wrong_crc), Measure::NoMatch);
    assert_eq!(with(chunk(b"IDAT", &[0; 13])), Measure::NoMatch);
    assert_eq!(
        with(chunk(b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0])),
        Measure::NoMatch
    );
}

#[test]
fn chunks_out_of_place_are_truncated() {
    let start = (SIGNATURE.len() + header(1, 1, 8, 6).len()) as u64;
    let with = |chunks: &[Vec<u8>]| {
        measure(
            "png",
            &[SIGNATURE, &header(1, 1, 8, 6), &chunks.concat()].concat(),
        )
    };
    // The end without any picture data.
    assert_eq!(
        with(&[chunk(b"IEND", b"")]),
        Measure::Truncated { valid: start }
    );
    // A second header.
    let again = [
        header(1, 1, 8, 6),
        chunk(b"IDAT", b"x"),
        chunk(b"IEND", b""),
    ];
    assert_eq!(with(&again), Measure::Truncated { valid: start });
    // An end chunk that carries data.
    let idat = chunk(b"IDAT", b"x");
    let fat_end = [idat.clone(), chunk(b"IEND", b"x")];
    assert_eq!(
        with(&fat_end),
        Measure::Truncated {
            valid: start + idat.len() as u64
        }
    );
}

#[test]
fn hostile_lengths_end_quickly() {
    let start = (SIGNATURE.len() + header(1, 1, 8, 6).len()) as u64;
    for len in [0x7FFF_FFFFu32, 0x8000_0000, u32::MAX, 1 << 30] {
        let mut data = [SIGNATURE, &header(1, 1, 8, 6)].concat();
        data.extend(len.to_be_bytes());
        data.extend(b"IDAT");
        data.extend(random(3, 100_000));
        assert_eq!(
            measure("png", &data),
            Measure::Truncated { valid: start },
            "{len:#x}"
        );
    }
    // A million empty chunks with good CRCs and no end.
    let empties = chunk(b"tEXt", b"").repeat(1 << 20);
    let data = [SIGNATURE, &header(1, 1, 8, 6), &empties].concat();
    let valid = data.len() as u64;
    assert_eq!(measure("png", &data), Measure::Truncated { valid });
}

#[test]
fn metadata_is_the_size() {
    let meta = metadata("png", &picture(640, 480, 100));
    assert_eq!((meta.width, meta.height), (Some(640), Some(480)));
    assert_eq!(meta.device, None);
    // Only the header is needed.
    let meta = metadata("png", &picture(7, 9, 100)[..40]);
    assert_eq!((meta.width, meta.height), (Some(7), Some(9)));
    assert_eq!(
        metadata("png", b"not a png at all, just some text"),
        Default::default()
    );
    assert_eq!(
        metadata("png", &[SIGNATURE, &header(0, 5, 8, 6)].concat()),
        Default::default()
    );
    assert_eq!(metadata("png", SIGNATURE), Default::default());
}
