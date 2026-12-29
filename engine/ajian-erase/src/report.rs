//! The words the plan and the result are told in.

use std::io;
use std::path::PathBuf;

/// What an item is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemKind {
    /// A regular file.
    File,
    /// A folder, removed once everything in it is gone.
    Folder,
    /// A symbolic link or junction inside a chosen folder. The link itself is
    /// removed; what it points to is never touched.
    Link,
}

/// Why something is not erased.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Obstacle {
    /// The top of a filesystem.
    FilesystemRoot,
    /// Another volume starts here.
    MountPoint,
    /// Somebody's home folder itself.
    HomeFolder,
    /// Part of the operating system or of installed programs.
    SystemFolder,
    /// Ajian itself, or its own data.
    AppData,
    /// The home folder or a system folder is inside.
    HoldsProtected,
    /// The chosen path is a link; choose the real file or folder.
    ChosenLink,
    /// A device, pipe, socket or another thing that is not a file.
    NotAFile,
    /// The contents have other names too (hard links), perhaps outside the
    /// chosen folder. Overwriting would destroy them there as well.
    HardLinked {
        /// How many names the contents have.
        names: u64,
    },
    /// The system does not say whether another volume starts here.
    MountUnknown,
    /// The system gives it the same number as something chosen before. On
    /// Windows that is the same thing by another path, or its copy on a cloned
    /// drive; plan it separately to be sure.
    SameNumber,
    /// More files and folders than one plan can hold; choose fewer at a time.
    TooMany,
    /// The contents are only in the cloud, not on this computer.
    CloudOnly,
    /// Read-only, or in a folder that does not allow changes.
    ReadOnly,
    /// Locked with a system flag ("Locked" in Finder, immutable).
    Locked,
    /// Another program is using it.
    InUse,
    /// Deeper than the engine follows folders.
    TooDeep,
    /// It is no longer there.
    Missing,
    /// It is not the same as when the plan was made.
    Changed,
    /// Something is still in the folder.
    FolderNotEmpty,
    /// The erase was stopped before or while this item was handled.
    Stopped,
    /// The system refused.
    Io {
        /// What kind of error.
        kind: io::ErrorKind,
        /// The system's own words.
        message: String,
    },
}

impl From<io::Error> for Obstacle {
    fn from(error: io::Error) -> Self {
        // Windows: sharing violation and lock violation.
        if cfg!(windows) && matches!(error.raw_os_error(), Some(32 | 33)) {
            return Self::InUse;
        }
        match error.kind() {
            io::ErrorKind::NotFound => Self::Missing,
            io::ErrorKind::ReadOnlyFilesystem => Self::ReadOnly,
            io::ErrorKind::ExecutableFileBusy | io::ErrorKind::ResourceBusy => Self::InUse,
            io::ErrorKind::DirectoryNotEmpty => Self::FolderNotEmpty,
            kind => Self::Io {
                kind,
                message: error.to_string(),
            },
        }
    }
}

/// Why contents may still exist after an erase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Remains {
    /// The drive is flash (SSD, card, stick) or could not be shown to be a
    /// hard disk. Flash writes new data elsewhere and keeps the old cells.
    DriveMayKeepOldBlocks,
    /// The filesystem writes changes to new blocks (APFS, Btrfs, ZFS, ReFS,
    /// F2FS), so the old ones are freed, not overwritten.
    CopyOnWrite,
    /// The filesystem can share blocks between copies of a file (XFS).
    SharedBlocks,
    /// Snapshots may hold the old contents (shadow copies on NTFS).
    Snapshots,
    /// The filesystem also writes contents to its journal.
    Journal,
    /// The drive belongs to another computer.
    NetworkDrive,
    /// A filesystem Ajian does not know well enough to say more.
    UnknownFilesystem,
    /// The folder looks synchronised: the service may hold copies, old
    /// versions and a trash of its own.
    SyncedFolder,
    /// Stored compressed: new contents do not land on the old blocks.
    Compressed,
    /// Stored with holes: blocks that were freed earlier are out of reach.
    Sparse,
    /// Extra data stored beside the contents (named streams, extended
    /// attributes) was deleted but not overwritten.
    ExtraData,
    /// The unused end of the last block could not be overwritten.
    BlockTail,
    /// The system could not confirm that everything reached the drive.
    NotFlushed,
}

/// What happened to an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Overwritten in place and deleted, with nothing known that would keep
    /// the old contents. The strongest answer there is for a single file, but
    /// no proof: a drive can hide where it writes.
    Overwritten,
    /// Overwritten and deleted, but old contents may still exist.
    MayRemain(Vec<Remains>),
    /// Deleted without being overwritten. Recoverable as after any delete.
    /// The list is empty for links, which have no contents of their own.
    DeletedOnly(Vec<Remains>),
    /// The folder was empty and has been removed.
    FolderRemoved,
    /// Still there.
    Kept {
        /// Why.
        why: Obstacle,
        /// True when the contents were already overwritten, in part or whole,
        /// or cut off, before it failed: the file is there but its contents
        /// are lost.
        contents_lost: bool,
        /// Where it is now, when it was already renamed and could not be
        /// given its old name back.
        left_as: Option<PathBuf>,
    },
}
