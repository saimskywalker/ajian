//! What a file without a name says about itself: dates, camera and a name.

use ajian_carve::ExtentReader;
use ajian_formats::{Metadata, Stamp};
use ajian_io::ReadAt;
use ajian_model::{FoundItem, Kind, Provenance, Sourced};

use crate::names::safe_part;
use crate::starts_like;

/// The longest title and the longest camera in a name, in characters.
const MAX_TITLE: usize = 100;
const MAX_DEVICE: usize = 60;

/// Fills in what is not known about `item` from its own contents. What the
/// filesystem said is never replaced.
///
/// Only the parts of the file that hold such facts are read; each format
/// bounds how much that is.
pub(crate) fn describe(source: &dyn ReadAt, item: &mut FoundItem) {
    let reader = ExtentReader::new(source, &item.extents, item.size);
    // The recorded extension may be a more specific one (`docx` from a ZIP
    // archive), so the format is found by how the file starts.
    let format = ajian_formats::all()
        .iter()
        .find(|format| starts_like(&reader, **format));
    let Some(format) = format else {
        return;
    };
    let meta = format.metadata(&reader, 0, item.size);
    if item.name.is_none() {
        item.name = derived_name(item, &meta).map(|n| Sourced::new(n, Provenance::Derived));
    }
    let from_content = |stamp: Stamp| Sourced::new(stamp.seconds, Provenance::Content);
    if item.modified.is_none()
        && let Some(stamp) = meta.taken.or(meta.modified)
    {
        item.modified = Some(from_content(stamp));
        item.modified_offset = stamp.offset;
    }
    if item.created.is_none()
        && let Some(stamp) = meta.created
    {
        item.created = Some(from_content(stamp));
        item.created_offset = stamp.offset;
    }
    if item.device.is_none() {
        let device = meta.device.as_deref();
        item.device = device
            .and_then(|device| plain(device, MAX_DEVICE))
            .map(|device| Sourced::new(device, Provenance::Content));
    }
}

/// A name built from what the file records: the date and the camera of a
/// photo or recording, the title of a document or else its date. `None` when
/// the file records neither.
///
/// The time is the one the file gives, whatever its zone. The same contents
/// always give the same name; [`crate::Namer`] keeps equal ones apart.
fn derived_name(item: &FoundItem, meta: &Metadata) -> Option<String> {
    let extension = item.format.as_deref()?;
    let date = meta.taken.or(meta.modified).or(meta.created).map(clock);
    let stem = if item.kind == Kind::Document {
        let title = meta.title.as_deref().map(|title| {
            // Some programs put the whole file name in the title.
            let ending = format!(".{extension}");
            let at = title.len().saturating_sub(ending.len());
            match title.split_at_checked(at) {
                Some((stem, end)) if end.eq_ignore_ascii_case(&ending) => stem,
                _ => title,
            }
        });
        title.and_then(|title| plain(title, MAX_TITLE)).or(date)?
    } else {
        match meta.device.as_deref().and_then(|d| plain(d, MAX_DEVICE)) {
            Some(device) => format!("{} {device}", date?),
            None => date?,
        }
    };
    safe_part(&format!("{stem}.{extension}"))
}

/// `2024-08-17 14.03.22`. Windows allows no colons in names.
fn clock(stamp: Stamp) -> String {
    let [year, month, day, hour, minute, second] = stamp.civil();
    format!("{year:04}-{month:02}-{day:02} {hour:02}.{minute:02}.{second:02}")
}

/// `text` as one line that reads as what it is, at most `max` characters
/// long: without characters that turn the direction of the text or that
/// nobody can see, and without dots in front, which would hide the file.
/// `None` when no letter or digit is left.
fn plain(text: &str, max: usize) -> Option<String> {
    let visible: String = text
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| !c.is_control() && !misleads(*c))
        .collect();
    let line = visible.split(' ').filter(|word| !word.is_empty());
    let line = line.collect::<Vec<_>>().join(" ");
    let line: String = line
        .trim_start_matches(['.', ' '])
        .chars()
        .take(max)
        .collect();
    let line = line.trim_end();
    line.chars()
        .any(char::is_alphanumeric)
        .then(|| line.to_owned())
}

/// Marks that change the direction of text, and characters without a shape.
/// The two joiners (U+200C and U+200D) stay: Persian and emoji need them.
const fn misleads(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{061C}' | '\u{115F}' | '\u{1160}' | '\u{180E}' | '\u{200B}'
        | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}'
        | '\u{3164}' | '\u{FEFF}' | '\u{FFA0}' | '\u{FFF0}'..='\u{FFFF}'
        | '\u{E0000}'..='\u{E0FFF}')
}

#[cfg(test)]
mod tests {
    use super::*;
    use ajian_model::{Origin, State};

    fn name(kind: Kind, format: &str, meta: &Metadata) -> Option<String> {
        let mut item = FoundItem::new(1, vec![], Origin::Carved, State::Deleted);
        item.kind = kind;
        item.format = Some(format.to_owned());
        derived_name(&item, meta)
    }

    fn at(seconds: i64) -> Option<Stamp> {
        Some(Stamp {
            seconds,
            millis: Some(450),
            offset: Some(420),
        })
    }

    fn titled(title: &str) -> Option<String> {
        let meta = Metadata {
            title: Some(title.to_owned()),
            ..Metadata::default()
        };
        name(Kind::Document, "pdf", &meta)
    }

    #[test]
    fn photos_are_named_by_date_and_camera() {
        let mut meta = Metadata {
            taken: at(1_723_903_402),
            device: Some("Canon EOS R6".to_owned()),
            ..Metadata::default()
        };
        let photo = |meta: &Metadata| name(Kind::Photo, "jpg", meta);
        assert_eq!(
            photo(&meta).as_deref(),
            Some("2024-08-17 14.03.22 Canon EOS R6.jpg")
        );
        meta.device = Some(" ../..\\a:b\u{202E}gpj\n ".to_owned());
        assert_eq!(
            photo(&meta).as_deref(),
            Some("2024-08-17 14.03.22 _.._a_bgpj.jpg")
        );
        meta.device = None;
        assert_eq!(photo(&meta).as_deref(), Some("2024-08-17 14.03.22.jpg"));
        // A camera alone would give a thousand files one name.
        meta.device = Some("Canon EOS R6".to_owned());
        meta.taken = None;
        assert_eq!(photo(&meta), None);
    }

    #[test]
    fn documents_are_named_by_title_or_else_by_date() {
        let mut meta = Metadata {
            title: Some("Laporan  akhir\t2024".to_owned()),
            created: at(1_723_903_402),
            ..Metadata::default()
        };
        let document = |meta: &Metadata| name(Kind::Document, "pdf", meta);
        assert_eq!(document(&meta).as_deref(), Some("Laporan akhir 2024.pdf"));
        meta.title = Some("...".to_owned());
        assert_eq!(document(&meta).as_deref(), Some("2024-08-17 14.03.22.pdf"));
        meta.created = None;
        assert_eq!(document(&meta), None);
    }

    #[test]
    fn a_title_cannot_make_a_dangerous_name() {
        for (title, expected) in [
            ("laporan.PDF", "laporan.pdf"),
            ("a/b\\c:d|e?.pdf", "a_b_c_d_e_.pdf"),
            ("..hidden", "hidden.pdf"),
            ("._foto", "_foto.pdf"),
            ("CON", "_CON.pdf"),
            ("nul ", "_nul.pdf"),
            ("aux.h", "_aux.h.pdf"),
            ("com\u{b9}", "_com\u{b9}.pdf"),
            ("invoice\u{202E}fdp.exe", "invoicefdp.exe.pdf"),
            ("a\u{2028}b\u{0}c\u{200B}d", "a bcd.pdf"),
        ] {
            assert_eq!(titled(title).as_deref(), Some(expected), "{title:?}");
        }
        for nothing in ["", ".pdf", " . ", "\u{202E}\u{200B}", "???", "\u{3164}"] {
            assert_eq!(titled(nothing), None, "{nothing:?}");
        }
        for letter in ["a", "\u{5199}", "\u{1F600}9"] {
            let long = titled(&letter.repeat(5000)).unwrap();
            assert!(long.len() <= 240 && long.ends_with(".pdf"), "{long}");
        }
    }
}
