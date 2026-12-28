use std::sync::Arc;

use crate::{Error, Result, to_u64};

/// A source of bytes that can be read at any offset, and only read.
///
/// Implementations must be safe to call from several threads at once: the
/// scanner and the health checker read the same source in parallel.
pub trait ReadAt: Send + Sync {
    /// Reads into `buf` starting at `offset` and returns how many bytes were
    /// read. Fewer than `buf.len()` means the end of the source was reached;
    /// zero means `offset` is at or past the end.
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize>;

    /// The size of the source in bytes.
    fn size(&self) -> u64;

    /// Fills `buf` completely, or fails with [`Error::OutOfBounds`] when the
    /// source ends first.
    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        let len = to_u64(buf.len());
        let out_of_bounds = || Error::OutOfBounds {
            offset,
            len,
            size: self.size(),
        };
        let mut done = 0usize;
        while done < buf.len() {
            let pos = offset.checked_add(to_u64(done)).ok_or_else(out_of_bounds)?;
            let Some(rest) = buf.get_mut(done..) else {
                break;
            };
            let n = self.read_at(pos, rest)?;
            if n == 0 {
                return Err(out_of_bounds());
            }
            done = done.saturating_add(n);
        }
        Ok(())
    }
}

impl<T: ReadAt + ?Sized> ReadAt for &T {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        (**self).read_at(offset, buf)
    }
    fn size(&self) -> u64 {
        (**self).size()
    }
}

impl<T: ReadAt + ?Sized> ReadAt for Box<T> {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        (**self).read_at(offset, buf)
    }
    fn size(&self) -> u64 {
        (**self).size()
    }
}

impl<T: ReadAt + ?Sized> ReadAt for Arc<T> {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        (**self).read_at(offset, buf)
    }
    fn size(&self) -> u64 {
        (**self).size()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemSource;

    #[test]
    fn read_exact_fills_the_buffer() {
        let src = MemSource::new((0u8..10).collect());
        let mut buf = [0u8; 4];
        src.read_exact_at(3, &mut buf).unwrap();
        assert_eq!(buf, [3, 4, 5, 6]);
    }

    #[test]
    fn read_exact_past_the_end_is_out_of_bounds() {
        let src = MemSource::new(vec![0; 10]);
        let mut buf = [0u8; 4];
        let err = src.read_exact_at(8, &mut buf).unwrap_err();
        assert!(matches!(
            err,
            Error::OutOfBounds {
                offset: 8,
                len: 4,
                size: 10
            }
        ));
    }

    #[test]
    fn read_exact_at_a_huge_offset_does_not_overflow() {
        let src = MemSource::new(vec![0; 10]);
        let mut buf = [0u8; 4];
        assert!(src.read_exact_at(u64::MAX, &mut buf).is_err());
    }

    #[test]
    fn works_through_box_and_arc() {
        let boxed: Box<dyn ReadAt> = Box::new(MemSource::new(vec![7; 3]));
        let shared = Arc::new(boxed);
        let mut buf = [0u8; 3];
        shared.read_exact_at(0, &mut buf).unwrap();
        assert_eq!(buf, [7, 7, 7]);
        assert_eq!(shared.size(), 3);
    }
}
