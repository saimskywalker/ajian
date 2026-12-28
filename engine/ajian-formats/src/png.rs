//! PNG pictures.
//!
//! A PNG file is an 8-byte signature and a list of chunks: a four-byte
//! length, a four-letter type, the data, and a CRC-32 of type and data. The
//! first chunk is IHDR and the last is IEND.
//!
//! [`Format::measure`] checks every chunk including its CRC, which makes the
//! result very reliable: `Complete` ends right after IEND, and `Truncated`
//! gives the start of the first chunk that is cut short, fails its CRC or
//! cannot be where it is. A bad IHDR is `NoMatch`.

use std::sync::LazyLock;

use ajian_io::ReadAt;
use ajian_model::Kind;

use crate::util::{Reader, be32, to_u64};
use crate::{Format, Measure, Metadata, Signature};

/// PNG pictures.
pub(crate) struct Png;

const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// The longest chunk and the largest width or height the format allows.
const MAX_31_BITS: u32 = 0x7FFF_FFFF;

impl Format for Png {
    fn extension(&self) -> &'static str {
        "png"
    }

    fn kind(&self) -> Kind {
        Kind::Photo
    }

    fn signatures(&self) -> &'static [Signature] {
        &[Signature {
            offset: 0,
            bytes: &SIGNATURE,
        }]
    }

    fn measure(&self, source: &dyn ReadAt, start: u64, limit: u64) -> Measure {
        let mut r = Reader::new(source, start, limit);
        if r.peek(0, 8) != Some(&SIGNATURE) {
            return Measure::NoMatch;
        }
        let mut pos = match chunk(&mut r, 8) {
            Some(first) if &first.kind == b"IHDR" && ihdr(&mut r).is_some() => first.end,
            _ => return Measure::NoMatch,
        };
        let mut has_data = false;
        // Every chunk moves forward by at least twelve bytes.
        loop {
            let Some(chunk) = chunk(&mut r, pos) else {
                return Measure::Truncated { valid: pos };
            };
            match &chunk.kind {
                b"IEND" if chunk.len == 0 && has_data => {
                    return Measure::Complete { len: chunk.end };
                }
                b"IEND" | b"IHDR" => return Measure::Truncated { valid: pos },
                b"IDAT" => has_data = true,
                _ => {}
            }
            pos = chunk.end;
        }
    }

    fn metadata(&self, source: &dyn ReadAt, start: u64, len: u64) -> Metadata {
        let mut r = Reader::new(source, start, len);
        let size = ihdr(&mut r);
        Metadata {
            width: size.map(|(width, _)| width),
            height: size.map(|(_, height)| height),
            ..Metadata::default()
        }
    }
}

/// A chunk whose CRC is right.
struct Chunk {
    kind: [u8; 4],
    len: u32,
    /// The first byte after the chunk.
    end: u64,
}

/// Reads and checks the chunk at `pos`.
fn chunk(r: &mut Reader<'_>, pos: u64) -> Option<Chunk> {
    let head = r.peek(pos, 8)?;
    let len = be32(head, 0)?;
    let kind: [u8; 4] = head.get(4..8)?.try_into().ok()?;
    if len > MAX_31_BITS || !kind.iter().all(u8::is_ascii_alphabetic) {
        return None;
    }
    let crc_at = pos.checked_add(8)?.checked_add(u64::from(len))?;
    let end = crc_at.checked_add(4)?;
    if end > r.len() {
        return None;
    }

    // The CRC covers the type and the data.
    let table = &*CRC_TABLE;
    let mut crc = u32::MAX;
    let mut at = pos.checked_add(4)?;
    while at < crc_at {
        let window = r.window(at);
        let left = usize::try_from(crc_at.saturating_sub(at)).unwrap_or(usize::MAX);
        let part = window.get(..left).unwrap_or(window);
        if part.is_empty() {
            return None;
        }
        for byte in part {
            let [low, ..] = crc.to_le_bytes();
            let entry = table.get(usize::from(low ^ byte)).copied().unwrap_or(0);
            crc = entry ^ (crc >> 8);
        }
        at = at.saturating_add(to_u64(part.len()));
    }
    let stored = be32(r.peek(crc_at, 4)?, 0)?;
    (stored == !crc).then_some(Chunk { kind, len, end })
}

/// Width and height from the header chunk, when the signature is there and
/// the header's values are ones the format allows.
fn ihdr(r: &mut Reader<'_>) -> Option<(u32, u32)> {
    let head = r.peek(0, 29)?;
    if !head.starts_with(&SIGNATURE) || head.get(8..16)? != b"\0\0\0\x0DIHDR" {
        return None;
    }
    let (width, height) = (be32(head, 16)?, be32(head, 20)?);
    let &[depth, color, compression, filter, interlace] = head.get(24..29)?.first_chunk()?;
    let depth_ok = match color {
        0 => matches!(depth, 1 | 2 | 4 | 8 | 16),
        3 => matches!(depth, 1 | 2 | 4 | 8),
        2 | 4 | 6 => matches!(depth, 8 | 16),
        _ => false,
    };
    let ok = (1..=MAX_31_BITS).contains(&width)
        && (1..=MAX_31_BITS).contains(&height)
        && depth_ok
        && compression == 0
        && filter == 0
        && interlace <= 1;
    ok.then_some((width, height))
}

/// The CRC-32 table for the polynomial PNG uses (the one of zlib and
/// Ethernet), built on first use.
static CRC_TABLE: LazyLock<[u32; 256]> = LazyLock::new(|| {
    let mut table = [0u32; 256];
    let mut n = 0u32;
    for slot in &mut table {
        let mut c = n;
        for _ in 0..8 {
            c = if c & 1 == 1 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
        *slot = c;
        n = n.wrapping_add(1);
    }
    table
});

#[cfg(test)]
mod tests {
    use ajian_io::MemSource;

    use super::*;

    #[test]
    fn crc_matches_the_reference_value() {
        // The CRC-32 of "IEND" is the one every PNG file ends with.
        let src = MemSource::new(b"\0\0\0\0IEND\xAE\x42\x60\x82".to_vec());
        let mut r = Reader::new(&src, 0, u64::MAX);
        let chunk = chunk(&mut r, 0).unwrap();
        assert_eq!((&chunk.kind, chunk.len, chunk.end), (b"IEND", 0, 12));

        let src = MemSource::new(b"\0\0\0\0IEND\xAE\x42\x60\x83".to_vec());
        assert!(super::chunk(&mut Reader::new(&src, 0, u64::MAX), 0).is_none());
    }
}
