//! Copy a found file to another disk and prove the copy.

use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use ajian_io::ReadAt;
use ajian_model::FoundItem;

use crate::{Error, Namer, Result};

/// How much is copied at a time.
pub(crate) const CHUNK: usize = 1 << 20;

/// How many names are tried for one file.
pub(crate) const MAX_NAMES: u32 = 1000;

/// Calls `visit` with the item's bytes in file order, in pieces of at most
/// [`CHUNK`] bytes, and stops early when `visit` returns `false`.
fn for_each_chunk(
    source: &dyn ReadAt,
    item: &FoundItem,
    visit: &mut dyn FnMut(&[u8]) -> Result<bool>,
) -> Result<()> {
    let mut buffer = vec![0u8; CHUNK];
    let mut left = item.size;
    for extent in &item.extents {
        let mut offset = extent.offset;
        let mut in_extent = extent.len.min(left);
        while in_extent > 0 {
            let want = usize::try_from(in_extent).map_or(CHUNK, |n| n.min(CHUNK));
            let piece = buffer.get_mut(..want).ok_or(Error::BadExtents)?;
            source.read_exact_at(offset, piece)?;
            if !visit(piece)? {
                return Ok(());
            }
            let step = u64::try_from(want).map_err(|_| Error::BadExtents)?;
            offset = offset.checked_add(step).ok_or(Error::BadExtents)?;
            in_extent = in_extent.saturating_sub(step);
            left = left.saturating_sub(step);
        }
    }
    if left > 0 {
        return Err(Error::BadExtents);
    }
    Ok(())
}

/// Checks that the item's extents lie inside the source and cover its size.
pub(crate) fn check_extents(source: &dyn ReadAt, item: &FoundItem) -> Result<()> {
    let mut covered = 0u64;
    for extent in &item.extents {
        let end = extent.end().ok_or(Error::BadExtents)?;
        if end > source.size() {
            // The last extent may run past the file's end, but the bytes the
            // file needs must exist.
            let needed = item.size.saturating_sub(covered);
            let available = source.size().saturating_sub(extent.offset);
            if needed > available {
                return Err(Error::BadExtents);
            }
        }
        covered = covered.saturating_add(extent.len);
    }
    if covered < item.size {
        return Err(Error::BadExtents);
    }
    Ok(())
}

/// A folder that is open, to make sure that files written below it later
/// land on the same volume. A path can lead elsewhere by then: a drive was
/// unplugged, or another one mounted in its place.
///
/// Unix tells volumes apart by a number, Windows by a name.
#[derive(Debug)]
pub struct Volume {
    /// Open, so that its volume stays and no other one gets its number.
    folder: File,
}

/// Opens a folder, to ask what it is on.
fn open_folder(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;

        /// Without it Windows opens files only.
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
    }
    options.open(path)
}

/// What the volume of an open file or folder is known by.
#[cfg(unix)]
fn volume_id(file: &File) -> std::io::Result<u64> {
    use std::os::unix::fs::MetadataExt;

    Ok(file.metadata()?.dev())
}

#[cfg(windows)]
fn volume_id(file: &File) -> std::io::Result<String> {
    ajian_io::volume_of(file)
}

impl Volume {
    /// The volume of `folder`, which exists.
    ///
    /// # Errors
    ///
    /// When the folder cannot be opened, or its volume is not known.
    pub fn of(folder: &Path) -> std::io::Result<Self> {
        let folder = open_folder(folder)?;
        volume_id(&folder)?;
        Ok(Self { folder })
    }

    /// The open folder.
    #[must_use]
    pub fn folder(&self) -> &File {
        &self.folder
    }

    /// Whether what exists of `path` is on this volume. A link in it is not
    /// followed: it does not belong into the folder of a restore.
    fn leads_here(&self, path: &Path) -> std::io::Result<bool> {
        for part in path.ancestors() {
            match fs::symlink_metadata(part) {
                #[cfg(unix)]
                Ok(there) => {
                    use std::os::unix::fs::MetadataExt;

                    return Ok(there.is_dir() && there.dev() == volume_id(&self.folder)?);
                }
                // A junction and a mounted volume are links too.
                #[cfg(windows)]
                Ok(there) => return Ok(there.is_dir() && self.holds(&open_folder(part)?)?),
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(false)
    }

    /// Whether the open `file` is on this volume.
    fn holds(&self, file: &File) -> std::io::Result<bool> {
        Ok(volume_id(file)? == volume_id(&self.folder)?)
    }
}

/// Restores `item` below `folder` under the name `namer` gives it, and
/// returns where that is with what [`restore_on`] says about `volume`. `naming` hears of every
/// path before it is tried.
///
/// The destination decides which names are equal, and may see one in two
/// spellings that `namer` keeps apart. When a name turns out to be taken, the
/// next number is tried; the file that has it stays as it is.
pub fn restore_into(
    volume: Option<&Volume>,
    source: &dyn ReadAt,
    item: &FoundItem,
    folder: &Path,
    namer: &mut Namer,
    naming: &mut dyn FnMut(&Path),
) -> (PathBuf, Result<u64>) {
    let mut tries = 1u32;
    loop {
        let relative = namer.path_for(item);
        naming(&relative);
        let dest = folder.join(relative);
        let outcome = restore_on(volume, source, item, &dest);
        let taken = matches!(&outcome, Err(Error::Write { path, error })
            if *path == dest && error.kind() == ErrorKind::AlreadyExists);
        if !taken || tries >= MAX_NAMES {
            return (dest, outcome);
        }
        tries = tries.saturating_add(1);
    }
}

/// Writes `item` to the new file `dest`, then reads the file back and
/// compares it with the source. Returns the number of bytes written.
///
/// `dest` must not exist: a restore never overwrites. Missing parent folders
/// are created. The file gets the item's modification time when it has one.
/// When anything fails the incomplete file is removed.
pub fn restore(source: &dyn ReadAt, item: &FoundItem, dest: &Path) -> Result<u64> {
    restore_on(None, source, item, dest)
}

/// As [`restore`], but nothing is written to `dest` unless it turns out to
/// be on `volume`: [`Error::OtherVolume`] says that it is not.
pub fn restore_on(
    volume: Option<&Volume>,
    source: &dyn ReadAt,
    item: &FoundItem,
    dest: &Path,
) -> Result<u64> {
    check_extents(source, item)?;
    let write_error = |error| Error::Write {
        path: dest.to_path_buf(),
        error,
    };
    make_parent(volume, dest)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dest)
        .map_err(write_error)?;
    let outcome =
        is_held(volume, &file, dest).and_then(|()| write_and_verify(source, item, dest, &mut file));
    drop(file);
    if outcome.is_err() {
        // Best effort: the error that matters is the one already in hand.
        let _ = fs::remove_file(dest);
    }
    outcome
}

/// Makes the folder that `dest` goes into, on `volume` only.
pub(crate) fn make_parent(volume: Option<&Volume>, dest: &Path) -> Result<()> {
    let Some(parent) = dest.parent() else {
        return Ok(());
    };
    // Before anything is made there. The file is checked once more when it
    // is open: only then can nothing change any more.
    if let Some(volume) = volume
        && !volume.leads_here(parent).map_err(|error| Error::Write {
            path: dest.to_path_buf(),
            error,
        })?
    {
        return Err(Error::OtherVolume {
            path: dest.to_path_buf(),
        });
    }
    fs::create_dir_all(parent).map_err(|error| Error::Write {
        path: parent.to_path_buf(),
        error,
    })
}

/// Fails unless the open `file`, which is at `dest`, is on `volume`.
pub(crate) fn is_held(volume: Option<&Volume>, file: &File, dest: &Path) -> Result<()> {
    match volume.map_or(Ok(true), |volume| volume.holds(file)) {
        Ok(true) => Ok(()),
        Ok(false) => Err(Error::OtherVolume {
            path: dest.to_path_buf(),
        }),
        Err(error) => Err(Error::Write {
            path: dest.to_path_buf(),
            error,
        }),
    }
}

fn write_and_verify(
    source: &dyn ReadAt,
    item: &FoundItem,
    dest: &Path,
    file: &mut File,
) -> Result<u64> {
    let write_error = |error| Error::Write {
        path: dest.to_path_buf(),
        error,
    };
    for_each_chunk(source, item, &mut |piece| {
        file.write_all(piece).map_err(write_error)?;
        Ok(true)
    })?;
    file.sync_all().map_err(write_error)?;

    let mut written = File::open(dest).map_err(write_error)?;
    let mut copy = vec![0u8; CHUNK];
    let mut same = true;
    for_each_chunk(source, item, &mut |piece| {
        let Some(part) = copy.get_mut(..piece.len()) else {
            same = false;
            return Ok(false);
        };
        match written.read_exact(part) {
            Ok(()) => same = part == piece,
            Err(error) if error.kind() == ErrorKind::UnexpectedEof => same = false,
            Err(error) => return Err(write_error(error)),
        }
        Ok(same)
    })?;
    let at_end = written.read(&mut [0u8; 1]).map_err(write_error)? == 0;
    if !same || !at_end {
        return Err(Error::VerifyFailed {
            path: dest.to_path_buf(),
        });
    }

    set_modified(item, file);
    Ok(item.size)
}

/// Gives `file` the item's modification time when it has one.
pub(crate) fn set_modified(item: &FoundItem, file: &File) {
    if let Some(modified) = &item.modified
        // The clock's time and what it was ahead of UTC give the moment.
        && let ahead = i64::from(item.modified_offset.unwrap_or(0)).saturating_mul(60)
        && let Ok(seconds) = u64::try_from(modified.value.saturating_sub(ahead))
        && let Some(time) = SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(seconds))
    {
        // A date the destination cannot store is not a failed restore.
        let _ = file.set_modified(time);
    }
}

/// Whether restoring into `dest` would write to the place being recovered:
/// `source` is the image file or device, and `dest` the destination folder.
///
/// True when the source lies inside the destination folder. Whether the
/// destination is on the same physical drive as a source device is checked
/// by the caller, which knows the drives.
#[must_use]
pub fn dest_holds_source(source: &Path, dest: &Path) -> bool {
    match (source.canonicalize(), dest.canonicalize()) {
        (Ok(source), Ok(dest)) => source.starts_with(dest),
        _ => false,
    }
}
