use crate::{Error, ReadAt, Result, to_u64};

/// A part of a source, seen as a source of its own: a partition inside a
/// disk, or one file's extent inside a partition.
#[derive(Debug, Clone)]
pub struct Window<R> {
    inner: R,
    start: u64,
    len: u64,
}

impl<R: ReadAt> Window<R> {
    /// A window of `len` bytes starting at `start`. Fails when the range is
    /// not inside `inner`; offsets read from a partition table are untrusted.
    pub fn new(inner: R, start: u64, len: u64) -> Result<Self> {
        let size = inner.size();
        match start.checked_add(len) {
            Some(end) if end <= size => Ok(Self { inner, start, len }),
            _ => Err(Error::OutOfBounds {
                offset: start,
                len,
                size,
            }),
        }
    }

    /// Where the window starts inside the underlying source.
    #[must_use]
    pub fn start(&self) -> u64 {
        self.start
    }
}

impl<R: ReadAt> ReadAt for Window<R> {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        let remaining = self.len.saturating_sub(offset);
        if remaining == 0 {
            return Ok(0);
        }
        let want = usize::try_from(remaining).map_or(buf.len(), |r| r.min(buf.len()));
        let (Some(pos), Some(part)) = (self.start.checked_add(offset), buf.get_mut(..want)) else {
            return Err(Error::OutOfBounds {
                offset,
                len: to_u64(want),
                size: self.len,
            });
        };
        self.inner.read_at(pos, part)
    }

    fn size(&self) -> u64 {
        self.len
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemSource;

    fn source() -> MemSource {
        MemSource::new((0u8..100).collect())
    }

    #[test]
    fn reads_are_relative_to_the_window() {
        let w = Window::new(source(), 10, 20).unwrap();
        let mut buf = [0u8; 4];
        w.read_exact_at(5, &mut buf).unwrap();
        assert_eq!(buf, [15, 16, 17, 18]);
        assert_eq!(w.size(), 20);
    }

    #[test]
    fn reads_stop_at_the_window_end() {
        let w = Window::new(source(), 10, 20).unwrap();
        let mut buf = [0u8; 8];
        assert_eq!(w.read_at(18, &mut buf).unwrap(), 2);
        assert_eq!(&buf[..2], &[28, 29]);
        assert_eq!(w.read_at(20, &mut buf).unwrap(), 0);
    }

    #[test]
    fn a_window_outside_the_source_is_refused() {
        assert!(Window::new(source(), 90, 20).is_err());
        assert!(Window::new(source(), u64::MAX, 2).is_err());
    }

    #[test]
    fn windows_nest() {
        let outer = Window::new(source(), 10, 50).unwrap();
        let inner = Window::new(outer, 5, 10).unwrap();
        let mut buf = [0u8; 2];
        inner.read_exact_at(0, &mut buf).unwrap();
        assert_eq!(buf, [15, 16]);
    }
}
