//! Drives read directly, and the sessions that read them.
//!
//! On macOS a drive is opened through the system's `authopen` (see
//! `authopen.rs`): one administrator prompt, then the app reads the raw
//! device itself, read-only. The open drive is kept here by session file
//! for as long as the app runs, so the session's previews and restores read
//! the same drive without asking again. After a restart, or once the drive
//! is gone, the session says so and the drive has to be scanned again.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use ajian_core::restore::dest_holds_source;
use ajian_io::{Aligned, Cached, DeviceFile, ImageFile, ReadAt};
use ajian_session::Session;

#[cfg(unix)]
use crate::authopen::geometry;
use crate::jobs::lock;
#[cfg(target_os = "macos")]
use crate::media::folder_is_on;
use crate::{Result, text};

/// What a session's source identifier starts with when it scanned a drive;
/// the device node follows.
pub(crate) const IDENTIFIER_PREFIX: &str = "device:";

/// The error a session of a drive gives when its drive is not open. The
/// app looks for it.
pub(crate) const NOT_OPEN: &str =
    "the drive of this session is not open; plug it in and scan it again";

/// The error of a scan or restore whose drive went away meanwhile. The app
/// looks for it.
pub(crate) const DISCONNECTED: &str = "the drive was disconnected";

/// The error of a destination on the drive being read. The app looks for it.
pub(crate) const SAME_DRIVE: &str =
    "the destination is on the drive being recovered; choose another disk";

/// What a system other than macOS answers: Windows and Linux need the
/// broker, which does not exist yet.
const NOT_SUPPORTED: &str =
    "reading a drive directly is not possible on this system yet; open an image file instead";

/// The cache in front of a drive: blocks of 512 KiB, 64 of them.
const CACHE_BLOCK: usize = 512 << 10;
const CACHE_BLOCKS: usize = 64;

/// The block size assumed when the device does not say.
const DEFAULT_BLOCK: usize = 512;

/// A drive, open for reading.
pub(crate) struct Device {
    /// The device node, such as `/dev/rdisk4`.
    path: PathBuf,
    reader: Cached<Aligned<DeviceFile>>,
    /// Set once the system says the device is no longer there. It does not
    /// come back: a card put in again is a new device.
    gone: AtomicBool,
}

impl Device {
    /// Reads `file`, opened read-only from `path`, as a drive: whole blocks
    /// of the size the device states, through a cache.
    fn new(path: PathBuf, file: File) -> Result<Self> {
        let (block, size) = match geometry(&file) {
            Some((block, count)) => {
                let block = usize::try_from(block).unwrap_or(DEFAULT_BLOCK);
                let size = u64::try_from(block)
                    .ok()
                    .and_then(|b| b.checked_mul(count))
                    .ok_or("the drive reports a size that is too large")?;
                (block, size)
            }
            // Not a disk: a file standing in for one, in tests.
            None => (DEFAULT_BLOCK, file.metadata().map_err(text)?.len()),
        };
        if size == 0 {
            return Err("the drive has no data to read; is a card in the reader?".to_owned());
        }
        let reader = Cached::new(
            Aligned::new(DeviceFile::new(file, size), block),
            CACHE_BLOCK,
            CACHE_BLOCKS,
        );
        Ok(Self {
            path,
            reader,
            gone: AtomicBool::new(false),
        })
    }

    /// The device node.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    fn file(&self) -> &File {
        self.reader.inner().inner().file()
    }

    /// Whether the drive went away: unplugged, or its card pulled out.
    pub(crate) fn gone(&self) -> bool {
        self.gone.load(Ordering::Relaxed)
    }

    /// As if the drive had been pulled out.
    #[cfg(test)]
    pub(crate) fn pull_out(&self) {
        self.gone.store(true, Ordering::Relaxed);
    }

    /// Whether the drive is still there: its first block is read again,
    /// past the cache. A block that is only unreadable does not count.
    fn answers(&self) -> bool {
        if self.gone() {
            return false;
        }
        let mut first = [0u8; 1];
        match self.reader.inner().read_at(0, &mut first) {
            Ok(n) => n == 1,
            Err(error) => !self.left(&error),
        }
    }

    /// Whether `error` means the device is gone and not that an area of it
    /// is bad; remembers it if so. Some readers answer a pulled card with a
    /// plain I/O error, so a disk that no longer knows its own size is gone
    /// as well.
    fn left(&self, error: &ajian_io::Error) -> bool {
        let ajian_io::Error::Read { source, .. } = error else {
            return false;
        };
        let left = is_disconnect(source)
            || (disk_name(&self.path).is_some() && geometry(self.file()).is_none());
        if left {
            self.gone.store(true, Ordering::Relaxed);
        }
        left
    }
}

/// Whether the system says there is no device behind the file any more.
#[cfg(unix)]
fn is_disconnect(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(libc::ENXIO | libc::ENODEV))
}

#[cfg(not(unix))]
fn is_disconnect(_error: &io::Error) -> bool {
    false
}

impl ReadAt for Device {
    /// Reads through the cache. The cache reads whole blocks, so one bad
    /// sector would hide everything around it: when it fails, just what was
    /// asked for is read. After the drive is gone nothing is tried again.
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> ajian_io::Result<usize> {
        if self.gone() {
            return Err(ajian_io::Error::Read {
                offset,
                source: io::Error::other(DISCONNECTED),
            });
        }
        match self.reader.read_at(offset, buf) {
            Err(error) if !self.left(&error) => self
                .reader
                .inner()
                .read_at(offset, buf)
                .inspect_err(|error| {
                    self.left(error);
                }),
            result => result,
        }
    }

    fn size(&self) -> u64 {
        self.reader.size()
    }
}

/// Why a drive did not open.
pub(crate) struct OpenError {
    /// For the app: `cancelled`, `refused`, `timed_out` or `failed`.
    pub(crate) code: &'static str,
    pub(crate) message: String,
}

impl From<String> for OpenError {
    fn from(message: String) -> Self {
        Self {
            code: "failed",
            message,
        }
    }
}

/// The raw node of a whole disk named like `/dev/disk4` or `/dev/rdisk4`;
/// `None` for anything else. Only such a path is ever handed to the
/// privileged helper.
fn raw_disk(path: &Path) -> Option<PathBuf> {
    let text = path.to_str()?;
    let name = text.strip_prefix("/dev/")?;
    let number = name
        .strip_prefix("rdisk")
        .or_else(|| name.strip_prefix("disk"))?;
    let digits =
        !number.is_empty() && number.len() <= 4 && number.bytes().all(|b| b.is_ascii_digit());
    digits.then(|| PathBuf::from(format!("/dev/rdisk{number}")))
}

/// Opens the drive at `path` for reading.
///
/// Normally through the system's administrator prompt; this blocks until
/// the user has answered it or `cancelled` says to give up. `expected` is
/// the size the user was shown: a drive of another size took the place of
/// the one they chose, and is not read. With `direct`, the path is opened
/// as this user, without a prompt: that only works for what the user may
/// read anyway, such as a disk image attached with `hdiutil`, and is how
/// the tests read a real device node.
pub(crate) fn open(
    path: &Path,
    expected: Option<u64>,
    direct: bool,
    cancelled: &dyn Fn() -> bool,
) -> std::result::Result<Device, OpenError> {
    let device = if direct {
        let file = OpenOptions::new()
            .read(true)
            .open(path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        // Only macOS can tell what else lies on a real drive (`media.rs`);
        // elsewhere only a file may stand in for one.
        if !cfg!(target_os = "macos") && !file.metadata().is_ok_and(|meta| meta.is_file()) {
            return Err(NOT_SUPPORTED.to_owned().into());
        }
        Device::new(path.to_path_buf(), file)?
    } else {
        let Some(raw) = raw_disk(path) else {
            return Err(format!("{} is not a whole disk", path.display()).into());
        };
        let file = open_with_prompt(&raw, cancelled)?;
        Device::new(raw, file)?
    };
    if expected.is_some_and(|size| size != device.size()) {
        return Err(
            "another drive is connected in its place; look at the list again"
                .to_owned()
                .into(),
        );
    }
    Ok(device)
}

/// Disks are asked for their geometry on Unix only.
#[cfg(not(unix))]
fn geometry(_file: &File) -> Option<(u32, u64)> {
    None
}

/// Opens the raw disk `raw` after the system's administrator prompt.
#[cfg(target_os = "macos")]
fn open_with_prompt(
    raw: &Path,
    cancelled: &dyn Fn() -> bool,
) -> std::result::Result<File, OpenError> {
    crate::authopen::open_with_prompt(raw, cancelled).map_err(|failure| OpenError {
        code: failure.code(),
        message: failure.to_string(),
    })
}

#[cfg(not(target_os = "macos"))]
fn open_with_prompt(
    _raw: &Path,
    _cancelled: &dyn Fn() -> bool,
) -> std::result::Result<File, OpenError> {
    Err(NOT_SUPPORTED.to_owned().into())
}

static OPEN: LazyLock<Mutex<HashMap<PathBuf, Arc<Device>>>> = LazyLock::new(Mutex::default);

/// Keeps `device` open for the session file `session`.
pub(crate) fn keep(session: &Path, device: Arc<Device>) {
    lock(&OPEN).insert(session.to_path_buf(), device);
}

/// Lets go of the drive of `session`. A scan or restore that still reads
/// it keeps it open until it ends.
pub(crate) fn close(session: &Path) {
    lock(&OPEN).remove(session);
}

fn kept(session: &Path) -> Option<Arc<Device>> {
    lock(&OPEN).get(session).cloned()
}

/// Whether the drive of `session` is open and still gives data. A drive
/// that stopped giving data is let go of: a card that was pulled out and
/// put back has to be opened again anyway.
pub(crate) fn is_open(session: &Path) -> bool {
    let Some(device) = kept(session) else {
        return false;
    };
    if device.answers() {
        return true;
    }
    lock(&OPEN).remove(session);
    false
}

/// The device node a session of a drive scanned, from its source
/// identifier; `None` for a session of an image file.
pub(crate) fn node_of(identifier: &str) -> Option<&str> {
    identifier.strip_prefix(IDENTIFIER_PREFIX)
}

/// Where a session reads from: its open drive, or the image file `image`.
pub(crate) fn source_of(
    session_path: &Path,
    session: &Session,
    image: Option<&Path>,
) -> Result<Arc<dyn ReadAt>> {
    let info = session.source().map_err(text)?;
    if node_of(&info.identifier).is_some() {
        let device = kept(session_path).ok_or(NOT_OPEN)?;
        return Ok(device);
    }
    let image = image.ok_or("the request names no image file")?;
    Ok(Arc::new(ImageFile::open(image).map_err(text)?))
}

/// The open drive of a session, if it scanned one.
pub(crate) fn of_session(session_path: &Path) -> Option<Arc<Device>> {
    kept(session_path)
}

/// The name of the disk behind a device node: `disk4` for `/dev/rdisk4`.
fn disk_name(node: &Path) -> Option<String> {
    let raw = raw_disk(node)?;
    let name = raw.file_name()?.to_str()?;
    name.strip_prefix('r').map(str::to_owned)
}

/// Refuses `dest` when writing there would write to `device`: any volume of
/// the same physical drive counts, not only the one being scanned. Refuses
/// as well when the system does not say. The folder need not exist yet.
pub(crate) fn refuse_same_drive(device: &Device, dest: &Path) -> Result<()> {
    // Where `missing/..` leads is only known once `missing` exists.
    if dest.components().any(|part| part == Component::ParentDir) {
        return Err("the destination folder must not contain `..`".to_owned());
    }
    // A folder that does not exist yet is made in the nearest one that does.
    let folder = dest
        .ancestors()
        .find(|path| path.exists())
        .ok_or("the destination is not a full path")?;
    let same = match disk_name(device.path()) {
        Some(disk) => folder_is_on(&disk, folder)?,
        // A file standing in for a drive, in tests.
        None => dest_holds_source(device.path(), dest),
    };
    if same {
        return Err(SAME_DRIVE.to_owned());
    }
    Ok(())
}

/// No other system opens a real drive, so this is never reached there; the
/// safe answer all the same.
#[cfg(not(target_os = "macos"))]
fn folder_is_on(_disk: &str, folder: &Path) -> Result<bool> {
    Err(format!(
        "cannot tell which drive {} is on",
        folder.display()
    ))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn only_whole_disks_go_to_the_helper() {
        assert_eq!(
            raw_disk(Path::new("/dev/disk4")),
            Some(PathBuf::from("/dev/rdisk4"))
        );
        assert_eq!(
            raw_disk(Path::new("/dev/rdisk12")),
            Some(PathBuf::from("/dev/rdisk12"))
        );
        for bad in [
            "/dev/disk4s1",
            "/dev/rdisk",
            "/dev/disk",
            "/etc/master.passwd",
            "/dev/rdisk4/../../etc/passwd",
            "dev/rdisk4",
            "/dev/rdisk4 ",
            "/dev/rdisk-1",
            "/dev/rdisk123456",
        ] {
            assert_eq!(raw_disk(Path::new(bad)), None, "{bad}");
        }
    }

    #[test]
    fn identifiers_of_drives_name_the_node() {
        assert_eq!(node_of("device:/dev/rdisk4"), Some("/dev/rdisk4"));
        assert_eq!(node_of("/Users/x/card.img"), None);
    }

    #[test]
    fn a_path_that_is_not_a_disk_is_refused_before_any_prompt() {
        let error = open(Path::new("/etc/hosts"), None, false, &|| false)
            .err()
            .unwrap();
        assert_eq!(error.code, "failed");
        assert!(error.message.contains("not a whole disk"));
    }

    #[test]
    fn an_empty_file_is_no_drive() {
        let path = std::env::temp_dir().join(format!("ajian-empty-drive-{}", std::process::id()));
        fs::write(&path, b"").unwrap();
        let error = open(&path, None, true, &|| false).err().unwrap();
        let _ = fs::remove_file(&path);
        assert!(error.message.contains("no data"));
    }

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("ajian-{name}-{}", std::process::id()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn opened(folder: &Folder, len: usize) -> Device {
        let path = folder.0.join("drive");
        fs::write(&path, vec![7u8; len]).unwrap();
        open(&path, None, true, &|| false).ok().unwrap()
    }

    #[test]
    fn a_drive_is_open_for_reading_only() {
        use std::io::Write;

        let folder = Folder::new("read-only");
        let device = opened(&folder, 4096);
        // The open file itself refuses, whatever code gets hold of it.
        let mut file = device.file();
        assert!(file.write_all(b"x").is_err());
        assert_eq!(fs::read(device.path()).unwrap(), vec![7u8; 4096]);
    }

    #[test]
    fn another_drive_in_the_same_place_is_not_read() {
        let folder = Folder::new("swapped");
        let path = folder.0.join("drive");
        fs::write(&path, vec![0u8; 8192]).unwrap();
        assert!(open(&path, Some(8192), true, &|| false).is_ok());
        let error = open(&path, Some(4096), true, &|| false).err().unwrap();
        assert!(error.message.contains("another drive"));
    }

    #[test]
    fn a_drive_that_left_is_told_from_a_bad_sector() {
        let folder = Folder::new("left");
        let device = opened(&folder, 4096);
        let read = |source| ajian_io::Error::Read { offset: 0, source };
        assert!(!device.left(&read(io::Error::other("bad sector"))));
        assert!(!device.gone());
        assert_eq!(device.read_at(0, &mut [0u8; 16]).unwrap(), 16);
        #[cfg(unix)]
        {
            assert!(device.left(&read(io::Error::from_raw_os_error(libc::ENXIO))));
            assert!(device.gone());
            // Nothing is read any more, not even what the cache holds.
            assert!(device.read_at(0, &mut [0u8; 16]).is_err());
        }
    }

    #[test]
    fn a_destination_on_the_drive_or_hiding_where_it_leads_is_refused() {
        let folder = Folder::new("dest");
        let device = opened(&folder, 512);
        let hidden = folder.0.join("missing").join("..").join("x");
        assert!(refuse_same_drive(&device, &hidden).is_err());
        assert_eq!(
            refuse_same_drive(&device, &folder.0),
            Err(SAME_DRIVE.to_owned())
        );
        let other = Folder::new("dest-other");
        assert_eq!(
            refuse_same_drive(&device, &other.0.join("new").join("one")),
            Ok(())
        );
    }
}
