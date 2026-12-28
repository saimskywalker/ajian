use ajian_io::{ReadAt, Result};
use ajian_model::Extent;

/// The pieces of a file, read as one stream.
///
/// A found item is a list of extents in its source. This puts them end to
/// end, so a fragmented file reads like a contiguous one: logical byte 0 is
/// the first byte of the first extent.
#[derive(Debug, Clone)]
pub struct ExtentReader<R> {
    inner: R,
    extents: Vec<Extent>,
    /// The logical offset at which each extent starts.
    starts: Vec<u64>,
    size: u64,
}

impl<R: ReadAt> ExtentReader<R> {
    /// Reads `extents` of `inner` in order as a stream of `size` bytes.
    ///
    /// The last extent of an item may run past the end of the file, so the
    /// size is given separately. A `size` larger than the extents together
    /// is cut down to what they hold.
    pub fn new(inner: R, extents: &[Extent], size: u64) -> Self {
        let mut total = 0u64;
        let starts = extents
            .iter()
            .map(|extent| {
                let start = total;
                total = total.saturating_add(extent.len);
                start
            })
            .collect();
        Self {
            inner,
            extents: extents.to_vec(),
            starts,
            size: size.min(total),
        }
    }

    /// Where the logical byte `pos` is in the source, and how many bytes
    /// follow it in the same extent.
    fn locate(&self, pos: u64) -> Option<(u64, u64)> {
        // The last extent that starts at or before `pos`. Empty extents share
        // their start with the next one, which is then the one picked.
        let index = self
            .starts
            .partition_point(|&start| start <= pos)
            .checked_sub(1)?;
        let extent = self.extents.get(index)?;
        let within = pos.checked_sub(*self.starts.get(index)?)?;
        let left = extent.len.checked_sub(within).filter(|&left| left > 0)?;
        Some((extent.offset.checked_add(within)?, left))
    }
}

impl<R: ReadAt> ReadAt for ExtentReader<R> {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        let mut done = 0usize;
        // Every round either copies at least one byte or stops.
        while done < buf.len() {
            let Some(pos) = offset.checked_add(u64::try_from(done).unwrap_or(u64::MAX)) else {
                break;
            };
            let left_in_file = self.size.saturating_sub(pos);
            let Some((source_pos, left_in_extent)) = self.locate(pos) else {
                break;
            };
            let room = buf.len().saturating_sub(done);
            let want =
                usize::try_from(left_in_file.min(left_in_extent)).map_or(room, |n| n.min(room));
            let Some(part) = done
                .checked_add(want)
                .and_then(|end| buf.get_mut(done..end))
            else {
                break;
            };
            if part.is_empty() {
                break;
            }
            let n = self.inner.read_at(source_pos, part)?;
            if n == 0 {
                // The extent points outside the source.
                break;
            }
            done = done.saturating_add(n);
        }
        Ok(done)
    }

    fn size(&self) -> u64 {
        self.size
    }
}

#[cfg(test)]
mod tests {
    use ajian_io::MemSource;

    use super::*;

    fn source() -> MemSource {
        MemSource::new((0u8..100).collect())
    }

    #[test]
    fn reads_across_extents_in_order() {
        let extents = [Extent::new(50, 4), Extent::new(10, 3), Extent::new(90, 5)];
        let reader = ExtentReader::new(source(), &extents, 12);
        assert_eq!(reader.size(), 12);
        let mut buf = [0u8; 12];
        reader.read_exact_at(0, &mut buf).unwrap();
        assert_eq!(buf, [50, 51, 52, 53, 10, 11, 12, 90, 91, 92, 93, 94]);
        let mut buf = [0u8; 4];
        assert_eq!(reader.read_at(5, &mut buf).unwrap(), 4);
        assert_eq!(buf, [11, 12, 90, 91]);
    }

    #[test]
    fn the_size_cuts_the_last_extent_short() {
        let reader = ExtentReader::new(source(), &[Extent::new(0, 8), Extent::new(20, 8)], 10);
        let mut buf = [0u8; 16];
        assert_eq!(reader.read_at(0, &mut buf).unwrap(), 10);
        assert_eq!(&buf[..10], &[0, 1, 2, 3, 4, 5, 6, 7, 20, 21]);
        assert_eq!(reader.read_at(10, &mut buf).unwrap(), 0);
        assert_eq!(reader.read_at(u64::MAX, &mut buf).unwrap(), 0);
    }

    #[test]
    fn a_size_beyond_the_extents_is_cut_down() {
        let reader = ExtentReader::new(source(), &[Extent::new(0, 8)], u64::MAX);
        assert_eq!(reader.size(), 8);
    }

    #[test]
    fn empty_extents_are_stepped_over() {
        let extents = [
            Extent::new(5, 0),
            Extent::new(10, 2),
            Extent::new(7, 0),
            Extent::new(30, 2),
            Extent::new(9, 0),
        ];
        let reader = ExtentReader::new(source(), &extents, 4);
        let mut buf = [0u8; 4];
        reader.read_exact_at(0, &mut buf).unwrap();
        assert_eq!(buf, [10, 11, 30, 31]);
    }

    #[test]
    fn extents_outside_the_source_give_short_reads() {
        let extents = [
            Extent::new(98, 10),
            Extent::new(u64::MAX, 10),
            Extent::new(0, u64::MAX),
        ];
        let reader = ExtentReader::new(source(), &extents, u64::MAX);
        assert_eq!(reader.size(), u64::MAX);
        let mut buf = [0u8; 8];
        assert_eq!(reader.read_at(0, &mut buf).unwrap(), 2);
        assert_eq!(&buf[..2], &[98, 99]);
        assert_eq!(reader.read_at(12, &mut buf).unwrap(), 0);
        assert!(reader.read_exact_at(0, &mut buf).is_err());
    }

    #[test]
    fn no_extents_is_an_empty_stream() {
        let reader = ExtentReader::new(source(), &[], 10);
        assert_eq!(reader.size(), 0);
        assert_eq!(reader.read_at(0, &mut [0u8; 4]).unwrap(), 0);
    }
}
