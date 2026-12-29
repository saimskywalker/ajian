//! PDF: files built here, whole, cut, damaged and hostile.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

mod still_util;

use ajian_formats::{Measure, Stamp};
use still_util::{assert_exact, measure, metadata, random};

/// Builds a PDF section by section and keeps track of object offsets.
struct Pdf {
    bytes: Vec<u8>,
    /// Offset of every object written since the last table.
    offsets: Vec<(u32, usize)>,
    /// Offset of the previous cross-reference table.
    previous: Option<usize>,
    eol: &'static str,
}

impl Pdf {
    fn new(eol: &'static str) -> Self {
        let mut bytes = b"%PDF-1.4".to_vec();
        bytes.extend(eol.as_bytes());
        bytes.extend(b"%\xE2\xE3\xCF\xD3");
        bytes.extend(eol.as_bytes());
        Self {
            bytes,
            offsets: Vec::new(),
            previous: None,
            eol,
        }
    }

    fn object(&mut self, number: u32, body: &[u8]) -> &mut Self {
        self.offsets.push((number, self.bytes.len()));
        self.bytes
            .extend(format!("{number} 0 obj{}", self.eol).as_bytes());
        self.bytes.extend(body);
        self.bytes
            .extend(format!("{0}endobj{0}", self.eol).as_bytes());
        self
    }

    /// Writes the table, the trailer and the end marker for the objects
    /// written since the last call.
    fn finish(&mut self, trailer: &str) -> &mut Self {
        let eol = self.eol;
        let table = self.bytes.len();
        let mut out = format!("xref{eol}");
        if self.previous.is_none() {
            out += &format!("0 1{eol}0000000000 65535 f\r\n");
        }
        for (number, offset) in self.offsets.drain(..) {
            out += &format!("{number} 1{eol}{offset:010} 00000 n\r\n");
        }
        let previous = self
            .previous
            .map(|p| format!(" /Prev {p}"))
            .unwrap_or_default();
        out += &format!("trailer{eol}<< /Size 9 /Root 1 0 R{trailer}{previous} >>{eol}");
        out += &format!("startxref{eol}{table}{eol}%%EOF{eol}");
        self.bytes.extend(out.as_bytes());
        self.previous = Some(table);
        self
    }
}

/// A one-page document with an Info dictionary.
fn document(eol: &'static str) -> Pdf {
    let mut pdf = Pdf::new(eol);
    pdf.object(1, b"<< /Type /Catalog /Pages 2 0 R >>")
        .object(2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .object(3, b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>");
    let stream = [
        b"<< /Length 2000 >>\nstream\n",
        &random(7, 2000)[..],
        b"\nendstream",
    ]
    .concat();
    pdf.object(4, &stream)
        .object(
            5,
            b"<< /Title (Annual report \\(draft\\)) /Author (R. Hartono) /Producer (test) >>",
        )
        .finish(" /Info 5 0 R");
    pdf
}

/// The document with a change saved after it.
fn updated() -> (Vec<u8>, usize) {
    let mut pdf = document("\n");
    let original = pdf.bytes.len();
    pdf.object(
        3,
        b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Rotate 90 >>",
    )
    .object(6, b"<< /Title (Second edition) /Author (S. Wijaya) >>")
    .finish(" /Info 6 0 R");
    (pdf.bytes.clone(), original)
}

#[test]
fn has_signatures_for_both_major_versions() {
    let signatures = still_util::format("pdf").signatures();
    let bytes: Vec<_> = signatures.iter().map(|s| (s.offset, s.bytes)).collect();
    assert_eq!(bytes, [(0, &b"%PDF-1."[..]), (0, &b"%PDF-2."[..])]);
}

#[test]
fn complete_with_its_exact_length() {
    assert_exact("pdf", &document("\n").bytes);
    assert_exact("pdf", &document("\r\n").bytes);
    assert_exact("pdf", &document("\r").bytes);
}

#[test]
fn version_two_is_measured_too() {
    let mut file = document("\n").bytes;
    file[5..8].copy_from_slice(b"2.0");
    assert_exact("pdf", &file);
}

#[test]
fn the_end_of_line_after_the_marker_is_optional() {
    let file = document("\n").bytes;
    let bare = &file[..file.len() - 1];
    assert!(bare.ends_with(b"%%EOF"));
    let len = bare.len() as u64;
    assert_eq!(measure("pdf", bare), Measure::Complete { len });
    // Followed by something that is not an end of line.
    let followed = [bare, &b"\x00\x00\x00junk"[..]].concat();
    assert_eq!(measure("pdf", &followed), Measure::Complete { len });
}

#[test]
fn a_saved_change_belongs_to_the_file() {
    let (file, original) = updated();
    assert!(file.len() > original + 100);
    assert_exact("pdf", &file);
    // Three sections.
    let mut pdf = document("\n");
    pdf.object(6, b"<< /A 1 >>").finish("");
    pdf.object(7, b"<< /B 2 >>").finish("");
    assert_exact("pdf", &pdf.bytes);
}

#[test]
fn a_change_that_is_cut_off_leaves_the_original() {
    let (file, original) = updated();
    for cut in [original + 1, original + 50, file.len() - 3] {
        let len = original as u64;
        assert_eq!(
            measure("pdf", &file[..cut]),
            Measure::Complete { len },
            "cut at {cut}"
        );
    }
}

#[test]
fn another_document_right_after_is_not_included() {
    let first = document("\n").bytes;
    let (second, _) = updated();
    let both = [&first[..], &second].concat();
    assert_eq!(
        measure("pdf", &both),
        Measure::Complete {
            len: first.len() as u64
        }
    );
}

#[test]
fn cut_before_the_end_is_truncated() {
    let file = document("\n").bytes;
    let last_object = file.windows(6).rposition(|w| w == b"endobj").unwrap() + 6;
    for cut in [
        last_object,
        last_object + 20,
        file.len() - 6,
        file.len() - 2,
    ] {
        let valid = last_object as u64;
        assert_eq!(
            measure("pdf", &file[..cut]),
            Measure::Truncated { valid },
            "cut at {cut}"
        );
    }
    // Inside the stream: valid up to the object before it.
    let third = file.windows(6).position(|w| w == b"stream").unwrap();
    let Measure::Truncated { valid } = measure("pdf", &file[..third + 900]) else {
        panic!("not truncated");
    };
    assert!(file[..valid as usize].ends_with(b"endobj"));
    assert!(valid < third as u64);
    // Before any object ends: valid up to the header.
    assert_eq!(measure("pdf", &file[..40]), Measure::Truncated { valid: 8 });
}

#[test]
fn an_end_marker_whose_offset_is_wrong_does_not_count() {
    let file = document("\n").bytes;
    let at = file.windows(9).rposition(|w| w == b"startxref").unwrap();
    let end = file.len() as u64 - 1;

    // Points into the middle of an object; points past the marker.
    for offset in ["60", "99999"] {
        let broken = [
            &file[..at],
            format!("startxref\n{offset}\n%%EOF\n").as_bytes(),
        ]
        .concat();
        let valid = broken.len() as u64 - 1;
        assert_eq!(
            measure("pdf", &broken),
            Measure::Truncated { valid },
            "{offset}"
        );
    }
    // No startxref at all, as inside a stream that mentions the marker.
    let stream = file.windows(6).position(|w| w == b"stream").unwrap();
    let mut inside = file.clone();
    inside[stream + 100..stream + 106].copy_from_slice(b"%%EOF\n");
    assert_eq!(measure("pdf", &inside), Measure::Complete { len: end + 1 });
}

#[test]
fn the_signature_alone_is_no_match() {
    for seed in 0..200 {
        let data = [&b"%PDF-1.7\n"[..], &random(seed, 4000)].concat();
        assert_eq!(measure("pdf", &data), Measure::NoMatch, "seed {seed}");
    }
    assert_eq!(measure("pdf", b"%PDF-1.4"), Measure::NoMatch);
    assert_eq!(measure("pdf", b"%PDF-1."), Measure::NoMatch);
    assert_eq!(measure("pdf", b"%PDF-3.0\n1 0 obj\n"), Measure::NoMatch);
    assert_eq!(measure("pdf", b"%PDF-1.x\n1 0 obj\n"), Measure::NoMatch);
    assert_eq!(
        measure("pdf", b"%PDF-1.4 is a version of the format.\n%%EOF\n"),
        Measure::NoMatch
    );
    assert_eq!(measure("pdf", b""), Measure::NoMatch);
}

/// A file laid out like a linearized one: a first section whose end marker
/// has the offset 0, then the rest. `claimed` is what `/L` says, or the
/// real length when `None`.
fn linearized(claimed: Option<usize>, last_offset_ok: bool) -> Vec<u8> {
    let build = |length: usize| {
        let mut out = b"%PDF-1.5\n".to_vec();
        out.extend(
            format!("1 0 obj\n<< /Linearized 1 /Length 5 /L {length:010} /O 3 /N 1 >>\nendobj\n")
                .as_bytes(),
        );
        let table = out.len();
        out.extend(b"xref\n0 1\n0000000000 65535 f\r\ntrailer\n<< /Size 5 /Root 2 0 R >>\n");
        out.extend(b"startxref\n0\n%%EOF\n");
        out.extend(b"2 0 obj\n<< /Type /Catalog >>\nendobj\n");
        out.extend(
            [
                &b"3 0 obj\n<< /Length 3000 >>\nstream\n"[..],
                &random(4, 3000),
                b"\nendstream\nendobj\n",
            ]
            .concat(),
        );
        let offset = if last_offset_ok { table } else { 30 };
        out.extend(
            format!("xref\n0 0\ntrailer\n<< /Size 5 >>\nstartxref\n{offset}\n%%EOF\n").as_bytes(),
        );
        out
    };
    let real = build(0).len();
    build(claimed.unwrap_or(real))
}

#[test]
fn a_linearized_file_gives_its_own_length() {
    // Found by the recorded length alone, and by the markers alone.
    assert_exact("pdf", &linearized(None, false));
    assert_exact("pdf", &linearized(Some(100), true));
    assert_exact("pdf", &linearized(Some(1 << 40), true));
    assert_exact("pdf", &linearized(None, true));
}

#[test]
fn a_linearized_length_that_fits_nothing_is_ignored() {
    // Neither the length nor any marker can be trusted.
    for claimed in [0, 100, 1 << 40] {
        let file = linearized(Some(claimed), false);
        assert!(
            matches!(measure("pdf", &file), Measure::Truncated { .. }),
            "{claimed}"
        );
    }
    // Cut short: the recorded length is past the data.
    let file = linearized(None, true);
    assert!(matches!(
        measure("pdf", &file[..file.len() - 500]),
        Measure::Truncated { .. }
    ));
}

#[test]
fn title_and_author_come_from_the_info_dictionary() {
    let meta = metadata("pdf", &document("\n").bytes);
    assert_eq!(meta.title.as_deref(), Some("Annual report (draft)"));
    assert_eq!(meta.author.as_deref(), Some("R. Hartono"));
    // After a change the newest dictionary is the one that counts.
    let meta = metadata("pdf", &updated().0);
    assert_eq!(meta.title.as_deref(), Some("Second edition"));
    assert_eq!(meta.author.as_deref(), Some("S. Wijaya"));
}

fn with_info(info: &[u8], trailer: &str) -> Vec<u8> {
    let mut pdf = Pdf::new("\n");
    pdf.object(1, b"<< /Type /Catalog >>")
        .object(15, info)
        .object(5, b"<< /Title (Wrong) >>");
    pdf.finish(trailer);
    pdf.bytes.clone()
}

#[test]
fn dates_come_with_the_offset_they_record() {
    let read = |info: &[u8]| metadata("pdf", &with_info(info, " /Info 15 0 R"));
    let meta = read(b"<< /CreationDate (D:20240817140322+07'00') /ModDate (D:20240818090000Z) >>");
    let clock = |stamp: Option<Stamp>| stamp.map(|s| (s.civil(), s.offset));
    assert_eq!(
        clock(meta.created),
        Some(([2024, 8, 17, 14, 3, 22], Some(420)))
    );
    assert_eq!(
        clock(meta.modified),
        Some(([2024, 8, 18, 9, 0, 0], Some(0)))
    );
    assert_eq!(
        read(b"<< /CreationDate (D:19040101000000Z) >>").created,
        None
    );
    let day = read(b"<< /CreationDate (D:20240817) >>").created.unwrap();
    assert!(day.day_only);
    assert_eq!(day.civil(), [2024, 8, 17, 0, 0, 0]);
    assert_eq!(read(b"<< /CreationDate (yesterday) >>").created, None);
}

#[test]
fn metadata_is_best_effort() {
    let title = |info: &[u8], trailer: &str| metadata("pdf", &with_info(info, trailer)).title;
    assert_eq!(
        title(b"<< /Title (Right) >>", " /Info 15 0 R").as_deref(),
        Some("Right")
    );
    assert_eq!(
        title(b"<</Title(Tight)>>", " /Info 15 0 R").as_deref(),
        Some("Tight")
    );
    let utf16 = b"<< /Title (\xFE\xFF\0S\0e\0n\0j\0a) >>";
    assert_eq!(title(utf16, " /Info 15 0 R").as_deref(), Some("Senja"));
    let hex = b"<< /Title <FEFF00530065006E006A0061> >>";
    assert_eq!(title(hex, " /Info 15 0 R").as_deref(), Some("Senja"));
    // References, encrypted files, a missing or dangling Info.
    assert_eq!(title(b"<< /Title 5 0 R >>", " /Info 15 0 R"), None);
    assert_eq!(
        title(b"<< /Title (Right) >>", " /Info 15 0 R /Encrypt 1 0 R"),
        None
    );
    assert_eq!(title(b"<< /Title (Right) >>", ""), None);
    assert_eq!(title(b"<< /Title (Right) >>", " /Info 77 0 R"), None);
    assert_eq!(title(b"<< /Title (Right) >>", " /Info 15 0 obj"), None);
    assert_eq!(title(b"<< /Title (never closed >>", " /Info 15 0 R"), None);
    assert_eq!(title(b"<< /Title () >>", " /Info 15 0 R"), None);
    assert_eq!(metadata("pdf", b"not a pdf"), Default::default());
    assert_eq!(metadata("pdf", b"%PDF-1.4\n"), Default::default());
}

#[test]
fn hostile_input_ends_quickly() {
    let megabyte = 1 << 20;
    let head = b"%PDF-1.4\n1 0 obj\n<< >>\nendobj\n".to_vec();
    let truncated = |tail: Vec<u8>| {
        let data = [&head[..], &tail].concat();
        assert!(matches!(measure("pdf", &data), Measure::Truncated { .. }));
        metadata("pdf", &data)
    };
    // End markers and keywords without number, in bulk.
    truncated(b"%%EOF\n".repeat(megabyte / 6));
    truncated(b"startxref\n%%EOF\n".repeat(megabyte / 16));
    truncated(b"startxref\n99999999999999999999999999999999\n%%EOF\n".repeat(20_000));
    truncated(b"startxref\n18446744073709551615\n%%EOF\n".repeat(20_000));
    // An offset that points at its own keyword.
    truncated(b"startxref\n30\n%%EOF\n".to_vec());
    // Info references in bulk, to itself and to nothing.
    truncated(b"/Info 1 0 R ".repeat(megabyte / 12));
    truncated(b"1 0 obj << /Info 1 0 R /Title (".repeat(50_000));
    truncated(b"/Info 99999999999999999999 0 R /Info 5 99999999999999999999 R".repeat(1000));
    truncated(vec![b'('; megabyte]);
    truncated(random(1, 4 * megabyte));

    // A linearized length of every kind of nonsense.
    for length in [
        "",
        "-5",
        "99999999999999999999999",
        "18446744073709551615",
        "/L /L",
    ] {
        let data = format!("%PDF-1.4\n1 0 obj\n<< /Linearized 1 /L {length} >>\nendobj\n");
        assert!(
            matches!(measure("pdf", data.as_bytes()), Measure::Truncated { .. }),
            "{length}"
        );
    }
}
