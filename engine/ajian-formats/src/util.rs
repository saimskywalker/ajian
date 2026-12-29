//! Helpers shared by the format modules: a buffered reader over the bytes one
//! file may occupy, and checked reads of integers from a slice.

use ajian_io::ReadAt;

/// How many bytes the reader fetches from the source at a time. It is also
/// the largest piece [`Reader::peek`] can return, and is larger than any
/// JPEG segment.
const BUF_LEN: usize = 64 * 1024;

/// What [`Reader::window`] tries to have ready, so that scanning code is not
/// handed the last few bytes of the buffer over and over.
const WINDOW_MIN: usize = 4096;

/// Reads the bytes of one candidate file through a buffer.
///
/// Positions are counted from the start of the file. Nothing at or past the
/// limit is ever read, and a read error looks like the end of the data.
pub(crate) struct Reader<'a> {
    source: &'a dyn ReadAt,
    start: u64,
    len: u64,
    buf: Vec<u8>,
    buf_pos: u64,
}

impl<'a> Reader<'a> {
    /// A reader for the file at `start` that may use at most `limit` bytes.
    pub(crate) fn new(source: &'a dyn ReadAt, start: u64, limit: u64) -> Self {
        let len = limit.min(source.size().saturating_sub(start));
        Self {
            source,
            start,
            len,
            buf: Vec::new(),
            buf_pos: 0,
        }
    }

    /// How many bytes are available: the limit, or less when the source ends
    /// first.
    pub(crate) fn len(&self) -> u64 {
        self.len
    }

    /// Exactly `n` bytes at `pos`, or `None` when they are not all there.
    /// `n` may be at most 64 KiB.
    pub(crate) fn peek(&mut self, pos: u64, n: usize) -> Option<&[u8]> {
        if !self.holds(pos, n) {
            self.fill(pos);
        }
        let from = self.buffered(pos)?;
        self.buf.get(from..from.checked_add(n)?)
    }

    /// The byte at `pos`.
    pub(crate) fn byte(&mut self, pos: u64) -> Option<u8> {
        self.peek(pos, 1).and_then(|b| b.first().copied())
    }

    /// The bytes ready at `pos`, for scanning. Empty only at the end of the
    /// data; shorter than 4 KiB only close to it.
    pub(crate) fn window(&mut self, pos: u64) -> &[u8] {
        if !self.holds(pos, WINDOW_MIN) && !self.holds_to_end(pos) {
            self.fill(pos);
        }
        self.buffered(pos)
            .and_then(|from| self.buf.get(from..))
            .unwrap_or(&[])
    }

    /// At most `n` bytes at `pos`: fewer close to the end of the data.
    pub(crate) fn upto(&mut self, pos: u64, n: usize) -> &[u8] {
        let n = usize::try_from(self.len.saturating_sub(pos)).map_or(n, |left| left.min(n));
        self.peek(pos, n).unwrap_or(&[])
    }

    /// Where `needle` first starts in `from..to`, when all of it lies in
    /// that range.
    pub(crate) fn find(&mut self, from: u64, to: u64, needle: &[u8]) -> Option<u64> {
        let to = to.min(self.len);
        let overlap = needle.len().saturating_sub(1);
        let mut pos = from;
        while pos < to {
            let window = self.window(pos);
            let left = usize::try_from(to.saturating_sub(pos)).unwrap_or(usize::MAX);
            let window = window.get(..left).unwrap_or(window);
            if window.len() < needle.len() {
                return None;
            }
            if let Some(i) = find(window, needle) {
                return Some(pos.saturating_add(to_u64(i)));
            }
            pos = pos.saturating_add(to_u64(window.len().saturating_sub(overlap).max(1)));
        }
        None
    }

    /// Where `pos` is in the buffer, when it is at or after its first byte.
    fn buffered(&self, pos: u64) -> Option<usize> {
        usize::try_from(pos.checked_sub(self.buf_pos)?).ok()
    }

    fn holds(&self, pos: u64, n: usize) -> bool {
        self.buffered(pos)
            .and_then(|from| from.checked_add(n))
            .is_some_and(|end| end <= self.buf.len())
    }

    /// Whether the buffer covers everything from `pos` to the end of the data.
    fn holds_to_end(&self, pos: u64) -> bool {
        pos >= self.buf_pos && self.buf_pos.saturating_add(to_u64(self.buf.len())) >= self.len
    }

    fn fill(&mut self, pos: u64) {
        self.buf.clear();
        self.buf_pos = pos;
        let left = self.len.saturating_sub(pos);
        let want = usize::try_from(left).map_or(BUF_LEN, |left| left.min(BUF_LEN));
        let Some(at) = self.start.checked_add(pos) else {
            return;
        };
        self.buf.resize(want, 0);
        let mut done = 0usize;
        while done < want {
            let Some(rest) = self.buf.get_mut(done..) else {
                break;
            };
            let Some(offset) = at.checked_add(to_u64(done)) else {
                break;
            };
            match self.source.read_at(offset, rest) {
                Ok(n) if n > 0 => done = done.saturating_add(n).min(want),
                _ => break,
            }
        }
        self.buf.truncate(done);
    }
}

/// Widens a length to `u64`. Lossless on every platform Ajian supports.
pub(crate) fn to_u64(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// Where `needle` first starts in `hay`.
pub(crate) fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Where `needle` last starts in `hay`.
pub(crate) fn rfind(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return None;
    }
    hay.windows(needle.len()).rposition(|w| w == needle)
}

/// Text from a file without control characters and without the marks that
/// stand for damaged ones. `None` when nothing is left.
pub(crate) fn clean(text: &str) -> Option<String> {
    let text: String = text
        .chars()
        .filter(|c| !c.is_control() && *c != char::REPLACEMENT_CHARACTER)
        .collect();
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// `N` bytes of `bytes` at `at`.
fn array<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
    bytes.get(at..at.checked_add(N)?)?.try_into().ok()
}

/// A big-endian `u16` at `at`.
pub(crate) fn be16(bytes: &[u8], at: usize) -> Option<u16> {
    array(bytes, at).map(u16::from_be_bytes)
}

/// A big-endian `u32` at `at`.
pub(crate) fn be32(bytes: &[u8], at: usize) -> Option<u32> {
    array(bytes, at).map(u32::from_be_bytes)
}

/// A little-endian `u16` at `at`.
pub(crate) fn le16(bytes: &[u8], at: usize) -> Option<u16> {
    array(bytes, at).map(u16::from_le_bytes)
}

/// A little-endian `u32` at `at`.
pub(crate) fn le32(bytes: &[u8], at: usize) -> Option<u32> {
    array(bytes, at).map(u32::from_le_bytes)
}

/// A little-endian `u64` at `at`.
pub(crate) fn le64(bytes: &[u8], at: usize) -> Option<u64> {
    array(bytes, at).map(u64::from_le_bytes)
}

#[cfg(test)]
#[allow(clippy::arithmetic_side_effects, clippy::cast_possible_truncation)]
mod tests {
    use ajian_io::MemSource;

    use super::*;

    fn source(len: usize) -> MemSource {
        MemSource::new((0..len).map(|i| (i % 251) as u8).collect())
    }

    #[test]
    fn peek_stays_inside_the_limit() {
        let src = source(1000);
        let mut r = Reader::new(&src, 100, 50);
        assert_eq!(r.len(), 50);
        assert_eq!(r.peek(0, 2), Some(&[100u8, 101][..]));
        assert_eq!(r.peek(48, 2), Some(&[148u8, 149][..]));
        assert_eq!(r.peek(49, 2), None);
        assert_eq!(r.byte(50), None);
        assert!(r.window(50).is_empty());
        assert_eq!(r.upto(45, 100).len(), 5);
    }

    #[test]
    fn the_source_ending_first_shortens_the_file() {
        let src = source(10);
        assert_eq!(Reader::new(&src, 4, 100).len(), 6);
        assert_eq!(Reader::new(&src, 40, 100).len(), 0);
        assert_eq!(Reader::new(&src, u64::MAX, u64::MAX).byte(0), None);
    }

    #[test]
    fn windows_cover_a_file_larger_than_the_buffer() {
        let len = 3 * BUF_LEN + 17;
        let src = source(len);
        let mut r = Reader::new(&src, 0, u64::MAX);
        let mut pos = 0u64;
        loop {
            let w = r.window(pos);
            if w.is_empty() {
                break;
            }
            assert_eq!(w[0], (pos % 251) as u8);
            pos += w.len() as u64;
        }
        assert_eq!(pos, len as u64);
        // Going back works too.
        assert_eq!(r.byte(5), Some(5));
    }

    #[test]
    fn find_sees_matches_across_buffer_edges() {
        let mut data = vec![0u8; 2 * BUF_LEN + 100];
        data[BUF_LEN - 2..BUF_LEN + 2].copy_from_slice(b"abcd");
        let src = MemSource::new(data);
        let mut r = Reader::new(&src, 0, u64::MAX);
        let at = (BUF_LEN - 2) as u64;
        assert_eq!(r.find(0, u64::MAX, b"abcd"), Some(at));
        assert_eq!(r.find(0, at + 3, b"abcd"), None);
        assert_eq!(r.find(at + 1, u64::MAX, b"abcd"), None);
    }

    #[test]
    fn integers_are_read_with_bounds_checks() {
        let b = [1u8, 2, 3, 4, 5, 6, 7, 8];
        assert_eq!(be16(&b, 0), Some(0x0102));
        assert_eq!(le16(&b, 6), Some(0x0807));
        assert_eq!(be32(&b, 4), Some(0x0506_0708));
        assert_eq!(le32(&b, 5), None);
        assert_eq!(le64(&b, 0), Some(0x0807_0605_0403_0201));
        assert_eq!(be16(&b, usize::MAX), None);
        assert_eq!(rfind(b"abab", b"ab"), Some(2));
    }
}
