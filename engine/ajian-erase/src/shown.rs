//! Paths for people to read.

use std::path::Path;

/// `path` as text in which nothing is hidden. For display only. Letters that
/// merely look alike, such as an accent written in two ways, stay as they are.
///
/// Characters that are invisible, that look like a plain space, that end a
/// line or that turn the direction of the text are written as `\u{…}`, and so
/// are plain spaces at the end of a name, where nobody sees them. Bytes that
/// are not text are written as `\x{…}`. Backslashes right before such an escape, or before text that
/// looks like one, are doubled, so the two can be told apart. The `\\?\`
/// that Windows puts before a full path is left out.
#[must_use]
pub fn shown(path: &Path) -> String {
    let bytes = path.as_os_str().as_encoded_bytes();
    let bytes = if cfg!(windows) {
        without_verbatim(bytes)
    } else {
        bytes.to_vec()
    };
    let mut out = Shown::default();
    for chunk in bytes.utf8_chunks() {
        let mut rest = chunk.valid().chars();
        while let Some(c) = rest.next() {
            if c == '\\' {
                out.backslashes = out.backslashes.saturating_add(1);
            } else if misleads(c) || (c == ' ' && ends_name(rest.as_str(), chunk.invalid())) {
                out.escape(&c.escape_unicode().to_string());
            } else {
                let like_escape = matches!(c, 'u' | 'x') && rest.as_str().starts_with('{');
                out.flush(like_escape);
                out.text.push(c);
            }
        }
        for byte in chunk.invalid() {
            out.escape(&format!("\\x{{{byte:02x}}}"));
        }
    }
    out.flush(false);
    out.text
}

#[derive(Default)]
struct Shown {
    text: String,
    /// Backslashes that were read and not written yet.
    backslashes: usize,
}

impl Shown {
    fn flush(&mut self, doubled: bool) {
        let times = if doubled { 2 } else { 1 };
        for _ in 0..self.backslashes {
            self.text.push_str(&"\\".repeat(times));
        }
        self.backslashes = 0;
    }

    fn escape(&mut self, escape: &str) {
        self.flush(true);
        self.text.push_str(escape);
    }
}

/// `\\?\C:\a` as `C:\a`, and `\\?\UNC\server\a` as `\\server\a`. Other
/// forms, such as a volume without a letter, only make sense in full.
fn without_verbatim(path: &[u8]) -> Vec<u8> {
    if let Some(share) = path.strip_prefix(br"\\?\UNC\") {
        return [br"\\", share].concat();
    }
    match path.strip_prefix(br"\\?\") {
        Some(rest) if rest.get(1) == Some(&b':') => rest.to_vec(),
        _ => path.to_vec(),
    }
}

/// Whether a space before `rest`, and then `invalid`, is one of those that
/// end a name.
fn ends_name(rest: &str, invalid: &[u8]) -> bool {
    match rest.trim_start_matches(' ').chars().next() {
        Some(next) => std::path::is_separator(next),
        None => invalid.is_empty(),
    }
}

/// Characters that cannot be seen, that look like a plain space or that
/// change how others are shown.
fn misleads(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{A0}' | '\u{AD}' | '\u{34F}' | '\u{61C}' | '\u{115F}' | '\u{1160}'
            | '\u{1680}' | '\u{17B4}' | '\u{17B5}'
            | '\u{180B}'..='\u{180F}' | '\u{2000}'..='\u{200F}' | '\u{2028}'..='\u{202F}'
            | '\u{205F}'..='\u{206F}' | '\u{2800}' | '\u{3000}' | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' | '\u{FFA0}' | '\u{FFF9}'..='\u{FFFB}'
            | '\u{1BCA0}'..='\u{1BCA3}' | '\u{1D173}'..='\u{1D17A}' | '\u{E0000}'..='\u{E0FFF}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invisible_characters_are_written_out() {
        for (name, text) in [
            ("/a/b c é 日本.txt", "/a/b c é 日本.txt"),
            ("a\u{202E}gpj.exe\n", r"a\u{202e}gpj.exe\u{a}"),
            (
                "a\u{200B}b\u{AD}c\u{2028}d\u{2029}",
                r"a\u{200b}b\u{ad}c\u{2028}d\u{2029}",
            ),
            ("a\u{A0}b\u{2003}c\u{202F}d", r"a\u{a0}b\u{2003}c\u{202f}d"),
            ("a\u{1680}\u{205F}\u{3000}", r"a\u{1680}\u{205f}\u{3000}"),
            (
                "a\u{2800}\u{1D173}\u{1D17A}",
                r"a\u{2800}\u{1d173}\u{1d17a}",
            ),
            ("a\u{FEFF}\u{2060}", r"a\u{feff}\u{2060}"),
        ] {
            assert_eq!(shown(Path::new(name)), text);
        }
    }

    #[test]
    fn shorthand_controls_are_written_out() {
        assert_eq!(
            shown(Path::new("a\u{1BCA0}\u{1BCA3}")),
            r"a\u{1bca0}\u{1bca3}"
        );
    }

    #[test]
    fn a_space_at_the_end_of_a_name_is_written_out() {
        for (name, text) in [
            ("/a b/c d.txt", "/a b/c d.txt"),
            ("/a b.txt ", r"/a b.txt\u{20}"),
            ("/a  /b", r"/a\u{20}\u{20}/b"),
            ("/ / b", r"/\u{20}/ b"),
        ] {
            assert_eq!(shown(Path::new(name)), text);
        }
    }

    #[test]
    fn an_escape_and_text_that_looks_like_one_differ() {
        // Every one of these has to look different from the others.
        let names = [
            "\u{202E}",
            r"\u{202e}",
            "\\\u{202E}",
            r"\\u{202e}",
            "\\\\\u{202E}",
            r"\\\u{202e}",
            r"\x{ff}",
            r"\\x{ff}",
        ];
        let texts: std::collections::HashSet<_> =
            names.iter().map(|name| shown(Path::new(name))).collect();
        assert_eq!(texts.len(), names.len(), "{texts:?}");
        assert_eq!(shown(Path::new(r"C:\users\x")), r"C:\users\x");
    }

    #[cfg(unix)]
    #[test]
    fn bytes_that_are_not_text_are_written_out() {
        use std::os::unix::ffi::OsStrExt;
        let name = |bytes| shown(Path::new(std::ffi::OsStr::from_bytes(bytes)));
        assert_eq!(name(b"a\xFF"), r"a\x{ff}");
        assert_eq!(name(b"a \xFF "), r"a \x{ff}\u{20}");
        assert_eq!(name(br"a\x{ff}"), r"a\\x{ff}");
        assert_eq!(name("a\u{FFFD}".as_bytes()), "a\u{FFFD}");
    }

    #[test]
    fn the_prefix_of_windows_is_left_out() {
        for (path, text) in [
            (r"\\?\C:\a\b.txt", r"C:\a\b.txt"),
            (r"\\?\UNC\server\share\a", r"\\server\share\a"),
            (r"\\?\Volume{0}\a", r"\\?\Volume{0}\a"),
            (r"C:\a", r"C:\a"),
        ] {
            assert_eq!(without_verbatim(path.as_bytes()), text.as_bytes());
        }
    }
}
