//! JPEG: files built here, whole, cut, damaged and hostile.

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

fn segment(marker: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![0xFF, marker];
    out.extend(((payload.len() + 2) as u16).to_be_bytes());
    out.extend(payload);
    out
}

/// Entropy-coded data: random bytes with every FF stuffed, and a restart
/// marker after every `restart_every` bytes when that is not zero.
fn entropy(seed: u64, len: usize, restart_every: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut restart = 0u8;
    for (i, byte) in random(seed, len).into_iter().enumerate() {
        if restart_every > 0 && i > 0 && i % restart_every == 0 {
            out.extend([0xFF, 0xD0 + restart]);
            restart = (restart + 1) % 8;
        }
        out.push(byte);
        if byte == 0xFF {
            out.push(0);
        }
    }
    out
}

/// A TIFF block with make, model and the date the photo was taken.
fn tiff(little: bool, make: &str, model: &str, date: &str) -> Vec<u8> {
    let u16b = |n: u16| {
        if little {
            n.to_le_bytes()
        } else {
            n.to_be_bytes()
        }
    };
    let u32b = |n: u32| {
        if little {
            n.to_le_bytes()
        } else {
            n.to_be_bytes()
        }
    };
    let entry = |tag: u16, kind: u16, count: u32, value: u32| {
        [&u16b(tag)[..], &u16b(kind), &u32b(count), &u32b(value)].concat()
    };
    let text = |s: &str| [s.as_bytes(), &[0]].concat();
    let (make, model, date) = (text(make), text(model), text(date));

    // Header, IFD0 with three entries, the two strings, the Exif IFD with
    // one entry, the date.
    let make_at = 8 + 2 + 3 * 12 + 4;
    let model_at = make_at + make.len();
    let exif_at = model_at + model.len();
    let date_at = exif_at + 2 + 12 + 4;

    let mut out = if little {
        b"II*\0".to_vec()
    } else {
        b"MM\0*".to_vec()
    };
    out.extend(u32b(8));
    out.extend(u16b(3));
    // Text of up to four bytes is stored in the entry itself.
    let text_entry = |tag: u16, text: &[u8], at: usize| {
        if text.len() <= 4 {
            let mut inline = [0u8; 4];
            inline[..text.len()].copy_from_slice(text);
            [&u16b(tag)[..], &u16b(2), &u32b(text.len() as u32), &inline].concat()
        } else {
            entry(tag, 2, text.len() as u32, at as u32)
        }
    };
    out.extend(text_entry(0x010F, &make, make_at));
    out.extend(text_entry(0x0110, &model, model_at));
    out.extend(entry(0x8769, 4, 1, exif_at as u32));
    out.extend(u32b(0));
    out.extend(&make);
    out.extend(&model);
    out.extend(u16b(1));
    out.extend(entry(0x9003, 2, date.len() as u32, date_at as u32));
    out.extend(u32b(0));
    out.extend(&date);
    out
}

#[derive(Default)]
struct Picture {
    width: u16,
    height: u16,
    /// The payload of an APP1 segment, after `Exif\0\0`.
    exif: Option<Vec<u8>>,
    /// Bytes between restart markers; zero for none.
    restart_every: usize,
    /// Several scans with tables between them.
    progressive: bool,
    /// How much entropy-coded data each scan has.
    scan_len: usize,
}

const JFIF: &[u8] = b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0";
const SCAN_HEADER: &[u8] = &[3, 1, 0x00, 2, 0x11, 3, 0x11, 0, 63, 0];

fn huffman_table(id: u8) -> Vec<u8> {
    let mut table = vec![id];
    table.extend([0, 1, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    table.extend([3, 4, 5]);
    table
}

impl Picture {
    fn new(width: u16, height: u16) -> Self {
        Self {
            width,
            height,
            scan_len: 3000,
            ..Self::default()
        }
    }

    fn build(&self) -> Vec<u8> {
        let mut out = vec![0xFF, 0xD8];
        out.extend(segment(0xE0, JFIF));
        if let Some(exif) = &self.exif {
            out.extend(segment(0xE1, &[b"Exif\0\0", &exif[..]].concat()));
        }
        out.extend(segment(0xFE, b"made for a test"));
        out.extend(segment(
            0xDB,
            &[&[0u8][..], &[7u8; 64], &[1], &[9u8; 64]].concat(),
        ));
        let mut frame = vec![8];
        frame.extend(self.height.to_be_bytes());
        frame.extend(self.width.to_be_bytes());
        frame.extend([3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]);
        out.extend(segment(if self.progressive { 0xC2 } else { 0xC0 }, &frame));
        out.extend(segment(
            0xC4,
            &[huffman_table(0x00), huffman_table(0x10)].concat(),
        ));
        if self.restart_every > 0 {
            out.extend(segment(0xDD, &[0, 4]));
        }
        let scans = if self.progressive { 4 } else { 1 };
        for scan in 0..scans {
            if scan > 0 {
                out.extend(segment(0xC4, &huffman_table(0x01)));
            }
            out.extend(segment(0xDA, SCAN_HEADER));
            out.extend(entropy(scan + 1, self.scan_len, self.restart_every));
        }
        out.extend([0xFF, 0xD9]);
        out
    }
}

/// Where the first scan's entropy-coded data starts.
fn scan_start(file: &[u8]) -> usize {
    let header = segment(0xDA, SCAN_HEADER);
    file.windows(header.len())
        .position(|w| w == header)
        .unwrap()
        + header.len()
}

#[test]
fn has_a_signature() {
    let signatures = still_util::format("jpg").signatures();
    assert_eq!(signatures.len(), 1);
    assert_eq!(
        (signatures[0].offset, signatures[0].bytes),
        (0, &[0xFF, 0xD8, 0xFF][..])
    );
}

#[test]
fn baseline_is_complete_with_its_exact_length() {
    assert_exact("jpg", &Picture::new(640, 480).build());
}

#[test]
fn a_scan_longer_than_the_read_buffer() {
    let mut picture = Picture::new(4000, 3000);
    picture.scan_len = 300_000;
    assert_exact("jpg", &picture.build());
}

#[test]
fn restart_markers_in_order_are_part_of_the_scan() {
    let mut picture = Picture::new(64, 64);
    picture.restart_every = 100;
    assert_exact("jpg", &picture.build());
}

#[test]
fn progressive_scans_are_followed_to_the_last() {
    let mut picture = Picture::new(64, 64);
    picture.progressive = true;
    picture.restart_every = 500;
    assert_exact("jpg", &picture.build());
}

#[test]
fn a_thumbnail_inside_exif_does_not_end_the_file() {
    let thumbnail = Picture::new(16, 16).build();
    let mut picture = Picture::new(640, 480);
    picture.exif = Some([tiff(true, "Acme", "One", "2024:02:29 12:34:56"), thumbnail].concat());
    let file = picture.build();
    assert_exact("jpg", &file);
    // The size is the picture's, not the thumbnail's.
    let meta = metadata("jpg", &file);
    assert_eq!((meta.width, meta.height), (Some(640), Some(480)));
}

#[test]
fn a_second_picture_after_the_first_is_not_included() {
    let first = Picture::new(640, 480).build();
    let second = Picture::new(320, 240).build();
    let both = [&first[..], &second].concat();
    assert_eq!(
        measure("jpg", &both),
        Measure::Complete {
            len: first.len() as u64
        }
    );
}

#[test]
fn fill_bytes_before_a_marker_are_allowed() {
    let file = Picture::new(8, 8).build();
    let at = scan_start(&file) - segment(0xDA, SCAN_HEADER).len();
    let padded = [&file[..at], &[0xFF; 5], &file[at..]].concat();
    assert_exact("jpg", &padded);
    // And before the end marker.
    let end = file.len() - 2;
    let padded = [&file[..end], &[0xFF; 3], &file[end..]].concat();
    assert_exact("jpg", &padded);
}

#[test]
fn a_comment_between_the_last_scan_and_the_end() {
    let file = Picture::new(8, 8).build();
    let end = file.len() - 2;
    let with = [&file[..end], &segment(0xFE, b"bye"), &file[end..]].concat();
    assert_exact("jpg", &with);
}

#[test]
fn cut_inside_the_scan_is_truncated_at_the_cut() {
    let file = Picture::new(640, 480).build();
    let start = scan_start(&file);
    let cuts = [
        start,
        start + 1,
        start + 777,
        file.len() - 2,
        file.len() - 1,
    ];
    let valid = assert_cut("jpg", &file, &cuts);
    for (cut, valid) in cuts.iter().zip(valid) {
        // A cut right after an FF leaves that byte undecided.
        assert!(valid + 1 >= *cut as u64, "cut {cut}: {valid}");
    }
}

#[test]
fn cut_among_the_segments_is_truncated_at_the_segment() {
    let file = Picture::new(640, 480).build();
    let app0_end = 2 + 4 + JFIF.len();
    let comment_end = app0_end + 4 + 15;
    // Inside the comment, on its border, inside the first table.
    assert_eq!(assert_cut("jpg", &file, &[app0_end + 6]), [app0_end as u64]);
    assert_eq!(
        assert_cut("jpg", &file, &[comment_end]),
        [comment_end as u64]
    );
    assert_eq!(
        assert_cut("jpg", &file, &[comment_end + 1]),
        [comment_end as u64]
    );
    assert_eq!(
        assert_cut("jpg", &file, &[comment_end + 40]),
        [comment_end as u64]
    );
    // Inside the very first segment: believed because it says JFIF.
    assert_eq!(assert_cut("jpg", &file, &[12]), [2]);
}

#[test]
fn cut_inside_a_first_exif_segment_is_truncated() {
    let exif = [
        &tiff(false, "Acme", "One", "2020:01:01 00:00:00")[..],
        &[0u8; 9000],
    ]
    .concat();
    let mut file = vec![0xFF, 0xD8];
    file.extend(segment(0xE1, &[b"Exif\0\0", &exif[..]].concat()));
    assert_eq!(assert_cut("jpg", &file, &[4096]), [2]);
}

#[test]
fn other_data_in_the_scan_is_truncated_where_it_starts() {
    let file = Picture::new(640, 480).build();
    let at = scan_start(&file) + 1000;
    for foreign in [[0xFF, 0x05], [0xFF, 0xD8], [0xFF, 0xC0], [0xFF, 0xD3]] {
        let mut broken = file.clone();
        // Make sure the byte before is not an FF that would swallow ours.
        broken[at - 1] = 0x11;
        broken[at..at + 2].copy_from_slice(&foreign);
        assert_eq!(
            measure("jpg", &broken),
            Measure::Truncated { valid: at as u64 }
        );
    }
}

#[test]
fn a_restart_marker_out_of_turn_is_a_break() {
    let mut picture = Picture::new(64, 64);
    picture.restart_every = 100;
    let file = picture.build();
    let second = file.windows(2).position(|w| w == [0xFF, 0xD1]).unwrap();
    let mut broken = file.clone();
    broken[second + 1] = 0xD5;
    assert_eq!(
        measure("jpg", &broken),
        Measure::Truncated {
            valid: second as u64
        }
    );
}

#[test]
fn a_broken_segment_after_good_ones_is_truncated_there() {
    let file = Picture::new(64, 64).build();
    let app0_end = 2 + 4 + JFIF.len();
    // A zero length, which cannot even hold itself.
    let mut zero = file.clone();
    zero[app0_end + 2..app0_end + 4].copy_from_slice(&[0, 0]);
    assert_eq!(
        measure("jpg", &zero),
        Measure::Truncated {
            valid: app0_end as u64
        }
    );
    // Something that is not a marker.
    let mut junk = file.clone();
    junk[app0_end] = 0x42;
    assert_eq!(
        measure("jpg", &junk),
        Measure::Truncated {
            valid: app0_end as u64
        }
    );
}

#[test]
fn the_signature_alone_is_no_match() {
    for seed in 0..200 {
        let data = [&[0xFF, 0xD8, 0xFF][..], &random(seed, 4000)].concat();
        let result = measure("jpg", &data);
        // One random segment may pass by chance; a whole picture may not.
        assert!(
            !matches!(result, Measure::Complete { .. }),
            "seed {seed}: {result:?}"
        );
    }
    let no_match = |data: &[u8]| assert_eq!(measure("jpg", data), Measure::NoMatch, "{data:02X?}");
    no_match(&[0xFF, 0xD8, 0xFF]);
    no_match(&[0xFF, 0xD8, 0xFF, 0xD9]);
    no_match(&[0xFF, 0xD8, 0xFF, 0xE0]);
    no_match(&[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'N', b'O', b'P', b'E']);
    no_match(&[0xFF, 0xD8, 0xFF, 0x00, 0x12, 0x34]);
    no_match(&[0xFF, 0xD8, 0xFF, 0xD8, 0xFF, 0xE0]);
    no_match(b"");
    no_match(b"GIF89a");
    // A scan with no frame before it.
    no_match(
        &[
            &[0xFF, 0xD8][..],
            &segment(0xDA, SCAN_HEADER),
            &[1, 2, 3, 0xFF, 0xD9],
        ]
        .concat(),
    );
}

#[test]
fn a_picture_without_its_tables_is_not_followed_into_the_scan() {
    let file = Picture::new(64, 64).build();
    let table = segment(0xDB, &[&[0u8][..], &[7u8; 64], &[1], &[9u8; 64]].concat());
    let at = file.windows(table.len()).position(|w| w == table).unwrap();
    let without = [&file[..at], &file[at + table.len()..]].concat();
    assert!(matches!(
        measure("jpg", &without),
        Measure::Truncated { .. }
    ));
}

#[test]
fn bad_frame_headers_are_refused() {
    for (width, height) in [(0, 480), (640, 0)] {
        let file = Picture::new(width, height).build();
        assert!(matches!(measure("jpg", &file), Measure::Truncated { .. }));
        assert_eq!(metadata("jpg", &file).width, None);
    }
}

#[test]
fn an_offset_inside_the_exif_date_is_kept() {
    let mut picture = Picture::new(640, 480);
    picture.exif = Some(tiff(true, "A", "B", "2024:02:29 12:34:56.25+07:00"));
    let taken = metadata("jpg", &picture.build()).taken.unwrap();
    assert_eq!((taken.millis, taken.offset), (Some(250), Some(420)));
}

#[test]
fn exif_gives_device_and_time_in_both_byte_orders() {
    for little in [true, false] {
        let mut picture = Picture::new(4032, 3024);
        picture.exif = Some(tiff(little, "Acme", "Acme Snap 3", "2024:02:29 12:34:56"));
        let meta = metadata("jpg", &picture.build());
        assert_eq!(meta.device.as_deref(), Some("Acme Snap 3"));
        assert_eq!(meta.taken.map(|t| t.seconds), Some(1_709_210_096));
        assert_eq!((meta.width, meta.height), (Some(4032), Some(3024)));

        picture.exif = Some(tiff(little, "NIKON", "Z 6", "0000:00:00 00:00:00"));
        let meta = metadata("jpg", &picture.build());
        assert_eq!(meta.device.as_deref(), Some("NIKON Z 6"));
        assert_eq!(meta.taken, None);
    }
}

#[test]
fn no_exif_gives_only_the_size() {
    let meta = metadata("jpg", &Picture::new(10, 20).build());
    assert_eq!((meta.width, meta.height), (Some(10), Some(20)));
    assert_eq!((meta.device, meta.taken), (None, None));
    assert_eq!(metadata("jpg", b"not a jpeg"), Default::default());
    assert_eq!(metadata("jpg", &[0xFF, 0xD8, 0xFF]), Default::default());
}

#[test]
fn hostile_exif_is_read_without_harm() {
    let good = tiff(true, "Acme", "One", "2024:02:29 12:34:56");
    let with = |exif: Vec<u8>| {
        let mut picture = Picture::new(8, 8);
        picture.exif = Some(exif);
        let file = picture.build();
        assert_exact("jpg", &file);
        metadata("jpg", &file)
    };

    // The Exif directory pointer leads back to IFD0, and IFD0 to itself.
    let mut looped = good.clone();
    let pointer = 8 + 2 + 2 * 12 + 8;
    looped[pointer..pointer + 4].copy_from_slice(&8u32.to_le_bytes());
    assert_eq!(with(looped).taken, None);

    // IFD0 claims 65535 entries.
    let mut many = good.clone();
    many[8..10].copy_from_slice(&[0xFF, 0xFF]);
    assert_eq!(with(many).device.as_deref(), Some("Acme One"));

    // Offsets far outside the block, and a text of four gigabytes.
    let mut far = good.clone();
    far[4..8].copy_from_slice(&0xFFFF_FFF0u32.to_le_bytes());
    assert_eq!(with(far), metadata("jpg", &Picture::new(8, 8).build()));
    let mut huge = good.clone();
    huge[8 + 2 + 4..8 + 2 + 8].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(with(huge).device.as_deref(), Some("One"));
    let mut outside = good.clone();
    outside[8 + 2 + 8..8 + 2 + 12].copy_from_slice(&0x7FFF_FFFFu32.to_le_bytes());
    assert_eq!(with(outside).device.as_deref(), Some("One"));

    // Every prefix of the block.
    for len in 0..good.len() {
        with(good[..len].to_vec());
    }
}

#[test]
fn hostile_structure_ends_quickly() {
    let megabyte = 1 << 20;
    // Nothing but fill bytes.
    let fill = vec![0xFF; megabyte];
    assert_eq!(
        measure("jpg", &[&[0xFF, 0xD8][..], &fill].concat()),
        Measure::NoMatch
    );
    // A scan of fill bytes, and a scan that never ends.
    let file = Picture::new(8, 8).build();
    let start = scan_start(&file);
    for filler in [0xFFu8, 0x00] {
        let endless = [&file[..start], &vec![filler; 4 * megabyte]].concat();
        assert!(matches!(
            measure("jpg", &endless),
            Measure::Truncated { .. }
        ));
    }
    // Empty segments one after the other.
    let empties: Vec<u8> = std::iter::repeat_n([0xFF, 0xFE, 0, 2], megabyte / 4)
        .flatten()
        .collect();
    let data = [&[0xFF, 0xD8][..], &empties].concat();
    assert!(matches!(measure("jpg", &data), Measure::Truncated { .. }));
    assert_eq!(metadata("jpg", &data), Default::default());
    // A segment that claims the largest length at the end of the data.
    let data = [&file[..start - 14], &[0xFF, 0xE5, 0xFF, 0xFF, 1, 2, 3]].concat();
    assert_eq!(
        measure("jpg", &data),
        Measure::Truncated {
            valid: (start - 14) as u64
        }
    );
}
