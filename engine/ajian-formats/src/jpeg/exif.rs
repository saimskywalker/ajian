//! The few EXIF fields Ajian shows: camera make and model, and when the
//! photo was taken.
//!
//! EXIF is a TIFF structure: a header that gives the byte order and the
//! offset of the first directory (IFD0), and directories of 12-byte entries.
//! Only IFD0 and the Exif directory it points to are read, each once, so
//! offsets that point back at themselves cannot cause a loop.

/// The most entries read from one directory.
const MAX_ENTRIES: usize = 512;
/// The longest text value read.
const MAX_TEXT: usize = 256;

const TAG_MAKE: u16 = 0x010F;
const TAG_MODEL: u16 = 0x0110;
const TAG_EXIF_IFD: u16 = 0x8769;
const TAG_DATE_TIME_ORIGINAL: u16 = 0x9003;
const TYPE_ASCII: u16 = 2;
const TYPE_LONG: u16 = 4;

/// What was found in an EXIF block.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Exif {
    /// The camera maker.
    pub(crate) make: Option<String>,
    /// The camera model.
    pub(crate) model: Option<String>,
    /// When the photo was taken, in Unix seconds, read as UTC.
    pub(crate) taken: Option<i64>,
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
        let text: String = String::from_utf8_lossy(self.text(entry)?)
            .chars()
            .filter(|c| !c.is_control() && *c != char::REPLACEMENT_CHARACTER)
            .collect();
        let text = text.trim();
        (!text.is_empty()).then(|| text.to_owned())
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
            TAG_EXIF_IFD if entry.kind == TYPE_LONG && entry.count == 1 => {
                exif_ifd = tiff.u32(entry.field);
            }
            _ => {}
        }
    }
    if let Some(offset) = exif_ifd {
        exif.taken = tiff
            .entries(offset)
            .iter()
            .find(|entry| entry.tag == TAG_DATE_TIME_ORIGINAL)
            .and_then(|entry| tiff.text(entry))
            .and_then(unix_seconds);
    }
    exif
}

/// Reads `YYYY:MM:DD HH:MM:SS` as a UTC time. Cameras that have no clock set
/// write zeros or spaces, which is not a date.
fn unix_seconds(text: &[u8]) -> Option<i64> {
    let number = |from: usize, len: usize| -> Option<i64> {
        let digits = text.get(from..from.checked_add(len)?)?;
        digits.iter().try_fold(0i64, |n, b| {
            b.is_ascii_digit().then(|| {
                n.checked_mul(10)?
                    .checked_add(i64::from(b.wrapping_sub(b'0')))
            })?
        })
    };
    let (year, month, day) = (number(0, 4)?, number(5, 2)?, number(8, 2)?);
    let (hour, minute, second) = (number(11, 2)?, number(14, 2)?, number(17, 2)?);
    let sane = (1900..=9999).contains(&year)
        && (1..=12).contains(&month)
        && (1..=31).contains(&day)
        && hour < 24
        && minute < 60
        && second <= 60;
    if !sane {
        return None;
    }
    let seconds = hour
        .checked_mul(60)?
        .checked_add(minute)?
        .checked_mul(60)?
        .checked_add(second)?;
    days_from_civil(year, month, day)?
        .checked_mul(86_400)?
        .checked_add(seconds)
}

/// Days from 1970-01-01 to the given date in the Gregorian calendar.
fn days_from_civil(year: i64, month: i64, day: i64) -> Option<i64> {
    // Count years from March, so that the leap day is the last day of a year.
    let year = if month <= 2 {
        year.checked_sub(1)?
    } else {
        year
    };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let month_from_march = if month > 2 {
        month.checked_sub(3)?
    } else {
        month.checked_add(9)?
    };
    let day_of_year = month_from_march
        .checked_mul(153)?
        .checked_add(2)?
        .checked_div(5)?
        .checked_add(day)?
        .checked_sub(1)?;
    let day_of_era = year_of_era
        .checked_mul(365)?
        .checked_add(year_of_era.checked_div(4)?)?
        .checked_sub(year_of_era.checked_div(100)?)?
        .checked_add(day_of_year)?;
    era.checked_mul(146_097)?
        .checked_add(day_of_era)?
        .checked_sub(719_468)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_become_unix_seconds() {
        assert_eq!(unix_seconds(b"1970:01:01 00:00:00"), Some(0));
        assert_eq!(unix_seconds(b"2000:03:01 00:00:00"), Some(951_868_800));
        assert_eq!(unix_seconds(b"2024:02:29 12:34:56"), Some(1_709_210_096));
        assert_eq!(unix_seconds(b"1969:12:31 23:59:59"), Some(-1));
    }

    #[test]
    fn unset_or_broken_dates_are_not_dates() {
        assert_eq!(unix_seconds(b"0000:00:00 00:00:00"), None);
        assert_eq!(unix_seconds(b"    :  :     :  :  "), None);
        assert_eq!(unix_seconds(b"2024:13:01 00:00:00"), None);
        assert_eq!(unix_seconds(b"2024:01:01 25:00:00"), None);
        assert_eq!(unix_seconds(b"2024:01:01"), None);
        assert_eq!(unix_seconds(b""), None);
    }

    #[test]
    fn the_make_is_not_repeated() {
        let device = |make: &str, model: &str| {
            Exif {
                make: Some(make.into()),
                model: Some(model.into()),
                taken: None,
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

    #[test]
    fn not_tiff_gives_nothing() {
        assert_eq!(parse(b""), Exif::default());
        assert_eq!(parse(b"II*"), Exif::default());
        assert_eq!(parse(b"XX*\0\x08\0\0\0"), Exif::default());
        assert_eq!(parse(b"MM\0*\xFF\xFF\xFF\xFF"), Exif::default());
    }
}
