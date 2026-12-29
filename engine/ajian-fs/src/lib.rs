//! Deleted and existing entries that filesystems still describe.
//!
//! [`scan`] recognises the filesystem on a volume and reports every file it
//! can still describe, with its name, folder, dates and where its bytes are.
//! All data read here is untrusted: a volume may be damaged or crafted.

use std::fmt;

use ajian_io::ReadAt;
use ajian_model::{Extent, FoundItem};

mod exfat;
mod fat;
mod ntfs;

/// The result type of this crate.
pub type Result<T> = std::result::Result<T, Error>;

/// What can go wrong while reading a filesystem.
#[derive(Debug)]
pub enum Error {
    /// The source could not be read.
    Io(ajian_io::Error),
    /// The structures on disk contradict themselves beyond what the parser
    /// can work around.
    Corrupt(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "{error}"),
            Self::Corrupt(what) => write!(f, "filesystem is damaged: {what}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Corrupt(_) => None,
        }
    }
}

impl From<ajian_io::Error> for Error {
    fn from(error: ajian_io::Error) -> Self {
        Self::Io(error)
    }
}

/// The filesystems this crate knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FsKind {
    /// FAT12.
    Fat12,
    /// FAT16.
    Fat16,
    /// FAT32.
    Fat32,
    /// exFAT.
    ExFat,
    /// NTFS.
    Ntfs,
}

/// What a scan learned about the volume itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeInfo {
    /// Which filesystem it is.
    pub kind: FsKind,
    /// The volume label, when there is one.
    pub label: Option<String>,
    /// The allocation unit in bytes. Files start on multiples of it.
    pub cluster_size: u64,
    /// The byte offset of the first cluster, which is what carving aligns
    /// its search to.
    pub data_offset: u64,
    /// The bytes the clusters cover, from the first to the last. The volume
    /// can be larger: what lies before and behind belongs to no file, and
    /// may still hold data from before it was formatted.
    pub clusters: Extent,
    /// The space the filesystem considers free, in ascending order. Deleted
    /// files live here.
    pub unallocated: Vec<Extent>,
}

/// Recognises the filesystem on `source` and reports every file it can still
/// describe to `sink`, deleted ones included.
///
/// Returns `Ok(None)` when no known filesystem is found: the volume can then
/// only be searched by carving.
pub fn scan(source: &dyn ReadAt, sink: &mut dyn FnMut(FoundItem)) -> Result<Option<VolumeInfo>> {
    if let Some(info) = exfat::scan(source, sink)? {
        return Ok(Some(info));
    }
    if let Some(info) = ntfs::scan(source, sink)? {
        return Ok(Some(info));
    }
    fat::scan(source, sink)
}
