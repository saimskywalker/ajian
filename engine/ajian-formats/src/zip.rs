//! ZIP archives and the Office documents built on them.
//!
//! A ZIP file is a list of entries, each a local header (`PK\x03\x04`)
//! followed by the entry's data, then the central directory (one
//! `PK\x01\x02` record per entry) and the end record (`PK\x05\x06`) with an
//! optional comment. Large archives add a ZIP64 end record and locator
//! before the end record.
//!
//! [`Format::measure`] walks all of it from the first local header:
//!
//! - An entry's data length comes from its header, or from the ZIP64 extra
//!   field. When the header says the sizes follow the data (flag bit 3) the
//!   data is searched for a data descriptor whose size field equals the
//!   distance walked and which is followed by another header.
//! - The end record must agree with the walk: the number of central
//!   directory records, and where the directory starts and how long it is.
//!   The file ends after the end record's comment.
//! - If the first local header is not plausible the result is `NoMatch`.
//!   Data that ends inside an entry's data is `Truncated` at the end of the
//!   data; any other break is `Truncated` at the start of the record that
//!   could not be read or did not agree.
//!
//! DOCX, XLSX and PPTX files are ZIP archives with known entry names;
//! [`office_extension`] tells them apart.

use ajian_io::ReadAt;
use ajian_model::Kind;

use crate::util::{Reader, le16, le32, le64, to_u64};
use crate::{Format, Measure, Signature};

/// ZIP archives and the Office documents built on them.
pub(crate) struct Zip;

const LOCAL: [u8; 4] = *b"PK\x03\x04";
const CENTRAL: [u8; 4] = *b"PK\x01\x02";
const DESCRIPTOR: [u8; 4] = *b"PK\x07\x08";
const SIGNATURE_BLOCK: [u8; 4] = *b"PK\x05\x05";
const END64: [u8; 4] = *b"PK\x06\x06";
const LOCATOR64: [u8; 4] = *b"PK\x06\x07";
const END: [u8; 4] = *b"PK\x05\x06";

const LOCAL_LEN: u64 = 30;
const CENTRAL_LEN: u64 = 46;
const END_LEN: u64 = 22;
/// The longest entry name accepted. The format allows 65535 bytes, but no
/// real archive comes close and random data often does.
const MAX_NAME: u16 = 4096;
/// Flag bit 3: the sizes follow the data in a data descriptor.
const FLAG_DESCRIPTOR: u16 = 1 << 3;

impl Format for Zip {
    fn extension(&self) -> &'static str {
        "zip"
    }

    fn kind(&self) -> Kind {
        Kind::Archive
    }

    fn signatures(&self) -> &'static [Signature] {
        &[Signature {
            offset: 0,
            bytes: &LOCAL,
        }]
    }

    fn measure(&self, source: &dyn ReadAt, start: u64, limit: u64) -> Measure {
        walk(&mut Reader::new(source, start, limit), |_| {})
    }

    fn identify(&self, source: &dyn ReadAt, start: u64, len: u64) -> (&'static str, Kind) {
        match office_extension(source, start, len) {
            Some(extension) => (extension, Kind::Document),
            None => (self.extension(), self.kind()),
        }
    }
}

/// Says which Office format the archive at `start` is, by the names of its
/// entries: `docx`, `xlsx` or `pptx`. `None` for any other archive.
///
/// The names are taken from the local headers, so this also works for an
/// archive that is cut short after the entries that matter.
pub(crate) fn office_extension(source: &dyn ReadAt, start: u64, len: u64) -> Option<&'static str> {
    let mut content_types = false;
    let mut kind = None;
    walk(&mut Reader::new(source, start, len), |name| {
        content_types |= name == b"[Content_Types].xml";
        if kind.is_none() {
            kind = [(&b"word/"[..], "docx"), (b"xl/", "xlsx"), (b"ppt/", "pptx")]
                .into_iter()
                .find_map(|(folder, extension)| name.starts_with(folder).then_some(extension));
        }
    });
    kind.filter(|_| content_types)
}

/// Walks the archive and reports the name of every local header.
fn walk(r: &mut Reader<'_>, mut on_name: impl FnMut(&[u8])) -> Measure {
    let mut pos = 0u64;
    let mut locals = 0u64;
    // Every entry moves forward by at least thirty bytes.
    while r.peek(pos, 4) == Some(&LOCAL) {
        match local(r, pos, &mut on_name) {
            // An entry whose data runs past the available bytes is cut there.
            Entry::Next(next) if next > r.len() => return Measure::Truncated { valid: r.len() },
            Entry::Next(next) => pos = next,
            Entry::Cut => return Measure::Truncated { valid: r.len() },
            Entry::Broken if locals == 0 => return Measure::NoMatch,
            Entry::Broken => return Measure::Truncated { valid: pos },
        }
        locals = locals.saturating_add(1);
    }
    if locals == 0 {
        return Measure::NoMatch;
    }
    match directory(r, pos) {
        Ok(len) => Measure::Complete { len },
        Err(valid) => Measure::Truncated {
            valid: valid.min(r.len()),
        },
    }
}

/// What reading one entry found.
enum Entry {
    /// The entry is whole; the next record starts here.
    Next(u64),
    /// The header is sound but the data ends before the entry does.
    Cut,
    /// This is not a plausible entry.
    Broken,
}

fn local(r: &mut Reader<'_>, pos: u64, on_name: &mut impl FnMut(&[u8])) -> Entry {
    let Some(header) = r.peek(pos, 30).and_then(|h| h.first_chunk::<30>().copied()) else {
        return Entry::Broken;
    };
    let field16 = |at| le16(&header, at).unwrap_or(0);
    let field32 = |at| le32(&header, at).unwrap_or(0);
    let (version, flags, method) = (field16(4), field16(6), field16(8));
    let (time, date) = (field16(10), field16(12));
    let (name_len, extra_len) = (field16(26), field16(28));
    // The version is "major * 10 + minor" in the low byte; 6.3 is the
    // newest. Methods above 99 do not exist. A DOS time has seconds / 2,
    // minutes and hours; a DOS date has a month of at most 12.
    let plausible = version & 0xFF <= 63
        && version >> 8 == 0
        && method <= 99
        && time & 31 <= 29
        && (time >> 5) & 63 <= 59
        && time >> 11 <= 23
        && (date >> 5) & 15 <= 12
        && (1..=MAX_NAME).contains(&name_len);
    if !plausible {
        return Entry::Broken;
    }

    let name_at = pos.saturating_add(LOCAL_LEN);
    let extra_at = name_at.saturating_add(u64::from(name_len));
    let data_at = extra_at.saturating_add(u64::from(extra_len));
    match r.peek(name_at, usize::from(name_len)) {
        Some(name) if name.iter().all(|b| *b >= 0x20) => on_name(name),
        Some(_) => return Entry::Broken,
        None => return Entry::Cut,
    }
    let Some(extra) = r.peek(extra_at, usize::from(extra_len)) else {
        return Entry::Cut;
    };

    let mut size = u64::from(field32(18));
    if size == u64::from(u32::MAX) || field32(22) == u32::MAX {
        // ZIP64: the real sizes are in an extra field, uncompressed first.
        match zip64_sizes(extra) {
            Some((_, compressed)) => size = compressed,
            None => return Entry::Broken,
        }
    }

    if flags & FLAG_DESCRIPTOR == 0 {
        return match data_at.checked_add(size) {
            Some(end) if end <= r.len() => Entry::Next(end),
            _ => Entry::Cut,
        };
    }
    // Writers that know the size put it in the header even when a
    // descriptor follows; streaming writers leave it zero.
    if size > 0 {
        return match data_at.checked_add(size) {
            Some(end) if end <= r.len() => {
                after_descriptor(r, end, size).map_or(Entry::Broken, Entry::Next)
            }
            _ => Entry::Cut,
        };
    }
    find_descriptor(r, data_at).map_or(Entry::Cut, Entry::Next)
}

/// The uncompressed and compressed sizes from the ZIP64 extra field (id 1).
fn zip64_sizes(extra: &[u8]) -> Option<(u64, u64)> {
    let mut rest = extra;
    // Every field moves forward by at least four bytes.
    loop {
        let (id, len) = (le16(rest, 0)?, usize::from(le16(rest, 2)?));
        let body = rest.get(4..len.checked_add(4)?)?;
        if id == 1 {
            return Some((le64(body, 0)?, le64(body, 8)?));
        }
        rest = rest.get(len.checked_add(4)?..)?;
    }
}

/// Whether a record that may follow an entry starts at `pos`.
fn record_at(r: &mut Reader<'_>, pos: u64) -> bool {
    r.peek(pos, 4)
        .is_some_and(|sig| sig == LOCAL || sig == CENTRAL)
}

/// Given that an entry's data of `size` bytes ends at `data_end`, finds the
/// end of the data descriptor there. A descriptor is a CRC and two sizes,
/// of four or eight bytes each, with or without a signature in front. It
/// counts when its compressed size is `size` and a record follows it.
fn after_descriptor(r: &mut Reader<'_>, data_end: u64, size: u64) -> Option<u64> {
    for (signed, wide) in [(true, false), (true, true), (false, false), (false, true)] {
        let mut at = data_end;
        if signed {
            if r.peek(at, 4) != Some(&DESCRIPTOR) {
                continue;
            }
            at = at.saturating_add(4);
        }
        // Skip the CRC.
        at = at.saturating_add(4);
        let (stored, sizes_len) = if wide {
            (r.peek(at, 8).and_then(|b| le64(b, 0)), 16)
        } else {
            (r.peek(at, 4).and_then(|b| le32(b, 0)).map(u64::from), 8)
        };
        let next = at.saturating_add(sizes_len);
        if stored == Some(size) && record_at(r, next) {
            return Some(next);
        }
    }
    None
}

/// Searches from `data_at` for the data descriptor of an entry whose size
/// is not in its header, and returns where the next record starts.
///
/// Every `PK` signature of a descriptor, local header or central record is
/// a candidate; it is taken when a descriptor right there, or right before
/// it, records exactly the distance from `data_at`.
fn find_descriptor(r: &mut Reader<'_>, data_at: u64) -> Option<u64> {
    let mut pos = data_at;
    loop {
        let window = r.window(pos);
        if window.len() < 4 {
            return None;
        }
        let hit = window.windows(4).position(|w| {
            matches!(
                w,
                [b'P', b'K', 7, 8] | [b'P', b'K', 3, 4] | [b'P', b'K', 1, 2]
            )
        });
        let Some(i) = hit else {
            // Keep the last bytes: a signature may straddle two windows.
            pos = pos.saturating_add(to_u64(window.len().saturating_sub(3)));
            continue;
        };
        let at = pos.saturating_add(to_u64(i));
        // With a signature the descriptor starts here; without one it is
        // the 12 or 20 bytes before the next record.
        for back in [0u64, 12, 20] {
            let Some(data_end) = at.checked_sub(back).filter(|end| *end >= data_at) else {
                continue;
            };
            if let Some(next) = after_descriptor(r, data_end, data_end.saturating_sub(data_at)) {
                return Some(next);
            }
        }
        pos = at.saturating_add(1);
    }
}

/// Walks the central directory at `start` and the end records after it.
/// Gives the length of the file, or how far the structure is sound.
fn directory(r: &mut Reader<'_>, start: u64) -> Result<u64, u64> {
    let mut pos = start;
    let mut records = 0u64;
    // Every record moves forward by at least 46 bytes.
    while r.peek(pos, 4) == Some(&CENTRAL) {
        let lens = r.peek(pos.saturating_add(28), 6).ok_or(pos)?;
        let variable: u64 = [0, 2, 4]
            .iter()
            .map(|at| u64::from(le16(lens, *at).unwrap_or(0)))
            .sum();
        let next = pos.saturating_add(CENTRAL_LEN).saturating_add(variable);
        if next > r.len() {
            return Err(pos);
        }
        records = records.saturating_add(1);
        pos = next;
    }
    if records == 0 {
        return Err(pos);
    }
    let directory_len = pos.saturating_sub(start);

    // An optional digital signature: a two-byte length and that much data.
    if r.peek(pos, 4) == Some(&SIGNATURE_BLOCK) {
        let len = r
            .peek(pos.saturating_add(4), 2)
            .and_then(|b| le16(b, 0))
            .ok_or(pos)?;
        pos = pos.saturating_add(6).saturating_add(u64::from(len));
    }

    // The ZIP64 end record, with its locator, holds the values that do not
    // fit the end record: (records, directory length, directory offset).
    // The end records are checked as one: a break in any of them is
    // reported at the start of the first.
    let ends = pos;
    let mut wide = None;
    if r.peek(pos, 4) == Some(&END64) {
        let record = r.peek(pos, 56).ok_or(ends)?;
        let field = |at| le64(record, at);
        // The size counts what follows it: at least the 44 fixed bytes.
        let size = field(4).filter(|size| *size >= 44).ok_or(ends)?;
        wide = Some((field(32), field(40), field(48)));
        let locator_at = pos.saturating_add(12).saturating_add(size);
        let locator = r.peek(locator_at, 20).ok_or(ends)?;
        if !locator.starts_with(&LOCATOR64) || le64(locator, 8) != Some(pos) {
            return Err(ends);
        }
        pos = locator_at.saturating_add(20);
    }

    let end = r
        .peek(pos, 22)
        .filter(|end| end.starts_with(&END))
        .ok_or(ends)?;
    let stored_records = le16(end, 10).map(u64::from);
    let stored_len = le32(end, 12).map(u64::from);
    let stored_offset = le32(end, 16).map(u64::from);
    let comment = le16(end, 20).map_or(0, u64::from);
    // A field of all ones means "see the ZIP64 record".
    let pick = |stored: Option<u64>, ones: u64, wide: Option<Option<u64>>| match (stored, wide) {
        (Some(value), Some(wide)) if value == ones => wide,
        (stored, _) => stored,
    };
    let agrees = pick(stored_records, 0xFFFF, wide.map(|w| w.0)) == Some(records)
        && pick(stored_len, 0xFFFF_FFFF, wide.map(|w| w.1)) == Some(directory_len)
        && pick(stored_offset, 0xFFFF_FFFF, wide.map(|w| w.2)) == Some(start);
    let len = pos.saturating_add(END_LEN).saturating_add(comment);
    if agrees && len <= r.len() {
        Ok(len)
    } else {
        Err(ends)
    }
}

#[cfg(test)]
#[allow(clippy::arithmetic_side_effects, clippy::cast_possible_truncation)]
mod tests {
    use ajian_io::MemSource;

    use super::*;

    /// A ZIP archive with one stored entry per name.
    fn archive(names: &[&str]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for name in names {
            let data = b"<xml/>";
            let offset = out.len() as u32;
            let mut fields = Vec::new();
            fields.extend(20u16.to_le_bytes());
            fields.extend([0u8; 2]);
            fields.extend([0u8; 2]);
            fields.extend(0u16.to_le_bytes());
            fields.extend(0x21u16.to_le_bytes());
            fields.extend([0u8; 4]);
            fields.extend((data.len() as u32).to_le_bytes());
            fields.extend((data.len() as u32).to_le_bytes());
            fields.extend((name.len() as u16).to_le_bytes());
            fields.extend([0u8; 2]);

            out.extend(LOCAL);
            out.extend(&fields);
            out.extend(name.as_bytes());
            out.extend(data);

            central.extend(CENTRAL);
            central.extend(20u16.to_le_bytes());
            central.extend(&fields);
            central.extend([0u8; 10]);
            central.extend(offset.to_le_bytes());
            central.extend(name.as_bytes());
        }
        let offset = out.len() as u32;
        out.extend(&central);
        out.extend(END);
        out.extend([0u8; 4]);
        out.extend((names.len() as u16).to_le_bytes());
        out.extend((names.len() as u16).to_le_bytes());
        out.extend((central.len() as u32).to_le_bytes());
        out.extend(offset.to_le_bytes());
        out.extend([0u8; 2]);
        out
    }

    fn office(names: &[&str]) -> Option<&'static str> {
        let data = archive(names);
        let len = data.len() as u64;
        let src = MemSource::new(data);
        assert_eq!(Zip.measure(&src, 0, len), Measure::Complete { len });
        office_extension(&src, 0, len)
    }

    #[test]
    fn office_documents_are_told_apart() {
        let common = ["[Content_Types].xml", "_rels/.rels", "docProps/core.xml"];
        let with = |part: &'static str| [&common[..], &[part]].concat();
        assert_eq!(office(&with("word/document.xml")), Some("docx"));
        assert_eq!(office(&with("xl/workbook.xml")), Some("xlsx"));
        assert_eq!(office(&with("ppt/presentation.xml")), Some("pptx"));
        // The order of the entries does not matter.
        assert_eq!(
            office(&["word/document.xml", "[Content_Types].xml"]),
            Some("docx")
        );
    }

    #[test]
    fn other_archives_are_not_office_documents() {
        assert_eq!(office(&["readme.txt", "src/main.rs"]), None);
        // An EPUB or a JAR may have a folder of the same name.
        assert_eq!(office(&["mimetype", "word/list.txt"]), None);
        assert_eq!(office(&["[Content_Types].xml", "visio/document.xml"]), None);
        assert_eq!(office(&["words/a.txt", "[Content_Types].xml"]), None);
    }

    #[test]
    fn a_cut_document_is_still_recognised() {
        let data = archive(&["[Content_Types].xml", "xl/workbook.xml", "xl/styles.xml"]);
        let cut = data.len() as u64 - 60;
        let src = MemSource::new(data);
        assert_eq!(office_extension(&src, 0, cut), Some("xlsx"));
        assert_eq!(office_extension(&src, 0, 40), None);
        assert_eq!(office_extension(&src, 1, cut), None);
    }

    #[test]
    fn zip64_extra_fields() {
        let mut extra = vec![0x55, 0x54, 1, 0, 9];
        extra.extend([1, 0, 16, 0]);
        extra.extend(7u64.to_le_bytes());
        extra.extend(5u64.to_le_bytes());
        assert_eq!(zip64_sizes(&extra), Some((7, 5)));
        assert_eq!(zip64_sizes(&extra[..20]), None);
        assert_eq!(zip64_sizes(&[1, 0, 0xFF, 0xFF]), None);
        assert_eq!(zip64_sizes(&[]), None);
    }
}
