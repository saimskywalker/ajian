use std::fmt;
use std::io;
use std::path::PathBuf;

/// The result type of this crate.
pub type Result<T> = std::result::Result<T, Error>;

/// What can go wrong while reading a source.
#[derive(Debug)]
pub enum Error {
    /// The source could not be opened.
    Open {
        /// The path that was tried.
        path: PathBuf,
        /// The operating system's error.
        source: io::Error,
    },
    /// The operating system failed a read. On a failing drive this is a bad
    /// area, not a reason to stop the scan.
    Read {
        /// Where the read started.
        offset: u64,
        /// The operating system's error.
        source: io::Error,
    },
    /// A read asked for bytes that are not inside the source.
    OutOfBounds {
        /// Where the read started.
        offset: u64,
        /// How many bytes were asked for.
        len: u64,
        /// The size of the source.
        size: u64,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Open { path, source } => {
                write!(f, "cannot open {}: {source}", path.display())
            }
            Self::Read { offset, source } => {
                write!(f, "read failed at byte {offset}: {source}")
            }
            Self::OutOfBounds { offset, len, size } => write!(
                f,
                "read of {len} bytes at byte {offset} is outside the source ({size} bytes)"
            ),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Open { source, .. } | Self::Read { source, .. } => Some(source),
            Self::OutOfBounds { .. } => None,
        }
    }
}
