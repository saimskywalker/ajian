//! The few EXIF fields Ajian reads: camera make and model, which way up the
//! photo is, and when it was taken. Where it was taken is left alone.
//!
//! EXIF is a TIFF structure: a header that gives the byte order and the
//! offset of the first directory (IFD0), and directories of 12-byte entries.
//! Only IFD0 and the Exif directory it points to are read, each once, so
//! offsets that point back at themselves cannot cause a loop.

use crate::time::{Stamp, millis, offset};
use crate::util::clean;

/// The most entries read from one directory.
const MAX_ENTRIES: usize = 512;
/// The longest text value read.
const MAX_TEXT: usize = 256;

const TAG_MAKE: u16 = 0x010F;
const TAG_MODEL: u16 = 0x0110;
const TAG_ORIENTATION: u16 = 0x0112;
const TAG_EXIF_IFD: u16 = 0x8769;
const TAG_DATE_TIME_ORIGINAL: u16 = 0x9003;
const TAG_OFFSET_TIME_ORIGINAL: u16 = 0x9011;
const TAG_SUB_SEC_TIME_ORIGINAL: u16 = 0x9291;
const TYPE_ASCII: u16 = 2;
const TYPE_SHORT: u16 = 3;
const TYPE_LONG: u16 = 4;

/// What was found in an EXIF block.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Exif {
    /// The camera maker.
    pub(crate) make: Option<String>,
    /// The camera model.
    pub(crate) model: Option<String>,
    /// How to turn the picture to show it upright: 1 to 8, as EXIF counts.
    pub(crate) orientation: Option<u16>,
    /// When the photo was taken, by the camera's clock.
    pub(crate) taken: Option<Stamp>,
}

impl Exif {
    /// Make and model as one name. Many cameras repeat the make in the
    /// model ("Canon", "Canon EOS 5D"); it is then given once.
    pub(crate) fn device(&self) -> Option<String> {
        match (&self.make, &self.model) {
            (Some(make), Some(model)) => {
                let repeats = model
                    .to_ascii_lowercase()
                    .starts_with(&make.to_ascii_lowercase());
                Some(if repeats {
                    model.clone()
                } else {
                    format!("{make} {model}")
                })
            }
            (Some(one), None) | (None, Some(one)) => Some(one.clone()),
            (None, None) => None,
        }
    }
}

/// A TIFF block and its byte order.
struct Tiff<'a> {
    data: &'a [u8],
    little: bool,
}

/// One directory entry.
struct Entry {
    tag: u16,
    kind: u16,
    count: u32,
    /// Where the 4-byte value field is.
    field: usize,
}

impl Tiff<'_> {
    fn u16(&self, at: usize) -> Option<u16> {
        let bytes = self.data.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if self.little {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        })
    }

    fn u32(&self, at: usize) -> Option<u32> {
        let bytes = self.data.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(if self.little {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        })
    }

    /// The entries of the directory at `offset` that lie inside the block.
    fn entries(&self, offset: u32) -> Vec<Entry> {
        let Ok(offset) = usize::try_from(offset) else {
            return Vec::new();
        };
        let count = usize::from(self.u16(offset).unwrap_or(0)).min(MAX_ENTRIES);
        let mut entries = Vec::new();
        for i in 0..count {
            let at = i
                .checked_mul(12)
                .and_then(|n| n.checked_add(offset))
                .and_then(|n| n.checked_add(2));
            let Some(at) = at else { break };
            let (Some(tag), Some(kind), Some(count)) = (
                self.u16(at),
                self.u16(at.saturating_add(2)),
                self.u32(at.saturating_add(4)),
            ) else {
                break;
            };
            // The value field must be there too.
            let field = at.saturating_add(8);
            if self.u32(field).is_none() {
                break;
            }
            entries.push(Entry {
                tag,
                kind,
                count,
                field,
            });
        }
        entries
    }

    /// The bytes of a text value, up to its first NUL.
    fn text(&self, entry: &Entry) -> Option<&[u8]> {
        if entry.kind != TYPE_ASCII {
            return None;
        }
        let count = usize::try_from(entry.count).ok()?.min(MAX_TEXT);
        // Up to four bytes are stored in the entry itself.
        let at = if count <= 4 {
            entry.field
        } else {
            usize::try_from(self.u32(entry.field)?).ok()?
        };
        let bytes = self.data.get(at..at.checked_add(count)?)?;
        let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
        bytes.get(..end)
    }

    fn string(&self, entry: &Entry) -> Option<String> {
        clean(&String::from_utf8_lossy(self.text(entry)?))
    }
}

/// Reads the fields from a TIFF block: what follows `Exif\0\0` in a JPEG
/// APP1 segment.
pub(crate) fn parse(data: &[u8]) -> Exif {
    let mut exif = Exif::default();
    let little = match data.get(..4) {
        Some([b'I', b'I', 0x2A, 0]) => true,
        Some([b'M', b'M', 0, 0x2A]) => false,
        _ => return exif,
    };
    let tiff = Tiff { data, little };
    let Some(ifd0) = tiff.u32(4) else {
        return exif;
    };

    let mut exif_ifd = None;
    for entry in tiff.entries(ifd0) {
        match entry.tag {
            TAG_MAKE if exif.make.is_none() => exif.make = tiff.string(&entry),
            TAG_MODEL if exif.model.is_none() => exif.model = tiff.string(&entry),
            TAG_ORIENTATION if entry.kind == TYPE_SHORT => {
                exif.orientation = tiff.u16(entry.field).filter(|o| (1..=8).contains(o));
            }
            TAG_EXIF_IFD if entry.kind == TYPE_LONG && entry.count == 1 => {
                exif_ifd = tiff.u32(entry.field);
            }
            _ => {}
        }
    }
    if let Some(at) = exif_ifd {
        let entries = tiff.entries(at);
        let text = |tag| tiff.text(entries.iter().find(|entry| entry.tag == tag)?);
        exif.taken = text(TAG_DATE_TIME_ORIGINAL)
            .and_then(Stamp::parse)
            .map(|taken| Stamp {
                // Some programs put both into the date itself.
                millis: text(TAG_SUB_SEC_TIME_ORIGINAL)
                    .and_then(millis)
                    .or(taken.millis),
                offset: text(TAG_OFFSET_TIME_ORIGINAL)
                    .and_then(offset)
                    .or(taken.offset),
                ..taken
            });
    }
    exif
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_make_is_not_repeated() {
        let device = |make: &str, model: &str| {
            Exif {
                make: Some(make.into()),
                model: Some(model.into()),
                ..Exif::default()
            }
            .device()
        };
        assert_eq!(
            device("Canon", "Canon EOS 5D").as_deref(),
            Some("Canon EOS 5D")
        );
        assert_eq!(device("SONY", "ILCE-7M3").as_deref(), Some("SONY ILCE-7M3"));
        assert_eq!(Exif::default().device(), None);
    }

    /// A little-endian block: the orientation, and an Exif directory with a
    /// date, an offset and a fraction.
    fn block(orientation: u16, date: &[u8; 20], offset: &[u8; 7]) -> Vec<u8> {
        let entry = |tag: u16, kind: u16, count: u32, value: [u8; 4]| {
            let (tag, kind) = (tag.to_le_bytes(), kind.to_le_bytes());
            [&tag[..], &kind, &count.to_le_bytes(), &value].concat()
        };
        let [low, high] = orientation.to_le_bytes();
        [
            &b"II*\0\x08\0\0\0\x02\0"[..],
            &entry(TAG_ORIENTATION, TYPE_SHORT, 1, [low, high, 0, 0]),
            &entry(TAG_EXIF_IFD, TYPE_LONG, 1, [38, 0, 0, 0]),
            &[0; 4],
            &[3, 0],
            &entry(TAG_DATE_TIME_ORIGINAL, TYPE_ASCII, 20, [80, 0, 0, 0]),
            &entry(TAG_OFFSET_TIME_ORIGINAL, TYPE_ASCII, 7, [100, 0, 0, 0]),
            &entry(TAG_SUB_SEC_TIME_ORIGINAL, TYPE_ASCII, 3, *b"45\0\0"),
            &[0; 4],
            date,
            offset,
        ]
        .concat()
    }

    #[test]
    fn the_date_comes_with_its_fraction_and_offset() {
        let exif = parse(&block(6, b"2024:08:17 14:03:22\0", b"+07:00\0"));
        assert_eq!(exif.orientation, Some(6));
        let taken = exif.taken.unwrap();
        assert_eq!(taken.civil(), [2024, 8, 17, 14, 3, 22]);
        assert_eq!((taken.millis, taken.offset), (Some(450), Some(420)));
        // An offset of spaces is none, and there are eight orientations.
        let exif = parse(&block(9, b"2024:08:17 14:03:22\0", b"   :  \0"));
        assert_eq!(exif.orientation, None);
        assert_eq!(exif.taken.unwrap().offset, None);
        // No date, no fraction of one.
        let exif = parse(&block(1, b"1904:01:01 00:00:00\0", b"+07:00\0"));
        assert_eq!(exif.taken, None);
    }

    #[test]
    fn not_tiff_gives_nothing() {
        assert_eq!(parse(b""), Exif::default());
        assert_eq!(parse(b"II*"), Exif::default());
        assert_eq!(parse(b"XX*\0\x08\0\0\0"), Exif::default());
        assert_eq!(parse(b"MM\0*\xFF\xFF\xFF\xFF"), Exif::default());
    }
}
