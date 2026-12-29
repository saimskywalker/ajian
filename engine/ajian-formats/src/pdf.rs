//! PDF documents.
//!
//! A PDF file starts with `%PDF-1.x` or `%PDF-2.x` and ends with
//! `startxref`, the offset of its cross-reference section, and `%%EOF`.
//! Saving changes may append further sections, each ending the same way, so
//! one file can hold several `%%EOF` markers. Nothing in the file gives its
//! length directly, except in linearized ("fast web view") files, whose
//! first object records it as `/L`.
//!
//! [`Format::measure`] finds the end like this:
//!
//! - The header must be followed by an object (`1 0 obj`) within the first
//!   kilobyte, otherwise the result is `NoMatch`.
//! - A linearized file ends at `/L` when a `%%EOF` really ends there.
//! - Otherwise the data is searched for `%%EOF` markers. A marker counts
//!   when the `startxref` offset before it points, counted from the start of
//!   the file, at a cross-reference table (`xref`) or at an object (a
//!   cross-reference stream). The file ends after such a marker and one end
//!   of line, unless an appended section (an object or a table) follows
//!   directly; then the search goes on and the last marker that counts wins.
//! - When no marker counts before the limit the result is `Truncated`, valid
//!   to the end of the last `endobj` or `%%EOF` that was seen, or to the end
//!   of the header when there was none. This is a rough figure: later
//!   `endobj` tokens may belong to other documents.

use ajian_io::ReadAt;
use ajian_model::Kind;

use crate::util::{Reader, clean, find, rfind, to_u64};
use crate::{Format, Measure, Metadata, Signature, Stamp};

/// PDF documents.
pub(crate) struct Pdf;

/// The header: `%PDF-`, a major version, a dot and a minor version.
const HEADER_LEN: usize = 8;
/// How far from the start the first object and the linearization
/// dictionary are looked for.
const HEAD: usize = 1024;
/// How far before `%%EOF` the `startxref` keyword may be.
const TAIL: usize = 64;
/// How far from either end of the file the trailer and the Info dictionary
/// are looked for.
const TRAILER_REGION: u64 = 4096;
const INFO_REGION: u64 = 1024 * 1024;
/// The most places tried when looking for the Info object.
const MAX_INFO_TRIES: usize = 16;
/// The longest dictionary and the longest text value read.
const MAX_DICT: usize = 4096;
const MAX_TEXT: usize = 1024;

impl Format for Pdf {
    fn extension(&self) -> &'static str {
        "pdf"
    }

    fn kind(&self) -> Kind {
        Kind::Document
    }

    fn signatures(&self) -> &'static [Signature] {
        &[
            Signature {
                offset: 0,
                bytes: b"%PDF-1.",
            },
            Signature {
                offset: 0,
                bytes: b"%PDF-2.",
            },
        ]
    }

    fn measure(&self, source: &dyn ReadAt, start: u64, limit: u64) -> Measure {
        let mut r = Reader::new(source, start, limit);
        // A second reader for looking at cross-reference offsets, so that
        // jumping around does not throw away the buffer of the search.
        let mut look = Reader::new(source, start, limit);
        if !header_ok(r.upto(0, HEADER_LEN)) || !has_object(r.upto(0, HEAD)) {
            return Measure::NoMatch;
        }

        // The end of the last marker that counts, and of the last thing
        // that looked like PDF.
        let mut good = linearized_len(&mut r);
        let mut seen = to_u64(HEADER_LEN);
        let mut pos = good.unwrap_or(seen);
        // Whether `good` changed since it was last asked what follows it.
        let mut fresh = good.is_some();
        loop {
            if let Some(len) = good
                && fresh
                && !update_follows(&mut r, len)
            {
                return Measure::Complete { len };
            }
            fresh = false;
            let Some((at, token)) = next_token(&mut r, pos) else {
                break;
            };
            pos = at.saturating_add(to_u64(token.len()));
            seen = pos;
            if token == EOF && eof_counts(&mut r, &mut look, at) {
                good = Some(pos.saturating_add(eol_len(r.upto(pos, 2))));
                fresh = true;
            }
        }
        match good {
            Some(len) => Measure::Complete { len },
            None => Measure::Truncated { valid: seen },
        }
    }

    fn metadata(&self, source: &dyn ReadAt, start: u64, len: u64) -> Metadata {
        let mut r = Reader::new(source, start, len);
        let mut meta = Metadata::default();
        if !header_ok(r.upto(0, HEADER_LEN)) {
            return meta;
        }
        if let Some(dict) = info_dictionary(&mut r) {
            meta.title = text_value(&dict, b"/Title");
            meta.author = text_value(&dict, b"/Author");
            meta.created = date_value(&dict, b"/CreationDate");
            meta.modified = date_value(&dict, b"/ModDate");
        }
        meta
    }
}

const EOF: &[u8] = b"%%EOF";
const ENDOBJ: &[u8] = b"endobj";

fn header_ok(head: &[u8]) -> bool {
    matches!(head, [b'%', b'P', b'D', b'F', b'-', b'1' | b'2', b'.', minor] if minor.is_ascii_digit())
}

/// PDF white space, which includes NUL.
fn is_space(byte: u8) -> bool {
    matches!(byte, 0 | 9 | 10 | 12 | 13 | 32)
}

fn skip_space(bytes: &[u8]) -> &[u8] {
    let n = bytes
        .iter()
        .position(|b| !is_space(*b))
        .unwrap_or(bytes.len());
    bytes.get(n..).unwrap_or(&[])
}

/// A decimal number at the start of `bytes`, and what follows it.
fn number(bytes: &[u8]) -> Option<(u64, &[u8])> {
    let digits = bytes
        .iter()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(bytes.len());
    if !(1..=18).contains(&digits) {
        return None;
    }
    let value = bytes.get(..digits)?.iter().try_fold(0u64, |n, b| {
        n.checked_mul(10)?
            .checked_add(u64::from(b.wrapping_sub(b'0')))
    })?;
    Some((value, bytes.get(digits..)?))
}

/// Whether `bytes` start with an object header such as `12 0 obj`.
fn object_at(bytes: &[u8]) -> bool {
    let Some((_, rest)) = number(bytes) else {
        return false;
    };
    let after = skip_space(rest);
    if after.len() == rest.len() {
        return false;
    }
    let Some((_, rest)) = number(after) else {
        return false;
    };
    let after = skip_space(rest);
    after.len() != rest.len() && after.starts_with(b"obj")
}

/// Whether an object header starts at the beginning of some line or word.
fn has_object(head: &[u8]) -> bool {
    (1..head.len()).any(|i| {
        head.get(i.saturating_sub(1)).is_some_and(|b| is_space(*b))
            && head.get(i..).is_some_and(object_at)
    })
}

/// The next `%%EOF` or `endobj` at or after `pos`.
fn next_token(r: &mut Reader<'_>, mut pos: u64) -> Option<(u64, &'static [u8])> {
    loop {
        let window = r.window(pos);
        if window.len() < EOF.len() {
            return None;
        }
        let hit = window.iter().enumerate().find_map(|(i, b)| {
            let token = match b {
                b'%' => EOF,
                b'e' => ENDOBJ,
                _ => return None,
            };
            window.get(i..)?.starts_with(token).then_some((i, token))
        });
        if let Some((i, token)) = hit {
            return Some((pos.saturating_add(to_u64(i)), token));
        }
        // Keep the last bytes: a token may straddle two windows.
        let step = window.len().saturating_sub(ENDOBJ.len().saturating_sub(1));
        pos = pos.saturating_add(to_u64(step.max(1)));
    }
}

/// How long the end of line at the start of `bytes` is.
fn eol_len(bytes: &[u8]) -> u64 {
    match bytes {
        [b'\r', b'\n', ..] => 2,
        [b'\r' | b'\n', ..] => 1,
        _ => 0,
    }
}

/// Whether the `%%EOF` at `eof` is preceded by a `startxref` whose offset
/// points at a cross-reference table or an object before it.
fn eof_counts(r: &mut Reader<'_>, look: &mut Reader<'_>, eof: u64) -> bool {
    let back = usize::try_from(eof).map_or(TAIL, |n| n.min(TAIL));
    let tail = r.upto(eof.saturating_sub(to_u64(back)), back);
    let keyword = b"startxref";
    let Some(after) =
        rfind(tail, keyword).and_then(|i| tail.get(i.saturating_add(keyword.len())..))
    else {
        return false;
    };
    let Some((offset, rest)) = number(skip_space(after)) else {
        return false;
    };
    if !skip_space(rest).is_empty() || offset >= eof {
        return false;
    }
    let target = skip_space(look.upto(offset, 48));
    target.starts_with(b"xref") || object_at(target)
}

/// Whether an appended section starts right after a file that ends at
/// `end`: an object or a cross-reference table, after at most a few bytes of
/// white space.
fn update_follows(r: &mut Reader<'_>, end: u64) -> bool {
    let next = r.upto(end, 48);
    let rest = skip_space(next);
    next.len().saturating_sub(rest.len()) <= 8
        && !next.iter().take(8).any(|b| *b == 0)
        && (rest.starts_with(b"xref") || object_at(rest))
}

/// The length a linearized file records for itself, when a `%%EOF` really
/// ends there.
fn linearized_len(r: &mut Reader<'_>) -> Option<u64> {
    let head = r.upto(0, HEAD);
    let dict = head.get(find(head, b"/Linearized")?..)?;
    let dict = dict.get(..find(dict, b">>")?)?;
    // "/L" followed by a number; not "/Length" or another longer name.
    let len = (0..dict.len()).find_map(|i| {
        let rest = dict.get(i..)?.strip_prefix(b"/L")?;
        let value = skip_space(rest);
        (value.len() != rest.len() || rest.first()?.is_ascii_digit())
            .then(|| number(value))?
            .map(|(n, _)| n)
    })?;
    if len > r.len() || len < to_u64(HEADER_LEN) {
        return None;
    }
    let back = usize::try_from(len).map_or(16, |n| n.min(16));
    let tail = r.upto(len.saturating_sub(to_u64(back)), back);
    let end = tail.iter().rposition(|b| !is_space(*b))?;
    tail.get(..=end)?.ends_with(EOF).then_some(len)
}

/// The bytes of the Info dictionary: the object the trailer's `/Info` names,
/// searched for near both ends of the file. Nothing is returned for
/// encrypted files, whose strings cannot be read.
fn info_dictionary(r: &mut Reader<'_>) -> Option<Vec<u8>> {
    let len = r.len();
    let trailers = [len.saturating_sub(TRAILER_REGION), 0];
    let mut reference = None;
    for from in trailers {
        let to = from.saturating_add(TRAILER_REGION).min(len);
        if r.find(from, to, b"/Encrypt").is_some() {
            return None;
        }
        // The last trailer in the region is the current one.
        let mut at = from;
        while let Some(found) = r.find(at, to, b"/Info") {
            let rest = skip_space(r.upto(found.saturating_add(5), 48)).to_vec();
            if let Some(id) = indirect_reference(&rest) {
                reference = Some(id);
            }
            at = found.saturating_add(1);
        }
        if reference.is_some() {
            break;
        }
    }
    let (number, generation) = reference?;
    let header = format!("{number} {generation} obj").into_bytes();

    let regions = [
        (len.saturating_sub(INFO_REGION), len),
        (0, INFO_REGION.min(len)),
    ];
    let mut tries = 0usize;
    for (from, to) in regions {
        let mut at = from;
        while let Some(found) = r.find(at, to, &header) {
            at = found.saturating_add(1);
            tries = tries.saturating_add(1);
            if tries > MAX_INFO_TRIES {
                return None;
            }
            // "12 0 obj" must not be the tail of "112 0 obj".
            let whole = found == 0
                || r.byte(found.saturating_sub(1))
                    .is_some_and(|b| !b.is_ascii_digit());
            if whole {
                let body = r.upto(found.saturating_add(to_u64(header.len())), MAX_DICT);
                let end = find(body, ENDOBJ).unwrap_or(body.len());
                return body.get(..end).map(<[u8]>::to_vec);
            }
        }
    }
    None
}

/// Reads `12 0 R`.
fn indirect_reference(bytes: &[u8]) -> Option<(u64, u64)> {
    let (object, rest) = number(bytes)?;
    let (generation, rest) = number(skip_space(rest))?;
    skip_space(rest)
        .starts_with(b"R")
        .then_some((object, generation))
}

/// A date such as `D:20240817140322+07'00'`, or the day alone when the time
/// is not complete.
fn date_value(dict: &[u8], key: &[u8]) -> Option<Stamp> {
    let text = text_value(dict, key)?;
    let text = text.strip_prefix("D:").unwrap_or(&text).as_bytes();
    Stamp::parse(text).or_else(|| Stamp::parse_day(text))
}

/// The value of `key` in a dictionary when it is a string: literal (`(...)`)
/// or hexadecimal (`<...>`). References to other objects are left alone.
fn text_value(dict: &[u8], key: &[u8]) -> Option<String> {
    let mut rest = dict;
    loop {
        let after = rest.get(find(rest, key)?.checked_add(key.len())?..)?;
        rest = after;
        // "/Title" must not be the start of a longer name.
        if let Some(body) = skip_space(after).strip_prefix(b"(") {
            return decode(&literal(body)?);
        }
        if let Some(body) = skip_space(after).strip_prefix(b"<") {
            return decode(&hexadecimal(body)?);
        }
    }
}

/// The bytes of a literal string, given what follows its opening bracket:
/// escapes resolved, balanced brackets kept.
fn literal(body: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut depth = 1usize;
    let mut bytes = body.iter().copied().peekable();
    while let Some(byte) = bytes.next() {
        if out.len() > MAX_TEXT {
            return None;
        }
        match byte {
            b'(' => {
                depth = depth.saturating_add(1);
                out.push(byte);
            }
            b')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(out);
                }
                out.push(byte);
            }
            b'\\' => match bytes.next()? {
                b'n' => out.push(b'\n'),
                b'r' => out.push(b'\r'),
                b't' => out.push(b'\t'),
                b'b' => out.push(8),
                b'f' => out.push(12),
                // A backslash at the end of a line joins the lines.
                b'\r' => {
                    bytes.next_if_eq(&b'\n');
                }
                b'\n' => {}
                first @ b'0'..=b'7' => {
                    // Up to three octal digits; overflow is dropped.
                    let mut value = first.wrapping_sub(b'0');
                    for _ in 0..2 {
                        let Some(digit) = bytes.next_if(|b| (b'0'..=b'7').contains(b)) else {
                            break;
                        };
                        value = value.wrapping_mul(8).wrapping_add(digit.wrapping_sub(b'0'));
                    }
                    out.push(value);
                }
                other => out.push(other),
            },
            _ => out.push(byte),
        }
    }
    None
}

/// The bytes of a hexadecimal string, given what follows its opening `<`.
fn hexadecimal(body: &[u8]) -> Option<Vec<u8>> {
    let body = body.get(..body.iter().position(|b| *b == b'>')?)?;
    let digits: Vec<u8> = body.iter().copied().filter(|b| !is_space(*b)).collect();
    if digits.len() > MAX_TEXT.saturating_mul(2) {
        return None;
    }
    digits
        .chunks(2)
        .map(|pair| {
            // A last digit without its partner counts as followed by a zero.
            let pair = [*pair.first()?, pair.get(1).copied().unwrap_or(b'0')];
            if !pair.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            u8::from_str_radix(std::str::from_utf8(&pair).ok()?, 16).ok()
        })
        .collect()
}

/// What PDFDocEncoding has at 0x80 to 0xA0, where it differs from Latin-1.
const DOC_ENCODING: [char; 33] = [
    '\u{2022}', '\u{2020}', '\u{2021}', '\u{2026}', '\u{2014}', '\u{2013}', '\u{0192}', '\u{2044}',
    '\u{2039}', '\u{203A}', '\u{2212}', '\u{2030}', '\u{201E}', '\u{201C}', '\u{201D}', '\u{2018}',
    '\u{2019}', '\u{201A}', '\u{2122}', '\u{FB01}', '\u{FB02}', '\u{0141}', '\u{0152}', '\u{0160}',
    '\u{0178}', '\u{017D}', '\u{0131}', '\u{0142}', '\u{0153}', '\u{0161}', '\u{017E}', '\u{FFFD}',
    '\u{20AC}',
];

/// Text strings are UTF-16 with a byte order mark, UTF-8 with one, or
/// PDFDocEncoding. The standard has only big-endian UTF-16, but some programs
/// write the other order.
fn decode(bytes: &[u8]) -> Option<String> {
    let utf16 = |bytes: &[u8], unit: fn([u8; 2]) -> u16| {
        let pairs = bytes.chunks_exact(2);
        let units: Vec<u16> = pairs
            .filter_map(|pair| pair.try_into().ok().map(unit))
            .collect();
        String::from_utf16_lossy(&units)
    };
    let text = if let Some(big) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        utf16(big, u16::from_be_bytes)
    } else if let Some(little) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        utf16(little, u16::from_le_bytes)
    } else if let Some(utf8) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        String::from_utf8_lossy(utf8).into_owned()
    } else {
        let char_of = |byte: &u8| {
            let special = byte.checked_sub(0x80);
            special
                .and_then(|at| DOC_ENCODING.get(usize::from(at)).copied())
                .unwrap_or(char::from(*byte))
        };
        bytes.iter().map(char_of).collect()
    };
    clean(&text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn object_headers() {
        assert!(object_at(b"1 0 obj"));
        assert!(object_at(b"123  45\nobj<<"));
        assert!(!object_at(b"1 0 R"));
        assert!(!object_at(b"10obj"));
        assert!(!object_at(b" 1 0 obj"));
        assert!(!object_at(b"99999999999999999999 0 obj"));
        assert!(has_object(b"%PDF-1.4\n1 0 obj\n"));
        assert!(!has_object(b"%PDF-1.4\nnothing here"));
    }

    #[test]
    fn literal_strings() {
        assert_eq!(literal(b"plain) rest").unwrap(), b"plain");
        assert_eq!(literal(b"a (b) c)").unwrap(), b"a (b) c");
        assert_eq!(literal(br"\(x\)\\\n\101\7z)").unwrap(), b"(x)\\\nA\x07z");
        assert_eq!(literal(b"one\\\r\ntwo)").unwrap(), b"onetwo");
        assert!(literal(b"never closed").is_none());
        assert!(literal(b"ends in a backslash\\").is_none());
        assert!(literal(&[b'x'; 5000]).is_none());
    }

    #[test]
    fn hexadecimal_strings() {
        assert_eq!(hexadecimal(b"52 69\n67>").unwrap(), b"Rig");
        assert_eq!(hexadecimal(b"527>").unwrap(), b"Rp");
        assert!(hexadecimal(b"5269").is_none());
        assert!(hexadecimal(b"</Title 1 >>").is_none());
        assert!(hexadecimal(b"+1>").is_none());
        assert!(hexadecimal(&[&[b'4'; 5000][..], b">"].concat()).is_none());
    }

    #[test]
    fn text_encodings() {
        assert_eq!(decode(b"Caf\xE9").as_deref(), Some("Caf\u{e9}"));
        assert_eq!(decode(b"\xFE\xFF\0H\0i").as_deref(), Some("Hi"));
        assert_eq!(decode(b"\xFF\xFEH\0i\0").as_deref(), Some("Hi"));
        assert_eq!(
            decode(b"\x8DA\x8E \x84 \x80\x9E \x9F\xA05").as_deref(),
            Some("\u{201C}A\u{201D} \u{2014} \u{2022}\u{17E} \u{20AC}5")
        );
        assert_eq!(decode(b"\xEF\xBB\xBFok").as_deref(), Some("ok"));
        assert_eq!(decode(b"  \n "), None);
    }

    #[test]
    fn values_by_key() {
        let dict = b"<< /TitleExtra (no) /Title (Yes) /Author <FEFF0041> /Subject 4 0 R >>";
        assert_eq!(text_value(dict, b"/Title").as_deref(), Some("Yes"));
        assert_eq!(text_value(dict, b"/Author").as_deref(), Some("A"));
        assert_eq!(text_value(dict, b"/Subject"), None);
        assert_eq!(indirect_reference(b"12 0 R"), Some((12, 0)));
        assert_eq!(indirect_reference(b"12 0 obj"), None);
    }
}
