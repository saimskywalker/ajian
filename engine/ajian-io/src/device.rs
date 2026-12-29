use std::fs::File;
use std::io;

use crate::image::positioned_read;
use crate::{Error, ReadAt, Result, copy_prefix, to_u64};

/// A whole drive opened as a file, such as `/dev/rdisk4` on macOS, read
/// only.
///
/// A device node has no length the file system knows of, so the caller
/// says how large the drive is. Raw devices only accept reads of whole
/// blocks: put [`Aligned`] in front of this.
#[derive(Debug)]
pub struct DeviceFile {
    file: File,
    size: u64,
}

impl DeviceFile {
    /// Reads `file`, which must have been opened read-only, as a drive of
    /// `size` bytes.
    #[must_use]
    pub fn new(file: File, size: u64) -> Self {
        Self { file, size }
    }

    /// The open file, to ask the system about the device.
    #[must_use]
    pub fn file(&self) -> &File {
        &self.file
    }
}

impl ReadAt for DeviceFile {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        let remaining = self.size.saturating_sub(offset);
        let want = usize::try_from(remaining).map_or(buf.len(), |r| r.min(buf.len()));
        let mut done = 0usize;
        while done < want {
            let (Some(pos), Some(rest)) =
                (offset.checked_add(to_u64(done)), buf.get_mut(done..want))
            else {
                break;
            };
            match positioned_read(&self.file, pos, rest) {
                // The drive said it was larger: this is a failure and not
                // the end, or the rest would look like empty space.
                Ok(0) => {
                    return Err(Error::Read {
                        offset: pos,
                        source: io::Error::from(io::ErrorKind::UnexpectedEof),
                    });
                }
                Ok(n) => done = done.saturating_add(n),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(source) => {
                    return Err(Error::Read {
                        offset: pos,
                        source,
                    });
                }
            }
        }
        Ok(done)
    }

    fn size(&self) -> u64 {
        self.size
    }
}

/// A source that can only be read in whole blocks, such as a raw device:
/// `/dev/rdisk4` refuses a read that does not start and end on a sector
/// boundary.
///
/// A read of any offset and length becomes a read of the whole blocks that
/// cover it, into a buffer of this reader's own (aligned in memory to the
/// block size as well), and the part that was asked for is copied out. A
/// failed read of the source comes back as the error it was; a bad sector
/// stops only the read that touches it.
#[derive(Debug)]
pub struct Aligned<R> {
    inner: R,
    block: usize,
    /// The most bytes asked of `inner` at once: whole blocks, about 1 MiB.
    span: usize,
}

impl<R: ReadAt> Aligned<R> {
    /// The size of the largest read of the source behind, rounded down to
    /// whole blocks.
    pub const MAX_SPAN: usize = 1 << 20;

    /// Reads `inner` in whole blocks of `block_size` bytes. A block size of
    /// zero is taken as one byte, and one larger than [`Self::MAX_SPAN`] as
    /// that.
    pub fn new(inner: R, block_size: usize) -> Self {
        let block = block_size.clamp(1, Self::MAX_SPAN);
        let span = Self::MAX_SPAN
            .checked_div(block)
            .unwrap_or(1)
            .saturating_mul(block);
        Self { inner, block, span }
    }

    /// The source behind.
    pub fn inner(&self) -> &R {
        &self.inner
    }

    /// The block size reads are made in.
    pub fn block_size(&self) -> usize {
        self.block
    }

    /// `n` rounded up to whole blocks, at most one span.
    fn whole_blocks(&self, n: usize) -> usize {
        let blocks = n.div_ceil(self.block);
        blocks.saturating_mul(self.block).min(self.span)
    }
}

/// A zeroed buffer of `len` bytes whose start is aligned to `align` bytes
/// when that is a power of two. Returns the storage and where the aligned
/// part starts in it.
fn aligned_buffer(len: usize, align: usize) -> (Vec<u8>, usize) {
    if !align.is_power_of_two() || align == 1 {
        return (vec![0u8; len], 0);
    }
    let storage = vec![0u8; len.saturating_add(align)];
    let shift = storage.as_ptr().align_offset(align).min(align);
    (storage, shift)
}

/// Reads until `buf` is full or the source ends.
fn read_full(source: &dyn ReadAt, offset: u64, buf: &mut [u8]) -> Result<usize> {
    let mut done = 0usize;
    while let Some(rest) = buf.get_mut(done..).filter(|rest| !rest.is_empty()) {
        let Some(pos) = offset.checked_add(to_u64(done)) else {
            break;
        };
        let n = source.read_at(pos, rest)?;
        if n == 0 {
            break;
        }
        done = done.saturating_add(n);
    }
    Ok(done)
}

impl<R: ReadAt> ReadAt for Aligned<R> {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        let remaining = self.inner.size().saturating_sub(offset);
        let want = usize::try_from(remaining).map_or(buf.len(), |r| r.min(buf.len()));
        if want == 0 {
            return Ok(0);
        }
        let block = to_u64(self.block);
        let first_skip = offset.checked_rem(block).unwrap_or(0);
        let first_skip = usize::try_from(first_skip).unwrap_or(0);
        // Only as large as this read needs: a small read gets a small buffer.
        let scratch_len = self.whole_blocks(first_skip.saturating_add(want));
        let (mut storage, shift) = aligned_buffer(scratch_len, self.block);
        let Some(scratch) = storage.get_mut(shift..shift.saturating_add(scratch_len)) else {
            return Ok(0);
        };

        let mut done = 0usize;
        while done < want {
            let Some(pos) = offset.checked_add(to_u64(done)) else {
                break;
            };
            let within = pos.checked_rem(block).unwrap_or(0);
            let start = pos.saturating_sub(within);
            let skip = usize::try_from(within).unwrap_or(0);
            let len = self.whole_blocks(skip.saturating_add(want.saturating_sub(done)));
            let Some(chunk) = scratch.get_mut(..len) else {
                break;
            };
            let got = read_full(&self.inner, start, chunk)?;
            let (Some(available), Some(rest)) = (chunk.get(skip..got), buf.get_mut(done..want))
            else {
                break;
            };
            let n = copy_prefix(rest, available);
            if n == 0 {
                break;
            }
            done = done.saturating_add(n);
        }
        Ok(done)
    }

    fn size(&self) -> u64 {
        self.inner.size()
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::ops::Range;
    use std::path::PathBuf;
    use std::sync::Mutex;

    use super::*;
    use crate::{Cached, MemSource};

    fn pattern(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 7 + i / 251) as u8).collect()
    }

    /// A source that behaves like a raw device: it fails every read that
    /// is not of whole blocks, from an aligned buffer, and every read that
    /// touches the bad area.
    struct Strict {
        data: Vec<u8>,
        block: usize,
        bad: Option<Range<u64>>,
        reads: Mutex<Vec<(u64, usize)>>,
    }

    impl Strict {
        fn new(len: usize, block: usize) -> Self {
            Self {
                data: pattern(len),
                block,
                bad: None,
                reads: Mutex::default(),
            }
        }
    }

    fn einval(offset: u64) -> Error {
        Error::Read {
            offset,
            source: io::Error::from(io::ErrorKind::InvalidInput),
        }
    }

    impl ReadAt for Strict {
        fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
            self.reads.lock().unwrap().push((offset, buf.len()));
            let block = self.block as u64;
            if !offset.is_multiple_of(block)
                || !buf.len().is_multiple_of(self.block)
                || !buf.as_ptr().addr().is_multiple_of(self.block)
            {
                return Err(einval(offset));
            }
            if let Some(bad) = &self.bad
                && offset < bad.end
                && offset + buf.len() as u64 > bad.start
            {
                return Err(Error::Read {
                    offset,
                    source: io::Error::other("bad sector"),
                });
            }
            MemSource::new(self.data.clone()).read_at(offset, buf)
        }

        fn size(&self) -> u64 {
            self.data.len() as u64
        }
    }

    fn cases(size: u64) -> Vec<(u64, usize)> {
        vec![
            (0, 0),
            (0, 1),
            (0, 512),
            (1, 1),
            (1, 511),
            (511, 2),
            (512, 512),
            (513, 4000),
            (4095, 2),
            (4096, 4096),
            (4097, 9000),
            (100, Aligned::<MemSource>::MAX_SPAN + 3000),
            (size - 1, 1),
            (size - 10, 100),
            (size - 4096, 4096),
        ]
    }

    #[test]
    fn any_read_matches_the_plain_bytes() {
        for block in [512usize, 4096] {
            let size = 3 * (1 << 20) + 8 * 4096;
            let plain = MemSource::new(pattern(size));
            let aligned = Aligned::new(Strict::new(size, block), block);
            assert_eq!(aligned.size(), size as u64);
            for (offset, len) in cases(size as u64) {
                let mut a = vec![0u8; len];
                let mut b = vec![0u8; len];
                let na = plain.read_at(offset, &mut a).unwrap();
                let nb = aligned.read_at(offset, &mut b).unwrap();
                assert_eq!(na, nb, "block {block}, {len} bytes at {offset}");
                assert_eq!(a, b, "block {block}, {len} bytes at {offset}");
            }
            // The source was never asked for more than one span.
            let reads = aligned.inner().reads.lock().unwrap();
            assert!(
                reads
                    .iter()
                    .all(|(_, len)| *len <= Aligned::<Strict>::MAX_SPAN)
            );
        }
    }

    #[test]
    fn reads_at_and_past_the_end_return_nothing() {
        let aligned = Aligned::new(Strict::new(8192, 4096), 4096);
        let mut buf = [0u8; 64];
        assert_eq!(aligned.read_at(8192, &mut buf).unwrap(), 0);
        assert_eq!(aligned.read_at(9000, &mut buf).unwrap(), 0);
        assert_eq!(aligned.read_at(u64::MAX, &mut buf).unwrap(), 0);
        assert_eq!(aligned.read_at(8190, &mut buf).unwrap(), 2);
        assert!(aligned.read_exact_at(8190, &mut buf).is_err());
    }

    #[test]
    fn a_bad_sector_fails_only_the_reads_that_touch_it() {
        let mut strict = Strict::new(64 * 512, 512);
        strict.bad = Some(7 * 512..8 * 512);
        let aligned = Aligned::new(strict, 512);
        let mut buf = vec![0u8; 1000];
        assert!(matches!(
            aligned.read_at(3000, &mut buf),
            Err(Error::Read { .. })
        ));
        // Before and after the bad sector everything reads.
        let mut before = vec![0u8; 3000];
        aligned.read_exact_at(0, &mut before).unwrap();
        assert_eq!(before, pattern(64 * 512)[..3000]);
        let mut after = vec![0u8; 700];
        aligned.read_exact_at(8 * 512 + 3, &mut after).unwrap();
        assert_eq!(after, pattern(64 * 512)[8 * 512 + 3..8 * 512 + 703]);
    }

    #[test]
    fn odd_block_sizes_do_not_break_it() {
        let size = 10_000;
        let plain = MemSource::new(pattern(size));
        for block in [0usize, 1, 3, 1000, usize::MAX] {
            let aligned = Aligned::new(MemSource::new(pattern(size)), block);
            for (offset, len) in [(0u64, 10usize), (999, 3), (9990, 50), (17, 9000)] {
                let mut a = vec![0u8; len];
                let mut b = vec![0u8; len];
                assert_eq!(
                    plain.read_at(offset, &mut a).unwrap(),
                    aligned.read_at(offset, &mut b).unwrap()
                );
                assert_eq!(a, b, "block {block}");
            }
        }
    }

    struct TempFile(PathBuf);

    impl TempFile {
        fn new(name: &str, data: &[u8]) -> Self {
            let path = std::env::temp_dir().join(format!("ajian-io-{name}-{}", std::process::id()));
            fs::write(&path, data).unwrap();
            Self(path)
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    #[test]
    fn a_device_file_behind_a_cache_reads_like_the_file() {
        for block in [512usize, 4096] {
            let size = 2 * (1 << 20) + 3 * 4096;
            let data = pattern(size);
            let file = TempFile::new(&format!("device-{block}"), &data);
            let device = DeviceFile::new(File::open(&file.0).unwrap(), size as u64);
            let reader = Cached::new(Aligned::new(device, block), 64 * 1024, 8);
            assert_eq!(reader.size(), size as u64);
            for (offset, len) in cases(size as u64) {
                let mut buf = vec![0u8; len];
                let n = reader.read_at(offset, &mut buf).unwrap();
                let end = (offset as usize + len).min(size);
                assert_eq!(n, end - offset as usize, "{len} bytes at {offset}");
                assert_eq!(buf[..n], data[offset as usize..end], "at {offset}");
            }
        }
    }

    #[test]
    fn a_device_that_ends_before_its_size_is_a_read_error() {
        let file = TempFile::new("early-end", &pattern(4096));
        let device = DeviceFile::new(File::open(&file.0).unwrap(), 8192);
        let mut buf = vec![0u8; 4096];
        assert_eq!(device.read_at(0, &mut buf).unwrap(), 4096);
        for offset in [4096, 2048, 8191] {
            assert!(
                matches!(device.read_at(offset, &mut buf), Err(Error::Read { source, .. })
                    if source.kind() == io::ErrorKind::UnexpectedEof),
                "at {offset}"
            );
        }
        assert_eq!(device.read_at(8192, &mut buf).unwrap(), 0);
    }

    #[test]
    fn a_device_file_stops_at_the_size_it_was_given() {
        let data = pattern(10_000);
        let file = TempFile::new("short", &data);
        let device = DeviceFile::new(File::open(&file.0).unwrap(), 4096);
        let mut buf = vec![0u8; 8192];
        assert_eq!(device.read_at(0, &mut buf).unwrap(), 4096);
        assert_eq!(device.read_at(4000, &mut buf).unwrap(), 96);
        assert_eq!(device.read_at(4096, &mut buf).unwrap(), 0);
        assert_eq!(device.read_at(u64::MAX, &mut buf).unwrap(), 0);
    }
}
