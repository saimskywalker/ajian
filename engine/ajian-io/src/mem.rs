use crate::{ReadAt, Result, copy_prefix, to_u64};

/// A source held in memory. Used by tests and for small extracted buffers.
#[derive(Debug, Clone)]
pub struct MemSource {
    data: Vec<u8>,
}

impl MemSource {
    /// Wraps `data` as a source.
    #[must_use]
    pub fn new(data: Vec<u8>) -> Self {
        Self { data }
    }
}

impl ReadAt for MemSource {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        let Ok(start) = usize::try_from(offset) else {
            return Ok(0);
        };
        let Some(available) = self.data.get(start..) else {
            return Ok(0);
        };
        Ok(copy_prefix(buf, available))
    }

    fn size(&self) -> u64 {
        to_u64(self.data.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_read_at_the_end() {
        let src = MemSource::new(vec![1, 2, 3]);
        let mut buf = [0u8; 8];
        assert_eq!(src.read_at(1, &mut buf).unwrap(), 2);
        assert_eq!(&buf[..2], &[2, 3]);
    }

    #[test]
    fn zero_at_and_past_the_end() {
        let src = MemSource::new(vec![1, 2, 3]);
        let mut buf = [0u8; 8];
        assert_eq!(src.read_at(3, &mut buf).unwrap(), 0);
        assert_eq!(src.read_at(u64::MAX, &mut buf).unwrap(), 0);
    }
}
