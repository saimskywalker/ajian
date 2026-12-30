//! Where a restored file goes below the destination folder.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::path::PathBuf;

use ajian_model::{FoundItem, Origin};

/// Names that Windows reserves for devices, whatever the extension.
const RESERVED: [&str; 30] = [
    "CON",
    "PRN",
    "AUX",
    "NUL",
    "COM1",
    "COM2",
    "COM3",
    "COM4",
    "COM5",
    "COM6",
    "COM7",
    "COM8",
    "COM9",
    "LPT1",
    "LPT2",
    "LPT3",
    "LPT4",
    "LPT5",
    "LPT6",
    "LPT7",
    "LPT8",
    "LPT9",
    "COM\u{b9}",
    "COM\u{b2}",
    "COM\u{b3}",
    "LPT\u{b9}",
    "LPT\u{b2}",
    "LPT\u{b3}",
    "CONIN$",
    "CONOUT$",
];

/// The longest name part kept, in characters.
const MAX_PART: usize = 200;

/// The longest name part kept, in UTF-8 bytes. Linux takes 255, and
/// [`Namer::unique`] may still add a number.
const MAX_PART_BYTES: usize = 240;

/// An ending longer than this is cut like the rest of the name.
const MAX_EXTENSION: usize = 16;

/// Gives every restored file a path of its own below the destination.
///
/// Names and folders come from the source, which is untrusted: every part is
/// made safe for Windows and macOS, and nothing can point outside the
/// destination.
#[derive(Debug, Default)]
pub struct Namer {
    /// Every path given out, with the last number tried for it. Files that
    /// share a name are numbered from there, not from the start.
    used: HashMap<String, u32>,
}

impl Namer {
    /// A namer that has given out no paths yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The relative path for `item`: its original folder and name where
    /// known, otherwise a name built from where it was found. Every call
    /// gives a new path, so asking again gives the next number.
    pub fn path_for(&mut self, item: &FoundItem) -> PathBuf {
        self.path(item, None)
    }

    /// As [`Self::path_for`], for a file that is not whole: `mark` stands in
    /// brackets before the extension, as in `photo (partial).jpg`.
    pub fn marked_path_for(&mut self, item: &FoundItem, mark: &str) -> PathBuf {
        self.path(item, Some(mark))
    }

    fn path(&mut self, item: &FoundItem, mark: Option<&str>) -> PathBuf {
        let mut parts: Vec<String> = Vec::new();
        match (&item.folder, item.origin) {
            (Some(folder), _) => {
                parts.extend(folder.value.split(['/', '\\']).filter_map(safe_part));
            }
            (None, Origin::Carved) => parts.push("Tanpa folder".to_owned()),
            (None, Origin::Filesystem) => {}
        }
        let name = item
            .name
            .as_ref()
            .and_then(|name| safe_part(&name.value))
            .unwrap_or_else(|| fallback_name(item));
        let name = match mark {
            Some(mark) => marked(&name, mark),
            None => name,
        };
        let folder_key = parts.join("/").to_lowercase();
        let unique = self.unique(&folder_key, &name);
        let mut path: PathBuf = parts.iter().collect();
        path.push(unique);
        path
    }

    /// `name`, or `name (2)`, `name (3)` and so on when the folder already
    /// has it. Compared without case, as Windows and macOS do.
    fn unique(&mut self, folder_key: &str, name: &str) -> String {
        let key = |name: &str| format!("{folder_key}/{}", name.to_lowercase());
        let base = key(name);
        let Some(last) = self.used.get(&base) else {
            self.used.insert(base, 1);
            return name.to_owned();
        };
        let mut number = *last;
        loop {
            number = number.saturating_add(1);
            let candidate = match name.rsplit_once('.') {
                Some((stem, extension)) if !stem.is_empty() => {
                    format!("{stem} ({number}).{extension}")
                }
                _ => format!("{name} ({number})"),
            };
            if let Entry::Vacant(free) = self.used.entry(key(&candidate)) {
                free.insert(1);
                self.used.insert(base, number);
                return candidate;
            }
        }
    }
}

/// The mark of a file that is not whole, when the given one is no use.
const MARK: &str = "partial";

/// The longest mark, in characters.
const MAX_MARK: usize = 20;

/// `name` with `mark` in brackets before its extension. The mark is always
/// there: a name too long for both loses some of its own end instead.
fn marked(name: &str, mark: &str) -> String {
    let mark: String = safe_part(mark)
        .unwrap_or_else(|| MARK.to_owned())
        .chars()
        .take(MAX_MARK)
        .collect();
    let mark = format!(" ({mark})");
    let (stem, ending) = match name.rfind('.') {
        Some(dot) if dot > 0 && name.len().saturating_sub(dot) <= MAX_EXTENSION => {
            name.split_at(dot)
        }
        _ => (name, ""),
    };
    let mut chars = mark.chars().count().saturating_add(ending.chars().count());
    let mut bytes = mark.len().saturating_add(ending.len());
    let mut out = String::new();
    for c in stem.chars() {
        chars = chars.saturating_add(1);
        bytes = bytes.saturating_add(c.len_utf8());
        if chars > MAX_PART || bytes > MAX_PART_BYTES {
            break;
        }
        out.push(c);
    }
    out.push_str(&mark);
    out.push_str(ending);
    out
}

/// A name for a file that has none: where it starts, and its format.
fn fallback_name(item: &FoundItem) -> String {
    let offset = item.extents.first().map_or(0, |extent| extent.offset);
    let extension = item
        .format
        .as_deref()
        .and_then(safe_part)
        .unwrap_or_else(|| "bin".to_owned());
    format!("file_{offset:012x}.{extension}")
}

/// One path part made safe, or `None` when nothing usable is left.
pub(crate) fn safe_part(part: &str) -> Option<String> {
    let cleaned: String = part
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let cleaned = shorten(cleaned.trim());
    let cleaned = cleaned.trim().trim_end_matches(['.', ' ']);
    if cleaned.is_empty() {
        return None;
    }
    let stem = cleaned.split('.').next().unwrap_or(cleaned).trim_end();
    if RESERVED
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(stem))
    {
        return Some(format!("_{cleaned}"));
    }
    Some(cleaned.to_owned())
}

/// `name` within [`MAX_PART`] and [`MAX_PART_BYTES`], with its extension kept.
fn shorten(name: &str) -> String {
    let fits = |chars: usize, bytes: usize| chars <= MAX_PART && bytes <= MAX_PART_BYTES;
    if fits(name.chars().count(), name.len()) {
        return name.to_owned();
    }
    let (stem, ending) = match name.rfind('.') {
        Some(dot) if dot > 0 && name.len().saturating_sub(dot) <= MAX_EXTENSION => {
            name.split_at(dot)
        }
        _ => (name, ""),
    };
    let mut chars = ending.chars().count();
    let mut bytes = ending.len();
    let mut short = String::new();
    for c in stem.chars() {
        chars = chars.saturating_add(1);
        bytes = bytes.saturating_add(c.len_utf8());
        if !fits(chars, bytes) {
            break;
        }
        short.push(c);
    }
    short.push_str(ending);
    short
}

#[cfg(test)]
mod tests {
    use super::*;
    use ajian_model::{Extent, Provenance, Sourced, State};

    fn item(folder: Option<&str>, name: Option<&str>, origin: Origin) -> FoundItem {
        let mut item = FoundItem::new(10, vec![Extent::new(0x4000, 10)], origin, State::Deleted);
        item.folder = folder.map(|f| Sourced::new(f.to_owned(), Provenance::Filesystem));
        item.name = name.map(|n| Sourced::new(n.to_owned(), Provenance::Filesystem));
        item
    }

    #[test]
    fn keeps_the_original_folder_and_name() {
        let mut namer = Namer::new();
        let path = namer.path_for(&item(
            Some("DCIM/100MSDCF"),
            Some("DSC001.JPG"),
            Origin::Filesystem,
        ));
        assert_eq!(
            path,
            PathBuf::from("DCIM").join("100MSDCF").join("DSC001.JPG")
        );
    }

    #[test]
    fn a_name_cannot_leave_the_destination() {
        let mut namer = Namer::new();
        let path = namer.path_for(&item(
            Some("../../etc/.."),
            Some("..\\..\\x"),
            Origin::Filesystem,
        ));
        assert_eq!(path, PathBuf::from("etc").join(".._.._x"));
        assert!(
            path.components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
        );
    }

    #[test]
    fn same_name_twice_gets_a_number() {
        let mut namer = Namer::new();
        let first = namer.path_for(&item(Some("A"), Some("a.jpg"), Origin::Filesystem));
        let second = namer.path_for(&item(Some("a"), Some("A.JPG"), Origin::Filesystem));
        let third = namer.path_for(&item(Some("A"), Some("a.jpg"), Origin::Filesystem));
        assert_eq!(first, PathBuf::from("A").join("a.jpg"));
        assert_eq!(second, PathBuf::from("a").join("A (2).JPG"));
        assert_eq!(third, PathBuf::from("A").join("a (3).jpg"));
    }

    #[test]
    fn a_mark_stands_before_the_extension_and_always_fits() {
        let mut namer = Namer::new();
        let mut name = |name: Option<&str>, mark| {
            let path = namer.marked_path_for(&item(Some("A"), name, Origin::Carved), mark);
            path.file_name().unwrap().to_string_lossy().into_owned()
        };
        assert_eq!(name(Some("a.jpg"), "sebagian"), "a (sebagian).jpg");
        assert_eq!(name(Some("a.jpg"), "sebagian"), "a (sebagian) (2).jpg");
        assert_eq!(name(Some("README"), "partial"), "README (partial)");
        assert_eq!(name(Some(".env"), "partial"), ".env (partial)");
        assert_eq!(name(None, "partial"), "file_000000004000 (partial).bin");
        // A mark that is no use is not left out.
        assert_eq!(name(Some("b.jpg"), " "), "b (partial).jpg");
        assert_eq!(name(Some("c.jpg"), "../x"), "c (.._x).jpg");
        for long in ["x".repeat(300), "\u{6587}".repeat(300)] {
            for ending in [".jpg", "", &format!(".{long}")] {
                let marked = name(Some(&format!("{long}{ending}")), "partial");
                assert!(marked.contains(" (partial)"), "{marked}");
                assert!(marked.len() <= MAX_PART_BYTES + 4, "{}", marked.len());
            }
        }
    }

    #[test]
    fn a_numbered_name_that_is_taken_is_skipped() {
        let mut namer = Namer::new();
        let mut name = |name| {
            let path = namer.path_for(&item(None, Some(name), Origin::Filesystem));
            path.to_string_lossy().into_owned()
        };
        assert_eq!(name("a (2).jpg"), "a (2).jpg");
        assert_eq!(name("a.jpg"), "a.jpg");
        assert_eq!(name("a.jpg"), "a (3).jpg");
        assert_eq!(name("A (2).jpg"), "A (2) (2).jpg");
        assert_eq!(name("a.jpg"), "a (4).jpg");
    }

    #[test]
    fn many_files_of_one_name_are_named_in_little_time() {
        let mut namer = Namer::new();
        let same = item(Some("A"), Some("a.jpg"), Origin::Filesystem);
        let start = std::time::Instant::now();
        for _ in 0..100_000 {
            namer.path_for(&same);
            // Counting from the start each time would take hours.
            assert!(start.elapsed().as_secs() < 60);
        }
        let last = namer.path_for(&same);
        assert_eq!(last, PathBuf::from("A").join("a (100001).jpg"));
    }

    #[test]
    fn carved_files_get_a_name_from_their_place() {
        let mut namer = Namer::new();
        let mut carved = item(None, None, Origin::Carved);
        carved.format = Some("jpg".to_owned());
        assert_eq!(
            namer.path_for(&carved),
            PathBuf::from("Tanpa folder").join("file_000000004000.jpg")
        );
    }

    #[test]
    fn long_names_fit_every_filesystem_and_keep_their_ending() {
        let mut namer = Namer::new();
        for letter in ["\u{5199}", "\u{0416}", "a", "\u{1F600}"] {
            let long = item(
                Some(&letter.repeat(400)),
                Some(&format!("{}.JPG", letter.repeat(400))),
                Origin::Filesystem,
            );
            for _ in 0..3 {
                let path = namer.path_for(&long);
                for part in path.iter().map(|part| part.to_string_lossy()) {
                    assert!(part.len() <= 255 && part.chars().count() <= 210);
                }
                assert!(path.to_string_lossy().ends_with(".JPG"));
            }
        }
        // An "extension" that is itself too long is no extension.
        let odd = safe_part(&format!("a.{}", "b".repeat(400)));
        assert_eq!(odd.map(|name| name.len()), Some(MAX_PART));
    }

    #[test]
    fn device_names_and_bad_characters_are_made_safe() {
        assert_eq!(safe_part("CON.txt").as_deref(), Some("_CON.txt"));
        assert_eq!(safe_part("con .txt").as_deref(), Some("_con .txt"));
        assert_eq!(safe_part("LPT\u{b2}").as_deref(), Some("_LPT\u{b2}"));
        assert_eq!(safe_part("a<b>:c?.jpg").as_deref(), Some("a_b__c_.jpg"));
        assert_eq!(safe_part("name. . ").as_deref(), Some("name"));
        assert_eq!(safe_part(" .. "), None);
        assert_eq!(safe_part("a\u{0}b").as_deref(), Some("a_b"));
    }
}
