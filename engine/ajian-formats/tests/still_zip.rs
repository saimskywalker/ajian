//! ZIP: archives built here, whole, cut, damaged and hostile.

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
use ajian_io::MemSource;
use ajian_model::Kind;
use still_util::{assert_cut, assert_exact, measure, metadata, random};

/// How an entry's sizes are written.
#[derive(Clone, Copy, PartialEq)]
enum Sizes {
    /// In the local header.
    Header,
    /// In a data descriptor after the data, with or without a signature;
    /// the header has zeros.
    Descriptor { signed: bool },
    /// In a descriptor, and in the header as well.
    Both,
    /// In a ZIP64 extra field.
    Zip64,
    /// In a descriptor with eight-byte sizes, announced by a ZIP64 extra
    /// field of zeros.
    Zip64Descriptor,
}

struct Entry {
    name: &'static str,
    data: Vec<u8>,
    sizes: Sizes,
}

fn entry(name: &'static str, data: &[u8], sizes: Sizes) -> Entry {
    Entry {
        name,
        data: data.to_vec(),
        sizes,
    }
}

struct Archive {
    bytes: Vec<u8>,
    /// Where each local header starts, then each central record, then the
    /// first end record.
    locals: Vec<usize>,
    centrals: Vec<usize>,
    end: usize,
}

fn archive(entries: &[Entry], comment: &[u8], zip64_end: bool) -> Archive {
    let mut out = Vec::new();
    let mut central = Vec::new();
    let mut locals = Vec::new();
    let mut central_starts = Vec::new();
    for e in entries {
        let size = e.data.len() as u32;
        let (flags, header_size, extra) = match e.sizes {
            Sizes::Header => (0u16, size, Vec::new()),
            Sizes::Descriptor { .. } => (8, 0, Vec::new()),
            Sizes::Both => (8, size, Vec::new()),
            Sizes::Zip64 => {
                let mut extra = vec![1, 0, 16, 0];
                extra.extend(u64::from(size).to_le_bytes());
                extra.extend(u64::from(size).to_le_bytes());
                (0, u32::MAX, extra)
            }
            Sizes::Zip64Descriptor => (8, u32::MAX, [&[1u8, 0, 16, 0][..], &[0; 16]].concat()),
        };
        // Version, flags, method, time, date, CRC, sizes, name and extra
        // lengths: the fields the local and the central header share.
        let fields = |extra_len: usize| {
            let mut f = 20u16.to_le_bytes().to_vec();
            f.extend(flags.to_le_bytes());
            f.extend(0u16.to_le_bytes());
            f.extend(0x6000u16.to_le_bytes());
            f.extend(0x5921u16.to_le_bytes());
            f.extend(0xDEAD_BEEFu32.to_le_bytes());
            f.extend(header_size.to_le_bytes());
            f.extend(header_size.to_le_bytes());
            f.extend((e.name.len() as u16).to_le_bytes());
            f.extend((extra_len as u16).to_le_bytes());
            f
        };
        let offset = out.len();
        locals.push(offset);
        out.extend(b"PK\x03\x04");
        out.extend(fields(extra.len()));
        out.extend(e.name.as_bytes());
        out.extend(&extra);
        out.extend(&e.data);
        let crc = 0xDEAD_BEEFu32.to_le_bytes();
        match e.sizes {
            Sizes::Descriptor { signed } => {
                if signed {
                    out.extend(b"PK\x07\x08");
                }
                out.extend([crc, size.to_le_bytes(), size.to_le_bytes()].concat());
            }
            Sizes::Both => {
                out.extend(b"PK\x07\x08");
                out.extend([crc, size.to_le_bytes(), size.to_le_bytes()].concat());
            }
            Sizes::Zip64Descriptor => {
                out.extend(b"PK\x07\x08");
                out.extend(crc);
                out.extend(u64::from(size).to_le_bytes());
                out.extend(u64::from(size).to_le_bytes());
            }
            Sizes::Header | Sizes::Zip64 => {}
        }

        central_starts.push(central.len());
        central.extend(b"PK\x01\x02");
        central.extend(20u16.to_le_bytes());
        central.extend(fields(0));
        central.extend([0u8; 10]);
        central.extend((offset as u32).to_le_bytes());
        central.extend(e.name.as_bytes());
    }

    let directory = out.len();
    let centrals = central_starts.iter().map(|at| directory + at).collect();
    out.extend(&central);
    let end = out.len();
    let count = entries.len();
    if zip64_end {
        out.extend(b"PK\x06\x06");
        out.extend(44u64.to_le_bytes());
        out.extend([45, 0, 45, 0]);
        out.extend([0u8; 8]);
        out.extend((count as u64).to_le_bytes());
        out.extend((count as u64).to_le_bytes());
        out.extend((central.len() as u64).to_le_bytes());
        out.extend((directory as u64).to_le_bytes());
        out.extend(b"PK\x06\x07");
        out.extend(0u32.to_le_bytes());
        out.extend((end as u64).to_le_bytes());
        out.extend(1u32.to_le_bytes());
    }
    out.extend(b"PK\x05\x06");
    out.extend([0u8; 4]);
    if zip64_end {
        out.extend([0xFF; 12]);
    } else {
        out.extend((count as u16).to_le_bytes());
        out.extend((count as u16).to_le_bytes());
        out.extend((central.len() as u32).to_le_bytes());
        out.extend((directory as u32).to_le_bytes());
    }
    out.extend((comment.len() as u16).to_le_bytes());
    out.extend(comment);
    Archive {
        bytes: out,
        locals,
        centrals,
        end,
    }
}

fn stored() -> Archive {
    let entries = [
        entry("readme.txt", b"hello", Sizes::Header),
        entry("empty/", b"", Sizes::Header),
        entry("data/blob.bin", &random(1, 5000), Sizes::Header),
    ];
    archive(&entries, b"", false)
}

/// Data that contains things that look like the records searched for.
fn tricky() -> Vec<u8> {
    [
        &random(2, 300)[..],
        b"PK\x03\x04",
        &random(3, 50),
        b"PK\x07\x08",
        &[0; 12],
        b"PK\x01\x02",
        &random(4, 300),
        b"PK\x07\x08\xEF\xBE\xAD\xDE\x10\0\0\0\x10\0\0\0PK\x03\x04",
        &random(5, 70_000),
    ]
    .concat()
}

#[test]
fn has_a_signature() {
    let signatures = still_util::format("zip").signatures();
    assert_eq!(signatures.len(), 1);
    assert_eq!(
        (signatures[0].offset, signatures[0].bytes),
        (0, &b"PK\x03\x04"[..])
    );
}

#[test]
fn stored_entries_are_complete_with_the_exact_length() {
    assert_exact("zip", &stored().bytes);
    let one = archive(&[entry("a", b"", Sizes::Header)], b"", false);
    assert_exact("zip", &one.bytes);
}

#[test]
fn the_comment_belongs_to_the_file() {
    let entries = [entry("readme.txt", b"hello", Sizes::Header)];
    assert_exact("zip", &archive(&entries, b"packed for a test", false).bytes);
    // Cut inside the comment.
    let file = archive(&entries, b"packed for a test", false);
    let valid = assert_cut("zip", &file.bytes, &[file.bytes.len() - 5]);
    assert_eq!(valid, [file.end as u64]);
}

#[test]
fn data_descriptors_are_found_by_their_size() {
    for signed in [true, false] {
        let sizes = Sizes::Descriptor { signed };
        let entries = [
            entry("first.bin", &tricky(), sizes),
            entry("none.bin", b"", sizes),
            entry("plain.txt", b"hello", Sizes::Header),
            entry("last.bin", &random(6, 200_000), sizes),
        ];
        assert_exact("zip", &archive(&entries, b"", false).bytes);
    }
}

#[test]
fn a_descriptor_after_data_of_known_size() {
    let entries = [
        entry("first.bin", &tricky(), Sizes::Both),
        entry("second.bin", b"PK\x07\x08", Sizes::Both),
    ];
    assert_exact("zip", &archive(&entries, b"", false).bytes);
}

#[test]
fn zip64_sizes_and_end_records() {
    let entries = [
        entry("big.bin", &random(7, 3000), Sizes::Zip64),
        entry("stream.bin", &tricky(), Sizes::Zip64Descriptor),
        entry("small.txt", b"hello", Sizes::Header),
    ];
    assert_exact("zip", &archive(&entries, b"", true).bytes);
    assert_exact("zip", &archive(&entries, b"with a comment", true).bytes);
    assert_exact("zip", &archive(&entries, b"", false).bytes);
}

#[test]
fn an_office_document_is_a_complete_archive() {
    let entries = [
        entry(
            "[Content_Types].xml",
            b"<Types/>",
            Sizes::Descriptor { signed: true },
        ),
        entry(
            "_rels/.rels",
            b"<Relationships/>",
            Sizes::Descriptor { signed: true },
        ),
        entry(
            "word/document.xml",
            &random(8, 9000),
            Sizes::Descriptor { signed: true },
        ),
        entry("docProps/core.xml", b"<cp:coreProperties/>", Sizes::Header),
    ];
    let file = archive(&entries, b"", false).bytes;
    assert_exact("zip", &file);
    // Reading the title needs decompression, which is not done here.
    assert_eq!(metadata("zip", &file), Default::default());
}

#[test]
fn cut_inside_entry_data_is_truncated_at_the_cut() {
    let file = stored();
    let blob = file.locals[2];
    let cuts = [
        blob + 30,
        blob + 50,
        blob + 2000,
        file.centrals[0] - 1,
        file.locals[0] + 32,
    ];
    let valid = assert_cut("zip", &file.bytes, &cuts);
    assert_eq!(valid, cuts.map(|cut| cut as u64));

    // The same when the end of the data has to be searched for.
    let entries = [entry(
        "a.bin",
        &random(1, 5000),
        Sizes::Descriptor { signed: true },
    )];
    let file = archive(&entries, b"", false);
    let cuts = [100, 3000, file.centrals[0] - 1, file.centrals[0]];
    let valid = assert_cut("zip", &file.bytes, &cuts);
    assert_eq!(valid, cuts.map(|cut| cut as u64));
}

#[test]
fn cut_inside_a_record_is_truncated_at_its_start() {
    let file = stored();
    // Inside the second and third local headers.
    for (cut, start) in [
        (file.locals[1] + 10, file.locals[1]),
        (file.locals[2] + 29, file.locals[2]),
    ] {
        assert_eq!(assert_cut("zip", &file.bytes, &[cut]), [start as u64]);
    }
    // On the border of, and inside, the central directory.
    let centrals = &file.centrals;
    for (cut, start) in [
        (centrals[0], centrals[0]),
        (centrals[0] + 20, centrals[0]),
        (centrals[1], centrals[1]),
        (centrals[2] + 50, centrals[2]),
        (file.end, file.end),
        (file.end + 21, file.end),
    ] {
        assert_eq!(
            assert_cut("zip", &file.bytes, &[cut]),
            [start as u64],
            "cut at {cut}"
        );
    }
    // Inside the ZIP64 end record and its locator.
    let file = archive(&[entry("a", b"abc", Sizes::Header)], b"", true);
    for cut in [
        file.end + 30,
        file.end + 56,
        file.end + 70,
        file.bytes.len() - 1,
    ] {
        assert_eq!(
            assert_cut("zip", &file.bytes, &[cut]),
            [file.end as u64],
            "cut at {cut}"
        );
    }
}

#[test]
fn other_data_after_the_entries_is_truncated_there() {
    let file = stored();
    let directory = file.centrals[0];
    let fragment = [&file.bytes[..directory], &random(9, 9000)].concat();
    assert_eq!(
        measure("zip", &fragment),
        Measure::Truncated {
            valid: directory as u64
        }
    );
    let fragment = [&file.bytes[..file.locals[2]], &random(9, 9000)].concat();
    assert_eq!(
        measure("zip", &fragment),
        Measure::Truncated {
            valid: file.locals[2] as u64
        }
    );
}

#[test]
fn an_end_record_that_disagrees_is_not_the_end() {
    let file = stored();
    let end = file.end;
    let valid = end as u64;
    // The record count, the directory length, the directory offset.
    for (field, len) in [(10, 2), (12, 4), (16, 4)] {
        for delta in [1u8, 0xFF] {
            let mut wrong = file.bytes.clone();
            wrong[end + field] = wrong[end + field].wrapping_add(delta);
            assert_eq!(
                measure("zip", &wrong),
                Measure::Truncated { valid },
                "field {field}"
            );
        }
        // "See the ZIP64 record" when there is none.
        let mut ones = file.bytes.clone();
        ones[end + field..end + field + len].fill(0xFF);
        assert_eq!(
            measure("zip", &ones),
            Measure::Truncated { valid },
            "field {field}"
        );
    }
    // A ZIP64 record that disagrees, and a locator that points elsewhere.
    let file = archive(&[entry("a", b"abc", Sizes::Header)], b"", true);
    let valid = file.end as u64;
    for at in [
        file.end + 32,
        file.end + 40,
        file.end + 48,
        file.end + 56 + 8,
        file.end + 4,
    ] {
        let mut wrong = file.bytes.clone();
        wrong[at] ^= 1;
        assert_eq!(
            measure("zip", &wrong),
            Measure::Truncated { valid },
            "byte {at}"
        );
    }
}

#[test]
fn the_signature_alone_is_no_match() {
    for seed in 0..500 {
        let data = [&b"PK\x03\x04"[..], &random(seed, 4000)].concat();
        assert_eq!(measure("zip", &data), Measure::NoMatch, "seed {seed}");
    }
    assert_eq!(measure("zip", b"PK\x03\x04"), Measure::NoMatch);
    assert_eq!(measure("zip", b"PK\x05\x06"), Measure::NoMatch);
    assert_eq!(measure("zip", b""), Measure::NoMatch);
    assert_eq!(
        measure("zip", &[&b"PK\x03\x04"[..], &[0; 100]].concat()),
        Measure::NoMatch
    );
}

#[test]
fn an_implausible_first_header_is_no_match() {
    let file = stored().bytes;
    assert!(matches!(measure("zip", &file), Measure::Complete { .. }));
    let with = |at: usize, bytes: &[u8]| {
        let mut changed = file.clone();
        changed[at..at + bytes.len()].copy_from_slice(bytes);
        measure("zip", &changed)
    };
    assert_eq!(with(4, &[64, 0]), Measure::NoMatch, "version");
    assert_eq!(with(4, &[20, 3]), Measure::NoMatch, "version, high byte");
    assert_eq!(with(8, &[100, 0]), Measure::NoMatch, "method");
    assert_eq!(with(10, &[30, 0]), Measure::NoMatch, "seconds");
    assert_eq!(with(10, &[0x80, 0x07]), Measure::NoMatch, "minutes");
    assert_eq!(with(10, &[0, 0xC0]), Measure::NoMatch, "hours");
    assert_eq!(with(12, &[0xA1, 0x59]), Measure::NoMatch, "month");
    assert_eq!(with(26, &[0, 0]), Measure::NoMatch, "no name");
    assert_eq!(with(26, &[0xFF, 0xFF]), Measure::NoMatch, "name length");
    assert_eq!(with(30, &[0]), Measure::NoMatch, "name");
    // The same in a later header is a break there.
    let second = stored().locals[1];
    assert_eq!(
        with(second + 8, &[100, 0]),
        Measure::Truncated {
            valid: second as u64
        }
    );
}

#[test]
fn hostile_sizes_end_quickly() {
    let megabyte = 1 << 20;
    let header = |flags: u16, size: u32, extra: &[u8]| {
        let mut out = b"PK\x03\x04\x14\0".to_vec();
        out.extend(flags.to_le_bytes());
        out.extend([0u8; 10]);
        out.extend(size.to_le_bytes());
        out.extend(size.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend((extra.len() as u16).to_le_bytes());
        out.push(b'a');
        out.extend(extra);
        out
    };
    let cut = |head: Vec<u8>, tail: &[u8]| {
        let data = [&head[..], tail].concat();
        let valid = data.len() as u64;
        assert_eq!(measure("zip", &data), Measure::Truncated { valid });
    };
    // Sizes far past the data.
    cut(header(0, u32::MAX - 1, b""), &random(1, 5000));
    cut(header(8, 0x7FFF_FFFF, b""), &random(1, 5000));
    let mut extra = vec![1, 0, 16, 0];
    extra.extend([0xFF; 16]);
    cut(header(0, u32::MAX, &extra), &random(1, 5000));
    extra[4..].fill(0xFE);
    cut(header(8, u32::MAX, &extra), &random(1, 5000));
    // A ZIP64 size that is announced and not there.
    for extra in [
        &b""[..],
        &[1, 0, 0, 0],
        &[1, 0, 16, 0, 1, 2],
        &[9, 0, 0xFF, 0xFF],
        &[9, 0, 0, 0, 9, 0, 0, 0],
    ] {
        let data = [&header(0, u32::MAX, extra)[..], &random(1, 5000)].concat();
        assert_eq!(measure("zip", &data), Measure::NoMatch, "{extra:?}");
    }
    // A search for a descriptor that never comes, through data full of
    // signatures that lead nowhere.
    cut(header(8, 0, b""), &vec![0; 4 * megabyte]);
    cut(header(8, 0, b""), &b"PK\x07\x08".repeat(megabyte / 4));
    cut(
        header(8, 0, b""),
        &b"PK\x03\x04PK\x01\x02".repeat(megabyte / 8),
    );
    cut(
        header(8, 0, b""),
        &[b"PK\x07\x08", &[0u8; 12][..]]
            .concat()
            .repeat(megabyte / 16),
    );

    // A central directory whose records claim the largest lengths.
    let file = stored();
    let mut wide = file.bytes.clone();
    wide[file.centrals[1] + 28..file.centrals[1] + 34].fill(0xFF);
    assert_eq!(
        measure("zip", &wide),
        Measure::Truncated {
            valid: file.centrals[1] as u64
        }
    );
    // A ZIP64 end record of every size.
    let file = archive(&[entry("a", b"abc", Sizes::Header)], b"", true);
    for size in [0u64, 43, 45, 1 << 40, u64::MAX - 5, u64::MAX] {
        let mut changed = file.bytes.clone();
        changed[file.end + 4..file.end + 12].copy_from_slice(&size.to_le_bytes());
        assert_eq!(
            measure("zip", &changed),
            Measure::Truncated {
                valid: file.end as u64
            }
        );
    }
}

/// Found by fuzzing: an entry that claims more data than there is used to
/// be reported as sound beyond the end of the data.
#[test]
fn truncation_is_never_reported_beyond_the_data() {
    let data: [u8; 165] = [
        0x50, 0x4b, 0x03, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x87, 0x00, 0x00, 0xad, 0xfb,
        0x2d, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1b, 0x00, 0x02, 0x00, 0x00, 0x00,
        0xff, 0xd8, 0x50, 0x4b, 0x01, 0x02, 0x4b, 0x11, 0x00, 0x32, 0x00, 0x00, 0x00, 0x00, 0x04,
        0x00, 0x00, 0x00, 0x05, 0xd4, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x20, 0x02, 0x00, 0x08,
        0x11, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x07, 0xd0, 0xd0, 0x01, 0x00, 0x00, 0x4e,
        0x00, 0x98, 0x00, 0x00, 0x07, 0xe0, 0xcf, 0xfb, 0x69, 0xfa, 0x03, 0x50, 0x4b, 0x03, 0x04,
        0x2d, 0x00, 0x03, 0x00, 0x00, 0x50, 0x4b, 0x05, 0x05, 0x50, 0x4b, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x06, 0x00,
        0x00, 0x20, 0x02, 0x48, 0x0a, 0xff, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0x00, 0xd0, 0xd0, 0x01, 0xd0, 0x05, 0x00, 0x06, 0x00, 0x20,
    ];
    let len = data.len() as u64;
    match measure("zip", &data) {
        Measure::Truncated { valid } => assert!(valid <= len, "{valid} of {len}"),
        Measure::NoMatch => {}
        other @ Measure::Complete { .. } => panic!("{other:?}"),
    }
}

fn identify(file: &[u8]) -> (&'static str, Kind) {
    let source = MemSource::new(file.to_vec());
    still_util::format("zip").identify(&source, 0, file.len() as u64)
}

#[test]
fn office_documents_say_which_they_are() {
    for (part, extension) in [
        ("word/document.xml", "docx"),
        ("xl/workbook.xml", "xlsx"),
        ("ppt/presentation.xml", "pptx"),
    ] {
        let entries = [
            entry("[Content_Types].xml", b"<Types/>", Sizes::Header),
            entry(part, &random(3, 500), Sizes::Header),
        ];
        let file = archive(&entries, b"", false).bytes;
        assert_eq!(identify(&file), (extension, Kind::Document), "{part}");
    }
}

#[test]
fn other_archives_stay_zip() {
    let entries = [entry("photos/a.jpg", &random(4, 500), Sizes::Header)];
    let file = archive(&entries, b"", false).bytes;
    assert_eq!(identify(&file), ("zip", Kind::Archive));
    // Office part names without the content types list are not enough.
    let entries = [entry("word/document.xml", &random(5, 500), Sizes::Header)];
    let file = archive(&entries, b"", false).bytes;
    assert_eq!(identify(&file), ("zip", Kind::Archive));
    assert_eq!(identify(b"PK"), ("zip", Kind::Archive));
}
