use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use crate::{Error, ReadAt, Result};

/// A disk image file (`.img`, `.dd`), opened read-only.
#[derive(Debug)]
pub struct ImageFile {
    file: File,
    size: u64,
    path: PathBuf,
}

impl ImageFile {
    /// Opens `path` for reading. The file is never opened for writing.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let open_error = |source| Error::Open {
            path: path.clone(),
            source,
        };
        let file = OpenOptions::new()
            .read(true)
            .open(&path)
            .map_err(open_error)?;
        let size = file.metadata().map_err(open_error)?.len();
        Ok(Self { file, size, path })
    }

    /// The path this image was opened from.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl ReadAt for ImageFile {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        if offset >= self.size {
            return Ok(0);
        }
        loop {
            match positioned_read(&self.file, offset, buf) {
                Ok(n) => return Ok(n),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(source) => return Err(Error::Read { offset, source }),
            }
        }
    }

    fn size(&self) -> u64 {
        self.size
    }
}

#[cfg(unix)]
pub(crate) fn positioned_read(file: &File, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, buf, offset)
}

#[cfg(windows)]
pub(crate) fn positioned_read(file: &File, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, buf, offset)
}
