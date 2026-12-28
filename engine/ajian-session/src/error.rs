//! What can go wrong with a session file.

use std::fmt;

/// A failure of the session store.
#[derive(Debug)]
pub enum Error {
    /// SQLite could not read or write the file, or the file is not a
    /// database.
    Sqlite(rusqlite::Error),
    /// The file was written by a schema version this build does not read.
    Version {
        /// The version the file says it has.
        found: u32,
        /// The version this build reads.
        supported: u32,
    },
    /// The file is a database but its contents do not make sense.
    Corrupt(&'static str),
    /// The caller asked for something the store cannot do, such as storing a
    /// size above `i64::MAX`.
    Invalid(&'static str),
}

/// The result of a session operation.
pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(e) => write!(f, "session database: {e}"),
            Self::Version { found, supported } => write!(
                f,
                "session file has schema version {found}, this version reads {supported}"
            ),
            Self::Corrupt(what) => write!(f, "session file is damaged: {what}"),
            Self::Invalid(what) => write!(f, "session: {what}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Sqlite(e) => Some(e),
            _ => None,
        }
    }
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sqlite(e)
    }
}
