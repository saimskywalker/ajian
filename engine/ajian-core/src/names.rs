//! Where a restored file goes below the destination folder.

use std::collections::HashSet;
use std::path::PathBuf;

use ajian_model::{FoundItem, Origin};

/// Names that Windows reserves for devices, whatever the extension.
const RESERVED: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// The longest name part kept, in characters.
const MAX_PART: usize = 200;

/// Gives every restored file a path of its own below the destination.
///
/// Names and folders come from the source, which is untrusted: every part is
/// made safe for Windows and macOS, and nothing can point outside the
/// destination.
#[derive(Debug, Default)]
pub struct Namer {
    used: HashSet<String>,
}

impl Namer {
    /// A namer that has given out no paths yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The relative path for `item`: its original folder and name where
    /// known, otherwise a name built from where it was found.
    pub fn path_for(&mut self, item: &FoundItem) -> PathBuf {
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
        let folder_key = parts.join("/").to_lowercase();
        let unique = self.unique(&folder_key, &name);
        let mut path: PathBuf = parts.iter().collect();
        path.push(unique);
        path
    }

    /// `name`, or `name (2)`, `name (3)` and so on when the folder already
    /// has it. Compared without case, as Windows and macOS do.
    fn unique(&mut self, folder_key: &str, name: &str) -> String {
        let mut candidate = name.to_owned();
        let mut number = 1u32;
        loop {
            let key = format!("{folder_key}/{}", candidate.to_lowercase());
            if self.used.insert(key) {
                return candidate;
            }
            number = number.saturating_add(1);
            candidate = match name.rsplit_once('.') {
                Some((stem, extension)) if !stem.is_empty() => {
                    format!("{stem} ({number}).{extension}")
                }
                _ => format!("{name} ({number})"),
            };
        }
    }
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
fn safe_part(part: &str) -> Option<String> {
    let cleaned: String = part
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .take(MAX_PART)
        .collect();
    let cleaned = cleaned.trim().trim_end_matches(['.', ' ']);
    if cleaned.is_empty() {
        return None;
    }
    let stem = cleaned.split('.').next().unwrap_or(cleaned);
    if RESERVED
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(stem))
    {
        return Some(format!("_{cleaned}"));
    }
    Some(cleaned.to_owned())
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
    fn device_names_and_bad_characters_are_made_safe() {
        assert_eq!(safe_part("CON.txt").as_deref(), Some("_CON.txt"));
        assert_eq!(safe_part("a<b>:c?.jpg").as_deref(), Some("a_b__c_.jpg"));
        assert_eq!(safe_part("name. . ").as_deref(), Some("name"));
        assert_eq!(safe_part(" .. "), None);
        assert_eq!(safe_part("a\u{0}b").as_deref(), Some("a_b"));
    }
}
