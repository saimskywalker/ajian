//! What differs per operating system: identities, opening without following
//! links, renaming and deleting inside an open folder, and what is known
//! about the storage.

use crate::report::Obstacle;

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub(crate) use unix::{
    Dir, data_ranges, file_doubts, is_system_entry, look, protected, stat_of, sync,
};
#[cfg(windows)]
pub(crate) use windows::{
    Dir, data_ranges, file_doubts, is_system_entry, look, protected, stat_of, sync,
};

/// A file or folder, whatever it is called: the volume and its number there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Id {
    pub(crate) volume: u64,
    pub(crate) file: u128,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    File,
    Folder,
    /// A symbolic link or junction.
    Link,
    /// A link that is really another volume (Windows).
    #[cfg_attr(unix, allow(dead_code))]
    Mount,
    /// Device, pipe, socket, or something unknown.
    Special,
}

/// What the system says about a file or folder, without following links.
#[derive(Debug, Clone)]
pub(crate) struct Stat {
    pub(crate) id: Id,
    /// Tells mounts of the same volume apart; zero where it is unknown.
    pub(crate) mount: u64,
    pub(crate) kind: Kind,
    pub(crate) size: u64,
    /// Modification time, in the system's own units.
    pub(crate) modified: (i64, i64),
    pub(crate) links: u64,
    /// Bytes of storage set aside for the contents.
    pub(crate) allocated: u64,
    pub(crate) compressed: bool,
    /// A flag or attribute that rules out erasing it.
    pub(crate) blocked: Option<Obstacle>,
    /// Marked as belonging to the operating system (Windows).
    #[cfg_attr(unix, allow(dead_code))]
    pub(crate) system: bool,
}

impl Stat {
    /// The same file with the same contents, as far as the system can tell.
    pub(crate) fn unchanged(&self, planned: &Self) -> bool {
        // On FAT volumes a Mac gives an empty file another number every time
        // it is looked up. There are no contents to lose in one.
        let empty = self.kind == Kind::File && self.size == 0;
        (self.id == planned.id || empty && self.id.volume == planned.id.volume)
            && self.kind == planned.kind
            && self.size == planned.size
            && self.modified == planned.modified
            && self.links == planned.links
    }

    pub(crate) fn same_volume(&self, folder: &Self) -> bool {
        self.id.volume == folder.id.volume && self.mount == folder.mount
    }
}
