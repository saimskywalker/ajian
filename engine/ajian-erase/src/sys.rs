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
    Dir, data_ranges, file_doubts, is_system_entry, look, protected, resolve, stat_of, sync,
};
#[cfg(windows)]
pub(crate) use windows::{
    Dir, data_ranges, file_doubts, is_system_entry, look, protected, resolve, stat_of, sync,
};

/// A file or folder, whatever it is called: the volume and its number there.
///
/// Linux makes up the numbers on FAT and exFAT volumes and may give a file
/// another one when it has not been used for a while. Such a file is then
/// refused as changed; a new plan helps.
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
    /// Tells mounts of the same volume apart. `None` when the system does not
    /// say.
    pub(crate) mount: Option<u64>,
    pub(crate) kind: Kind,
    pub(crate) size: u64,
    /// Modification time, in the system's own units.
    pub(crate) modified: (i64, i64),
    /// When anything about it last changed. Programs do not normally set
    /// this one, so it also gives away a new file that was given
    /// the number of an old one.
    pub(crate) changed: (i64, i64),
    pub(crate) links: u64,
    /// Bytes of storage set aside for the contents.
    pub(crate) allocated: u64,
    pub(crate) compressed: bool,
    /// Marked by a sync service (Windows).
    pub(crate) synced: bool,
    /// A flag or attribute that rules out erasing it.
    pub(crate) blocked: Option<Obstacle>,
    /// Marked as belonging to the operating system (Windows).
    #[cfg_attr(unix, allow(dead_code))]
    pub(crate) system: bool,
}

impl Stat {
    /// On FAT volumes a Mac gives an empty file another number every time it
    /// is looked up, so the number of one says nothing. There are no contents
    /// to lose in it.
    pub(crate) fn is_empty_file(&self) -> bool {
        self.kind == Kind::File && self.size == 0
    }

    /// The same file with the same contents, as far as the system can tell.
    pub(crate) fn unchanged(&self, planned: &Self) -> bool {
        (self.id == planned.id || self.is_empty_file() && self.id.volume == planned.id.volume)
            && self.kind == planned.kind
            && self.size == planned.size
            && self.modified == planned.modified
            && self.changed == planned.changed
            && self.links == planned.links
    }

    /// Whether this is on the same volume as the folder it is in, and reached
    /// through the same mount. Not knowing is a no.
    pub(crate) fn check_volume(&self, folder: &Self) -> Result<(), Obstacle> {
        if self.id.volume != folder.id.volume {
            return Err(Obstacle::MountPoint);
        }
        match (self.mount, folder.mount) {
            (Some(own), Some(above)) if own == above => Ok(()),
            (Some(_), Some(_)) => Err(Obstacle::MountPoint),
            _ => Err(Obstacle::MountUnknown),
        }
    }
}

/// A rename and delete that failed.
#[derive(Debug)]
pub(crate) struct NotDiscarded {
    pub(crate) why: Obstacle,
    /// The new name it still has, when the old one could not be given back.
    pub(crate) left_as: Option<String>,
}

impl<E: Into<Obstacle>> From<E> for NotDiscarded {
    fn from(why: E) -> Self {
        Self {
            why: why.into(),
            left_as: None,
        }
    }
}
