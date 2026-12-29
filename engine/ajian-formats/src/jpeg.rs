//! JPEG pictures.
//!
//! A JPEG file is a list of marker segments (`FF xx`, then a two-byte length
//! that counts itself) followed by one or more scans of entropy-coded data,
//! and ends with the EOI marker `FF D9`. Inside a scan the byte `FF` is
//! always followed by `00` (a stuffed data byte), by a restart marker, or by
//! the marker that ends the scan.
//!
//! [`Format::measure`] walks that structure and stops at the first EOI:
//!
//! - Thumbnails live inside APP1 and APP2 segments and are stepped over with
//!   them. Further pictures appended after the EOI (MPF) are not part of the
//!   length.
//! - Before the first scan there must be a frame header with sane values
//!   and the tables its coding needs.
//! - A marker that cannot occur inside a scan, or a restart marker out of
//!   turn, means the data stops belonging to this picture there: the result
//!   is `Truncated` at that marker.
//! - Data that ends inside a scan is `Truncated` at the end of the data;
//!   data that ends or breaks among the segments is `Truncated` at the start
//!   of the segment that could not be read.
//! - If not even the first segment can be read the result is `NoMatch`,
//!   unless that segment is cut short by the end of the data and starts like
//!   a JFIF or EXIF block.

use ajian_io::ReadAt;
use ajian_model::Kind;

use crate::util::{Reader, be16};
use crate::{Format, Measure, Metadata, Signature};

mod exif;

/// JPEG pictures.
pub(crate) struct Jpeg;

const SOF_LOSSLESS: [u8; 4] = [0xC3, 0xC7, 0xCB, 0xCF];
const DHT: u8 = 0xC4;
const DAC: u8 = 0xCC;
const EOI: u8 = 0xD9;
const SOS: u8 = 0xDA;
const DQT: u8 = 0xDB;
const DNL: u8 = 0xDC;
const DRI: u8 = 0xDD;
const APP1: u8 = 0xE1;
const COM: u8 = 0xFE;

/// The most segments [`Format::metadata`] looks at.
const MAX_METADATA_SEGMENTS: usize = 1024;

impl Format for Jpeg {
    fn extension(&self) -> &'static str {
        "jpg"
    }

    fn kind(&self) -> Kind {
        Kind::Photo
    }

    fn signatures(&self) -> &'static [Signature] {
        &[Signature {
            offset: 0,
            bytes: &[0xFF, 0xD8, 0xFF],
        }]
    }

    fn measure(&self, source: &dyn ReadAt, start: u64, limit: u64) -> Measure {
        let mut r = Reader::new(source, start, limit);
        if r.peek(0, 3) != Some(&[0xFF, 0xD8, 0xFF]) {
            return Measure::NoMatch;
        }
        let mut frame = Frame::default();
        let mut pos = 2u64;
        // Every step moves forward by at least two bytes.
        loop {
            match segment(&mut r, pos, &mut frame) {
                Step::Next(next) => pos = next,
                Step::Scan(data) => match scan(&mut r, data, frame.restarts) {
                    Scan::Eoi(len) => return Measure::Complete { len },
                    Scan::Marker(at) => pos = at,
                    Scan::Broken(valid) => return Measure::Truncated { valid },
                },
                Step::End(len) => return Measure::Complete { len },
                Step::Cut => return Measure::Truncated { valid: pos },
                Step::Broken if frame.segments == 0 => return Measure::NoMatch,
                Step::Broken => return Measure::Truncated { valid: pos },
            }
        }
    }

    fn metadata(&self, source: &dyn ReadAt, start: u64, len: u64) -> Metadata {
        let mut meta = Metadata::default();
        let mut r = Reader::new(source, start, len);
        if r.peek(0, 2) != Some(&[0xFF, 0xD8]) {
            return meta;
        }
        let mut pos = 2u64;
        let mut exif_read = false;
        for _ in 0..MAX_METADATA_SEGMENTS {
            let Some((marker, at)) = marker_at(&mut r, pos) else {
                break;
            };
            if !has_length(marker) || marker == SOS {
                break;
            }
            let Some(len) = r.peek(at.saturating_add(2), 2).and_then(|b| be16(b, 0)) else {
                break;
            };
            let Some(payload) = r.peek(at.saturating_add(4), usize::from(len.saturating_sub(2)))
            else {
                break;
            };
            if marker == APP1 && !exif_read {
                if let Some(tiff) = payload.strip_prefix(b"Exif\0\0") {
                    let exif = exif::parse(tiff);
                    meta.device = exif.device();
                    meta.orientation = exif.orientation;
                    meta.taken = exif.taken;
                    exif_read = true;
                }
            } else if is_sof(marker) && meta.width.is_none() && sof_ok(payload) {
                meta.height = be16(payload, 1).map(u32::from);
                meta.width = be16(payload, 3).map(u32::from);
            }
            pos = at.saturating_add(2).saturating_add(u64::from(len.max(2)));
        }
        meta
    }
}

/// What has been seen of the picture so far.
#[derive(Default)]
struct Frame {
    /// Segments read completely.
    segments: u64,
    /// The marker of the frame header.
    sof: Option<u8>,
    /// Whether a quantization table was defined.
    quant: bool,
    /// Whether a Huffman table was defined.
    huffman: bool,
    /// Whether a restart interval is in force.
    restarts: bool,
    /// Scans read.
    scans: u64,
}

/// What reading one segment found.
enum Step {
    /// A segment; the next one starts here.
    Next(u64),
    /// A scan header; entropy-coded data starts here.
    Scan(u64),
    /// The EOI marker after at least one scan; the file ends here.
    End(u64),
    /// The data ends inside the segment.
    Cut,
    /// There is no valid segment here.
    Broken,
}

/// What following a scan found.
enum Scan {
    /// The EOI marker; the file ends here.
    Eoi(u64),
    /// A segment that may follow a scan starts here.
    Marker(u64),
    /// The scan is sound up to here and then stops being one.
    Broken(u64),
}

/// The marker at `pos` and the position of the `FF` right before its code.
/// A marker may be preceded by any number of `FF` fill bytes.
fn marker_at(r: &mut Reader<'_>, pos: u64) -> Option<(u8, u64)> {
    let mut at = pos;
    if r.byte(at)? != 0xFF {
        return None;
    }
    loop {
        let code = r.byte(at.saturating_add(1))?;
        if code != 0xFF {
            return Some((code, at));
        }
        at = at.checked_add(1)?;
    }
}

/// Whether `marker` starts a segment with a length. The others are stuffing,
/// restart markers, SOI, EOI, TEM and reserved codes.
fn has_length(marker: u8) -> bool {
    matches!(marker, 0xC0..=0xC7 | 0xC9..=0xCF | 0xDA..=0xFE)
}

/// Whether `marker` is a frame header.
fn is_sof(marker: u8) -> bool {
    matches!(marker, 0xC0..=0xCF) && !matches!(marker, DHT | 0xC8 | DAC)
}

fn segment(r: &mut Reader<'_>, pos: u64, frame: &mut Frame) -> Step {
    let Some((marker, at)) = marker_at(r, pos) else {
        // Not a marker, or the data ends where one is due.
        return if frame.segments > 0 && pos >= r.len().saturating_sub(1) {
            Step::Cut
        } else {
            Step::Broken
        };
    };
    if marker == EOI && frame.scans > 0 {
        return Step::End(at.saturating_add(2));
    }
    if !has_length(marker) {
        return Step::Broken;
    }
    let body = at.saturating_add(4);
    let Some(len) = r.peek(at.saturating_add(2), 2).and_then(|b| be16(b, 0)) else {
        return cut(r, frame, marker, body);
    };
    if len < 2 {
        return Step::Broken;
    }
    let end = at.saturating_add(2).saturating_add(u64::from(len));
    if end > r.len() {
        return cut(r, frame, marker, body);
    }
    let Some(payload) = r.peek(body, usize::from(len.saturating_sub(2))) else {
        return Step::Broken;
    };

    let ok = match marker {
        _ if is_sof(marker) => {
            let first = frame.sof.is_none() && frame.scans == 0;
            frame.sof = Some(marker);
            first && sof_ok(payload)
        }
        DHT => {
            frame.huffman = true;
            dht_ok(payload)
        }
        DQT => {
            frame.quant = true;
            dqt_ok(payload)
        }
        DRI => {
            frame.restarts = payload != [0, 0];
            payload.len() == 2
        }
        DNL => payload.len() == 2,
        SOS => sos_ok(payload) && ready_to_scan(frame),
        _ => true,
    };
    if !ok {
        return Step::Broken;
    }
    frame.segments = frame.segments.saturating_add(1);
    if marker == SOS {
        frame.scans = frame.scans.saturating_add(1);
        Step::Scan(end)
    } else {
        Step::Next(end)
    }
}

/// The data ends inside a segment. For the very first segment that is only
/// believed when it starts like the block a camera or an editor writes
/// first; anything else is more likely not a JPEG at all.
fn cut(r: &mut Reader<'_>, frame: &Frame, marker: u8, body: u64) -> Step {
    if frame.segments > 0 {
        return Step::Cut;
    }
    let start = r.upto(body, 6);
    let known = match marker {
        0xE0 => start.starts_with(b"JFIF\0") || start.starts_with(b"JFXX\0"),
        APP1 => start.starts_with(b"Exif\0\0") || start.starts_with(b"http:/"),
        _ => false,
    };
    if known { Step::Cut } else { Step::Broken }
}

/// A frame header: precision, height, width, component count, then three
/// bytes for each component.
fn sof_ok(payload: &[u8]) -> bool {
    let (Some(&[precision, _, _, _, _, count]), Some(components)) =
        (payload.first_chunk::<6>(), payload.get(6..))
    else {
        return false;
    };
    let height = be16(payload, 1).unwrap_or(0);
    let width = be16(payload, 3).unwrap_or(0);
    (2..=16).contains(&precision)
        && width > 0
        && height > 0
        && (1..=4).contains(&count)
        && components.len() == usize::from(count).saturating_mul(3)
        && components.chunks_exact(3).all(|c| match c {
            // Sampling factors are 1 to 4 each; there are four tables.
            [_, sampling, table] => {
                (1..=4).contains(&(sampling >> 4))
                    && (1..=4).contains(&(sampling & 15))
                    && *table <= 3
            }
            _ => false,
        })
}

/// Huffman tables: for each a class and number, 16 counts, then that many
/// symbols. They must fill the segment exactly.
fn dht_ok(payload: &[u8]) -> bool {
    let mut rest = payload;
    if rest.is_empty() {
        return false;
    }
    while !rest.is_empty() {
        let Some((head, tail)) = rest.split_first_chunk::<17>() else {
            return false;
        };
        let [id, counts @ ..] = head;
        let symbols: usize = counts.iter().map(|c| usize::from(*c)).sum();
        if id >> 4 > 1 || id & 15 > 3 || symbols > 256 {
            return false;
        }
        let Some(next) = tail.get(symbols..) else {
            return false;
        };
        rest = next;
    }
    true
}

/// Quantization tables: for each a precision and number, then 64 values of
/// one or two bytes. They must fill the segment exactly.
fn dqt_ok(payload: &[u8]) -> bool {
    let mut rest = payload;
    if rest.is_empty() {
        return false;
    }
    while let Some((id, tail)) = rest.split_first() {
        if id >> 4 > 1 || id & 15 > 3 {
            return false;
        }
        let size = if id >> 4 == 0 { 64 } else { 128 };
        let Some(next) = tail.get(size..) else {
            return false;
        };
        rest = next;
    }
    true
}

/// A scan header: component count, two bytes for each, then three bytes.
fn sos_ok(payload: &[u8]) -> bool {
    payload.first().is_some_and(|count| {
        (1..=4).contains(count)
            && payload.len() == usize::from(*count).saturating_mul(2).saturating_add(4)
    })
}

/// Whether the tables a scan needs were defined: quantization unless the
/// frame is lossless, Huffman unless it uses arithmetic coding.
fn ready_to_scan(frame: &Frame) -> bool {
    frame.sof.is_some_and(|sof| {
        (frame.quant || SOF_LOSSLESS.contains(&sof)) && (frame.huffman || sof > 0xC8)
    })
}

/// Follows entropy-coded data from `pos` to the marker that ends it.
fn scan(r: &mut Reader<'_>, mut pos: u64, restarts: bool) -> Scan {
    // Restart markers count from 0 to 7 and around, from 0 in every scan.
    let mut next_restart = 0xD0u8;
    loop {
        let window = r.window(pos);
        if window.is_empty() {
            return Scan::Broken(pos);
        }
        let Some(i) = window.iter().position(|b| *b == 0xFF) else {
            pos = pos.saturating_add(u64::try_from(window.len()).unwrap_or(u64::MAX));
            continue;
        };
        let at = pos.saturating_add(u64::try_from(i).unwrap_or(u64::MAX));
        let Some(code) = r.byte(at.saturating_add(1)) else {
            return Scan::Broken(at);
        };
        match code {
            // A stuffed FF data byte.
            0x00 => pos = at.saturating_add(2),
            // Fill: the next FF may start a marker.
            0xFF => pos = at.saturating_add(1),
            0xD0..=0xD7 => {
                if !restarts || code != next_restart {
                    return Scan::Broken(at);
                }
                next_restart = if code == 0xD7 {
                    0xD0
                } else {
                    code.saturating_add(1)
                };
                pos = at.saturating_add(2);
            }
            EOI => return Scan::Eoi(at.saturating_add(2)),
            // Tables, the next scan of a progressive picture, the line
            // count, or application data between scans.
            DHT | DAC | SOS | DQT | DNL | DRI | 0xE0..=0xEF | COM => return Scan::Marker(at),
            _ => return Scan::Broken(at),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_headers_are_checked() {
        let good = [8, 0, 16, 0, 16, 3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1];
        assert!(sof_ok(&good));
        let mut zero_width = good;
        zero_width[3..5].copy_from_slice(&[0, 0]);
        assert!(!sof_ok(&zero_width));
        let mut five_components = good;
        five_components[5] = 5;
        assert!(!sof_ok(&five_components));
        let mut bad_sampling = good;
        bad_sampling[7] = 0x51;
        assert!(!sof_ok(&bad_sampling));
        assert!(!sof_ok(&good[..14]));
        assert!(!sof_ok(&[]));
    }

    #[test]
    fn tables_must_fill_their_segment() {
        let mut dht = vec![0x10];
        dht.extend([0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        dht.extend([1, 2]);
        assert!(dht_ok(&dht));
        assert!(!dht_ok(&dht[..18]));
        dht[0] = 0x24;
        assert!(!dht_ok(&dht));
        assert!(!dht_ok(&[]));

        let mut dqt = vec![0x00];
        dqt.extend([1u8; 64]);
        assert!(dqt_ok(&dqt));
        dqt.push(0x11);
        assert!(!dqt_ok(&dqt));
        dqt.extend([1u8; 128]);
        assert!(dqt_ok(&dqt));
        assert!(!dqt_ok(&[0x04]));
    }

    #[test]
    fn marker_classes() {
        for marker in [0x00, 0x01, 0xBF, 0xC8, 0xD0, 0xD7, 0xD8, 0xD9, 0xFF] {
            assert!(!has_length(marker), "{marker:02X}");
        }
        for marker in [0xC0, 0xC4, 0xDA, 0xDB, 0xE0, 0xEF, 0xFE] {
            assert!(has_length(marker), "{marker:02X}");
        }
        assert!(is_sof(0xC0) && is_sof(0xC2) && is_sof(0xCF));
        assert!(!is_sof(0xC4) && !is_sof(0xC8) && !is_sof(0xCC) && !is_sof(0xDA));
    }
}
