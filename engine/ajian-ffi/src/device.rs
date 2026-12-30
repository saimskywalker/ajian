//! Drives read directly, and the sessions that read them.
//!
//! On macOS a drive is opened through the system's `authopen` (see
//! `authopen.rs`): one administrator prompt, then the app reads the raw
//! device itself, read-only. On Windows the elevated broker does the opening
//! (see `uac.rs`). The open drive is kept here by session file
//! until the user releases it or the app ends, so the session's previews and
//! restores read the same drive without asking again, and so does another
//! scan of it. After a restart, or once the drive is gone, the session says
//! so and the drive has to be scanned again.
//!
//! A name such as `disk4` goes to whatever is plugged in next. Drives are
//! therefore told apart by the number the system's registry gave them, which
//! is never used twice; on Windows by what `windisk.rs` makes of the list of
//! devices.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use ajian_core::restore::{Volume, dest_holds_source};
use ajian_io::{Aligned, Cached, DeviceFile, ImageFile, ReadAt};
use ajian_session::Session;

#[cfg(unix)]
use crate::authopen::geometry;
use crate::jobs::lock;
#[cfg(target_os = "macos")]
use crate::media;
use crate::ranges::Ranges;
#[cfg(any(windows, test))]
use crate::watch::{Stop, Watch};
// The same questions, asked of Windows.
#[cfg(windows)]
use crate::windisk::{self as media, geometry};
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

/// How the error starts when nobody can say which drive a destination is on,
/// such as a mounted disk image. The app looks for it.
pub(crate) const UNKNOWN_DRIVE: &str = "cannot tell which drive the destination is on";

/// The error of letting go of a drive that a scan or restore still reads.
/// The app looks for it.
pub(crate) const BUSY: &str = "a scan or restore is still reading this drive";

/// Whether whole drives can be read on this system.
const READS_DRIVES: bool = cfg!(any(target_os = "macos", windows));

/// What a system that cannot answers: Linux, for now.
const NOT_SUPPORTED: &str =
    "reading a drive directly is not possible on this system yet; open an image file instead";

/// The cache in front of a drive: blocks of 512 KiB, 64 of them.
const CACHE_BLOCK: usize = 512 << 10;
const CACHE_BLOCKS: usize = 64;

/// The block size assumed when the device does not say.
const DEFAULT_BLOCK: usize = 512;

/// Whether a drive may have sectors of `block` bytes. Its own word decides
/// how much memory reads take, so it is not taken for everything.
const fn is_sector_size(block: usize) -> bool {
    block.is_power_of_two() && block >= 512 && block <= 64 << 10
}

/// How long a drive may take to say that it is still there.
const ANSWER_LIMIT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 5 });

/// How often the registry is asked which drive this is,
#[cfg(any(target_os = "macos", windows))]
const TRIES: u32 = 3;
/// and how long to wait in between: it changes while drives come and go.
#[cfg(any(target_os = "macos", windows))]
const BETWEEN_TRIES: Duration = Duration::from_millis(50);

/// Which drive this is, whatever its node is called.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Identity {
    /// A disk, by its medium in the system's registry.
    #[cfg(any(target_os = "macos", windows))]
    Disk(media::Identity),
    /// A file standing in for a drive, in tests.
    #[cfg(unix)]
    File { device: u64, inode: u64 },
    /// The system gives files no number; also only in tests.
    #[cfg(not(unix))]
    Unnamed(PathBuf),
}

impl Identity {
    /// Whether `other` is the same drive. On Windows a card in it may be
    /// another one: that is for [`Watch`] to say.
    fn is_same_drive(&self, other: &Self) -> bool {
        #[cfg(windows)]
        if let (Self::Disk(one), Self::Disk(two)) = (self, other) {
            return one.is_same_drive(two);
        }
        self == other
    }

    /// The number the app knows the drive by.
    fn id(&self) -> Option<u64> {
        match self {
            #[cfg(any(target_os = "macos", windows))]
            Self::Disk(medium) => Some(medium.id),
            #[cfg(unix)]
            Self::File { inode, .. } => Some(*inode),
            #[cfg(not(unix))]
            Self::Unnamed(_) => None,
        }
    }
}

/// What a file that is no disk is known by.
#[cfg(unix)]
fn file_identity(_path: &Path, meta: &fs::Metadata) -> Identity {
    use std::os::unix::fs::MetadataExt;

    Identity::File {
        device: meta.dev(),
        inode: meta.ino(),
    }
}

#[cfg(not(unix))]
fn file_identity(path: &Path, _meta: &fs::Metadata) -> Identity {
    Identity::Unnamed(path.to_path_buf())
}

/// Why nobody can say which drive is under a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Missing {
    /// Nothing is there any more, or another drive is.
    Gone,
    /// The system did not answer. The drive may well be there.
    Unknown,
}

/// What is at `path` now; with `file`, only if that is what the open file
/// reads.
fn identity_at(path: &Path, file: Option<&File>) -> std::result::Result<Identity, Missing> {
    #[cfg(windows)]
    if let Some(number) = raw_disk(path)
        .as_deref()
        .and_then(Path::to_str)
        .and_then(ajian_broker::disk::number_in)
    {
        return disk_at(&|| media::identify(number), file);
    }
    #[cfg(target_os = "macos")]
    if let Some(name) = disk_name(path) {
        return disk_at(&|| media::identify(&name), file);
    }
    let not_there = |error: io::Error| match error.kind() {
        io::ErrorKind::NotFound => Missing::Gone,
        _ => Missing::Unknown,
    };
    let there = file_identity(path, &fs::metadata(path).map_err(not_there)?);
    if let Some(file) = file
        && file_identity(path, &file.metadata().map_err(|_| Missing::Unknown)?) != there
    {
        return Err(Missing::Gone);
    }
    Ok(there)
}

/// As [`identity_at`], for a disk that `identify` asks the registry for. It
/// only counts as gone when every try says so.
#[cfg(any(target_os = "macos", windows))]
fn disk_at(
    identify: &dyn Fn() -> std::result::Result<Option<media::Identity>, media::Unknown>,
    file: Option<&File>,
) -> std::result::Result<Identity, Missing> {
    let mut absent = 0u32;
    for number in 0..TRIES {
        if number > 0 {
            thread::sleep(BETWEEN_TRIES);
        }
        match identify() {
            Ok(Some(medium)) => {
                let Some(file) = file else {
                    return Ok(Identity::Disk(medium));
                };
                return if is_open_as(&medium, file)? {
                    Ok(Identity::Disk(medium))
                } else {
                    Err(Missing::Gone)
                };
            }
            Ok(None) => absent = absent.saturating_add(1),
            Err(media::Unknown) => {}
        }
    }
    Err(if absent == TRIES {
        Missing::Gone
    } else {
        Missing::Unknown
    })
}

/// Whether `file` reads the disk `medium`.
#[cfg(target_os = "macos")]
fn is_open_as(medium: &media::Identity, file: &File) -> std::result::Result<bool, Missing> {
    use std::os::unix::fs::MetadataExt;

    let node = file.metadata().map_err(|_| Missing::Unknown)?.rdev();
    let node = libc::dev_t::try_from(node).map_err(|_| Missing::Unknown)?;
    Ok(medium.has_node(node))
}

#[cfg(windows)]
fn is_open_as(medium: &media::Identity, file: &File) -> std::result::Result<bool, Missing> {
    media::is_disk(file, medium.chain).map_err(|media::Unknown| Missing::Unknown)
}

/// The open file of a drive. On Windows it keeps its name, and its open
/// handle, when its card is swapped: what was read from another card is an
/// error, never data.
struct Watched {
    drive: DeviceFile,
    /// `None` where the open file ends with its card.
    #[cfg(any(windows, test))]
    watch: Option<Watch>,
    /// What goes wrong with the drive, in tests.
    #[cfg(test)]
    fault: Mutex<Option<Fault>>,
}

/// The error of a read of the bytes from the first number up to the second,
/// if it fails.
#[cfg(test)]
pub(crate) type Fault = Box<dyn FnMut(u64, u64) -> Option<io::Error> + Send>;

impl Watched {
    /// Watches the card `identity` names, if it can be changed.
    #[cfg(windows)]
    fn new(
        drive: DeviceFile,
        identity: &Identity,
        block: usize,
    ) -> std::result::Result<Self, OpenError> {
        let watch = match identity {
            Identity::Disk(media::Identity {
                medium: media::Medium::Present(Some(count)),
                ..
            }) => {
                let reader = media::CardReader(drive.file().try_clone().map_err(text)?);
                let watch = Watch::new(Box::new(reader), &drive, block, *count);
                Some(watch.map_err(|stop| match stop {
                    Stop::Gone => OpenError::replaced(),
                    Stop::Unsure(why) => why.into(),
                    Stop::Read(error) => text(error).into(),
                })?)
            }
            _ => None,
        };
        Ok(Self {
            drive,
            watch,
            #[cfg(test)]
            fault: Mutex::default(),
        })
    }

    #[cfg(not(windows))]
    #[allow(clippy::unnecessary_wraps)]
    fn new(
        drive: DeviceFile,
        _identity: &Identity,
        _block: usize,
    ) -> std::result::Result<Self, OpenError> {
        Ok(Self {
            drive,
            #[cfg(test)]
            watch: None,
            #[cfg(test)]
            fault: Mutex::default(),
        })
    }

    /// Whether the card is still the one that was opened; `None` when that
    /// cannot be said now.
    #[allow(clippy::unused_self, clippy::unnecessary_wraps)]
    fn is_same_card(&self) -> Option<bool> {
        #[cfg(any(windows, test))]
        if let Some(watch) = &self.watch {
            return match watch.settle(&self.drive) {
                Ok(()) => Some(true),
                Err(Stop::Gone) => Some(false),
                Err(_) => None,
            };
        }
        Some(true)
    }
}

impl ReadAt for Watched {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> ajian_io::Result<usize> {
        #[cfg(test)]
        if let Some(fault) = lock(&self.fault).as_mut()
            && let Some(source) = fault(offset, offset + buf.len() as u64)
        {
            return Err(ajian_io::Error::Read { offset, source });
        }
        #[cfg(any(windows, test))]
        if let Some(watch) = &self.watch {
            let failed = |source| ajian_io::Error::Read { offset, source };
            return watch
                .read_at(&self.drive, offset, buf)
                .map_err(|stop| match stop {
                    Stop::Gone => failed(io::Error::from_raw_os_error(MEDIUM_CHANGED)),
                    Stop::Unsure(why) => failed(io::Error::other(why)),
                    Stop::Read(error) => error,
                });
        }
        self.drive.read_at(offset, buf)
    }

    fn size(&self) -> u64 {
        self.drive.size()
    }
}

/// The system's error for a card that was changed. Only Windows has one;
/// elsewhere any that says the device has gone will do.
#[cfg(windows)]
const MEDIUM_CHANGED: i32 = media::MEDIA_CHANGED;
#[cfg(all(unix, test))]
const MEDIUM_CHANGED: i32 = libc::ENXIO;

/// What the drive could not read.
#[derive(Debug, Default)]
struct Losses {
    /// What was asked for and never came.
    bad: Ranges,
    /// What came after a larger read around it had failed.
    good: Ranges,
}

impl Losses {
    fn failed(&mut self, start: u64, end: u64) {
        for (from, to) in self.good.missing(start, end) {
            self.bad.add(from, to);
        }
    }

    fn came(&mut self, start: u64, end: u64) {
        if self.bad.remove(start, end) {
            self.good.add(start, end);
        }
    }
}

/// A drive, open for reading.
pub(crate) struct Device {
    /// The device node, such as `/dev/rdisk4`.
    path: PathBuf,
    identity: Identity,
    reader: Cached<Aligned<Watched>>,
    losses: Mutex<Losses>,
    /// Set while a thread waits for the drive to say it is there.
    checking: AtomicBool,
    /// Set once it is certain that the device is no longer there. It does
    /// not come back: a card put in again is a new device.
    gone: AtomicBool,
}

impl Device {
    /// Reads `file`, opened read-only from `path`, as a drive: whole blocks
    /// of the size the device states, through a cache. `expected` is the
    /// drive the user chose.
    fn new(path: PathBuf, file: File, expected: &Expected) -> std::result::Result<Self, OpenError> {
        let identity = identity_at(&path, Some(&file)).map_err(|missing| match missing {
            Missing::Gone => OpenError::replaced(),
            Missing::Unknown => "the system does not say which drive this is"
                .to_owned()
                .into(),
        })?;
        if expected.id.is_some() && identity.id().is_some() && identity.id() != expected.id {
            return Err(OpenError::replaced());
        }
        let (block, size) = match geometry(&file) {
            Some((block, count)) => {
                let block = usize::try_from(block)
                    .ok()
                    .filter(|block| is_sector_size(*block))
                    .ok_or_else(|| format!("the drive reports sectors of {block} bytes"))?;
                let size = u64::try_from(block)
                    .ok()
                    .and_then(|b| b.checked_mul(count))
                    .ok_or_else(|| "the drive reports a size that is too large".to_owned())?;
                (block, size)
            }
            // A reader keeps its name when it is empty.
            #[cfg(windows)]
            None if matches!(identity, Identity::Disk(_)) => return Err(OpenError::no_card()),
            // Not a disk: a file standing in for one, in tests.
            None => (DEFAULT_BLOCK, file.metadata().map_err(text)?.len()),
        };
        if size == 0 {
            return Err(OpenError::no_card());
        }
        if expected.size.is_some_and(|expected| expected != size) {
            return Err(OpenError::replaced());
        }
        let reader = Cached::new(
            Aligned::new(
                Watched::new(DeviceFile::new(file, size), &identity, block)?,
                block,
            ),
            CACHE_BLOCK,
            CACHE_BLOCKS,
        );
        Ok(Self {
            path,
            identity,
            reader,
            losses: Mutex::default(),
            checking: AtomicBool::new(false),
            gone: AtomicBool::new(false),
        })
    }

    /// The device node.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    fn file(&self) -> &File {
        self.reader.inner().inner().drive.file()
    }

    /// Whether the drive went away: unplugged, or its card pulled out.
    pub(crate) fn gone(&self) -> bool {
        self.gone.load(Ordering::Relaxed)
    }

    /// How many bytes were asked for and could not be read.
    pub(crate) fn unreadable(&self) -> u64 {
        lock(&self.losses).bad.total()
    }

    /// Counts a place that failed before and was not tried again.
    pub(crate) fn lost(&self, start: u64, end: u64) {
        lock(&self.losses).failed(start, end);
    }

    /// The same drive opened once more, to be read from the start with
    /// nothing remembered.
    fn again(&self, expected: &Expected) -> std::result::Result<Self, OpenError> {
        let file = self.file().try_clone().map_err(text)?;
        let mut device = Self::new(self.path.clone(), file, expected)?;
        // The count in it may have risen since, for the same card. Asked
        // after the new one looked at the card, so that it is that one.
        if device.identity != self.identity && self.replaced() == Some(false) {
            device.identity = self.identity.clone();
        }
        Ok(device)
    }

    /// Whether the drive is still there: it is the one under its name, and
    /// its first block is read again, past the cache. A block that is only
    /// unreadable does not count. `None` when nobody can say.
    fn answers(&self) -> Option<bool> {
        if self.gone() || self.replaced() == Some(true) {
            return Some(false);
        }
        let mut first = [0u8; 1];
        match self.reader.inner().read_at(0, &mut first) {
            Ok(n) => Some(n == 1),
            Err(error) if self.left(&error) => Some(false),
            // Which drive answers here is known, so it is a bad block.
            Err(_) => (self.replaced() == Some(false)).then_some(true),
        }
    }

    /// Whether the drive is certainly not the one under its name any more;
    /// remembers it if so. `None` when the system does not say.
    fn replaced(&self) -> Option<bool> {
        let replaced = match identity_at(&self.path, Some(self.file())) {
            Ok(there) if there.is_same_drive(&self.identity) => {
                !self.reader.inner().inner().is_same_card()?
            }
            Ok(_) | Err(Missing::Gone) => true,
            Err(Missing::Unknown) => return None,
        };
        if replaced {
            self.gone.store(true, Ordering::Relaxed);
        }
        Some(replaced)
    }

    /// Whether a read failed with `error` because that place is bad, while
    /// the drive is there and reads elsewhere. In doubt it is not: who asks
    /// fills such places with zeros, and a drive that is unplugged, swapped,
    /// asleep or stuck must never end as a file of zeros.
    ///
    /// Three things have to agree: the system's error is one of a bad sector,
    /// the drive under the name is certainly the same one, and one of the
    /// places in `good`, which should be readable, gives its data right now.
    pub(crate) fn is_bad_place(&self, error: &ajian_io::Error, good: &[u64]) -> bool {
        let ajian_io::Error::Read { source, .. } = error else {
            return false;
        };
        if self.gone() || self.left(error) || !is_bad_sector(source) {
            return false;
        }
        for at in good {
            // Past the cache: what it remembers says nothing about now.
            match self.reader.inner().read_at(*at, &mut [0u8; 1]) {
                // Asked last, so that the answer covers the read.
                Ok(1) => return self.replaced() == Some(false),
                Err(error) if self.left(&error) => return false,
                Ok(_) | Err(_) => {}
            }
        }
        // Nothing reads: maybe it is dying, maybe it has gone already.
        self.replaced();
        false
    }

    /// Whether `error` means the device is gone and not that an area of it
    /// is bad; remembers it if so. Some readers answer a pulled card with a
    /// plain I/O error: when the disk no longer knows its own size either,
    /// the system is asked whether it is still there.
    fn left(&self, error: &ajian_io::Error) -> bool {
        let ajian_io::Error::Read { source, .. } = error else {
            return false;
        };
        if is_disconnect(source) {
            self.gone.store(true, Ordering::Relaxed);
            return true;
        }
        raw_disk(&self.path).is_some()
            && geometry(self.file()).is_none()
            && self.replaced() == Some(true)
    }
}

/// Whether the system says there is no device behind the file any more.
#[cfg(unix)]
fn is_disconnect(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(libc::ENXIO | libc::ENODEV))
}

#[cfg(windows)]
fn is_disconnect(error: &io::Error) -> bool {
    error.raw_os_error().is_some_and(media::is_disconnect)
}

/// Whether the system's error can mean a bad place.
#[cfg(unix)]
fn is_bad_sector(error: &io::Error) -> bool {
    error.raw_os_error() == Some(libc::EIO)
}

#[cfg(windows)]
fn is_bad_sector(error: &io::Error) -> bool {
    error
        .raw_os_error()
        .is_some_and(ajian_broker::disk::is_bad_sector)
}

impl ReadAt for Device {
    /// Reads through the cache. The cache reads whole blocks, so one bad
    /// sector would hide everything around it: when it fails, just what was
    /// asked for is read, and the cache is left out around that place from
    /// then on. After the drive is gone nothing is tried again.
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> ajian_io::Result<usize> {
        if self.gone() {
            return Err(ajian_io::Error::Read {
                offset,
                source: io::Error::other(DISCONNECTED),
            });
        }
        let len = u64::try_from(buf.len()).unwrap_or(u64::MAX);
        let end = offset.saturating_add(len).min(self.size());
        let block = u64::try_from(CACHE_BLOCK).unwrap_or(1);
        let around = (
            offset.saturating_sub(offset.checked_rem(block).unwrap_or(0)),
            end.checked_next_multiple_of(block).unwrap_or(end),
        );
        let known_bad = lock(&self.losses).bad.touches(around.0, around.1);
        if !known_bad {
            match self.reader.read_at(offset, buf) {
                Err(error) if !self.left(&error) => {}
                result => return result,
            }
        }
        let result = self.reader.inner().read_at(offset, buf);
        match &result {
            Ok(n) => {
                let read = offset.saturating_add(u64::try_from(*n).unwrap_or(0));
                lock(&self.losses).came(offset, read);
            }
            // That a drive left says nothing about the place asked for.
            Err(error) if self.left(error) => {}
            Err(_) => lock(&self.losses).failed(offset, end),
        }
        result
    }

    fn size(&self) -> u64 {
        self.reader.size()
    }
}

/// Why a drive did not open.
pub(crate) struct OpenError {
    /// For the app: `cancelled`, `refused`, `timed_out`, `replaced` (another
    /// drive is in its place), `no_card`, `asking` (an earlier question is
    /// still open), `session_place` (its results would be written to it, or
    /// nobody can say so) or `failed`.
    pub(crate) code: &'static str,
    pub(crate) message: String,
}

impl OpenError {
    fn no_card() -> Self {
        Self {
            code: "no_card",
            message: "the drive has no data to read; is a card in the reader?".to_owned(),
        }
    }

    pub(crate) fn replaced() -> Self {
        Self {
            code: "replaced",
            message: "another drive is connected in its place; look at the list again".to_owned(),
        }
    }
}

/// The drive the user was shown.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Expected {
    pub(crate) size: Option<u64>,
    /// The number the system's registry gave its medium.
    pub(crate) id: Option<u64>,
}

impl From<String> for OpenError {
    fn from(message: String) -> Self {
        Self {
            code: "failed",
            message,
        }
    }
}

/// The name of a whole disk, `\\.\PhysicalDrive4`; `None` for anything else.
#[cfg(windows)]
fn raw_disk(path: &Path) -> Option<PathBuf> {
    let number = ajian_broker::disk::number_in(path.to_str()?)?;
    Some(PathBuf::from(ajian_broker::disk::path_of(number)))
}

/// The raw node of a whole disk named like `/dev/disk4` or `/dev/rdisk4`;
/// `None` for anything else. Only such a path is ever handed to the
/// privileged helper.
#[cfg(not(windows))]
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
/// A drive that is open already and still answers is read again without
/// asking. Otherwise it goes through the system's administrator prompt; this
/// blocks until the user has answered it or `cancelled` says to give up.
/// `expected` is the drive the user was shown: another one took the place of
/// the one they chose, and is not read. With `direct`, the path is opened
/// as this user, without a prompt: that only works for what the user may
/// read anyway, such as a disk image attached with `hdiutil`, and is how
/// the tests read a real device node.
pub(crate) fn open(
    path: &Path,
    expected: &Expected,
    direct: bool,
    cancelled: &dyn Fn() -> bool,
) -> std::result::Result<Device, OpenError> {
    let raw = raw_disk(path);
    let path = raw.as_deref().unwrap_or(path);
    if let Some(device) = open_already(path) {
        // It is the one there now; when the user chose another, this says so.
        return device.again(expected);
    }
    if direct {
        // Where nobody can tell what else lies on a real drive, only a file
        // may stand in for one. Checked before the opening, which for a
        // device can have effects of its own. Windows does not describe a
        // drive as it does files, but its name says enough.
        let stand_in = !(cfg!(windows) && raw.is_some())
            && fs::metadata(path)
                .map_err(|e| format!("{}: {e}", path.display()))?
                .is_file();
        if !stand_in && !READS_DRIVES {
            return Err(NOT_SUPPORTED.to_owned().into());
        }
        if !stand_in && raw.is_none() {
            return Err(not_whole(path));
        }
        let file = OpenOptions::new()
            .read(true)
            .open(path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        return Device::new(path.to_path_buf(), file, expected);
    }
    let Some(raw) = &raw else {
        return Err(not_whole(path));
    };
    if READS_DRIVES {
        // Without its number, nobody could tell that this is the drive the
        // user chose. No password is asked for a drive that is not.
        if expected.id.is_none() {
            return Err("the request does not say which drive was chosen"
                .to_owned()
                .into());
        }
        match identity_at(raw, None) {
            #[cfg(windows)]
            Ok(Identity::Disk(there)) if there.medium == media::Medium::Absent => {
                return Err(OpenError::no_card());
            }
            Ok(there) if there.id() == expected.id => {}
            Ok(_) => return Err(OpenError::replaced()),
            Err(Missing::Gone) => {
                return Err(format!("{} is not there any more", raw.display()).into());
            }
            Err(Missing::Unknown) => {
                return Err(format!("the system does not say what {} is", raw.display()).into());
            }
        }
    }
    let file = open_with_prompt(raw, cancelled)?;
    Device::new(raw.clone(), file, expected)
}

fn not_whole(path: &Path) -> OpenError {
    format!("{} is not a whole disk", path.display()).into()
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

#[cfg(windows)]
fn open_with_prompt(
    raw: &Path,
    cancelled: &dyn Fn() -> bool,
) -> std::result::Result<File, OpenError> {
    let number = raw.to_str().and_then(ajian_broker::disk::number_in);
    let number = number.ok_or_else(|| not_whole(raw))?;
    crate::uac::open_with_prompt(number, cancelled)
}

#[cfg(not(any(target_os = "macos", windows)))]
fn open_with_prompt(
    _raw: &Path,
    _cancelled: &dyn Fn() -> bool,
) -> std::result::Result<File, OpenError> {
    Err(NOT_SUPPORTED.to_owned().into())
}

/// The external drives that are connected now. Only for Windows; on macOS
/// the app asks `diskutil`.
pub(crate) fn list() -> Result<Vec<crate::wire::Drive>> {
    #[cfg(windows)]
    return media::list();
    #[cfg(not(windows))]
    Err("the drives are not listed by the engine on this system".to_owned())
}

static OPEN: LazyLock<Mutex<HashMap<PathBuf, Arc<Device>>>> = LazyLock::new(Mutex::default);

/// Keeps `device` open for the session file `session`. The other sessions
/// of the same drive read it from now on, so that it is open once. Those of
/// a drive that was in its place before have lost theirs.
pub(crate) fn keep(session: &Path, device: &Arc<Device>) {
    let mut open = lock(&OPEN);
    open.retain(|_, old| old.path != device.path || old.identity == device.identity);
    for old in open.values_mut() {
        if old.identity == device.identity {
            *old = Arc::clone(device);
        }
    }
    open.insert(session.to_path_buf(), Arc::clone(device));
}

/// Forgets that `session` has a drive. Other sessions keep it.
pub(crate) fn forget(session: &Path) {
    lock(&OPEN).remove(session);
}

/// The drives a scan or restore is reading, once per reader.
static IN_USE: Mutex<Vec<Arc<Device>>> = Mutex::new(Vec::new());

/// Says that a drive is being read, as long as it exists.
pub(crate) struct InUse(Arc<Device>);

impl InUse {
    pub(crate) fn new(device: &Arc<Device>) -> Self {
        lock(&IN_USE).push(Arc::clone(device));
        Self(Arc::clone(device))
    }
}

impl Drop for InUse {
    fn drop(&mut self) {
        let mut used = lock(&IN_USE);
        if let Some(at) = used.iter().position(|device| Arc::ptr_eq(device, &self.0)) {
            used.swap_remove(at);
        }
    }
}

/// Lets go of the drive of `session`, for every session that reads it. An
/// error while a scan or restore reads it, of whichever session.
pub(crate) fn release(session: &Path) -> Result<()> {
    if let Some(device) = kept(session) {
        let used = lock(&IN_USE);
        if used.iter().any(|used| used.identity == device.identity) {
            return Err(BUSY.to_owned());
        }
        drop_all(&device);
    }
    Ok(())
}

fn drop_all(device: &Device) {
    lock(&OPEN).retain(|_, kept| kept.identity != device.identity);
}

fn kept(session: &Path) -> Option<Arc<Device>> {
    lock(&OPEN).get(session).cloned()
}

/// The open drive at `path`, unless it is certain that it is not the one
/// there any more. One that is only slow is not asked for a password again.
fn open_already(path: &Path) -> Option<Arc<Device>> {
    let device = lock(&OPEN)
        .values()
        .find(|device| device.path == path)
        .cloned()?;
    (answers_now(&device) != Some(false)).then_some(device)
}

/// Whether `device` is still there; `None` when it does not say in time.
fn answers_now(device: &Arc<Device>) -> Option<bool> {
    let started = Instant::now();
    loop {
        if let Some(answer) = answers_soon(std::slice::from_ref(device))
            .into_iter()
            .next()?
        {
            return Some(answer);
        }
        // Somebody else is asking it: that takes a moment.
        if started.elapsed() >= ANSWER_LIMIT {
            return None;
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// Whether each drive of `devices` is still there and gives data; `None`
/// when it did not say in time. They are asked at the same time, since one
/// that is failing may take long.
fn answers_soon(devices: &[Arc<Device>]) -> Vec<Option<bool>> {
    let started = Instant::now();
    let waiting: Vec<Option<mpsc::Receiver<Option<bool>>>> = devices
        .iter()
        .map(|device| {
            // One that still has not answered an earlier question is not
            // asked again: the threads would pile up.
            if device.checking.swap(true, Ordering::AcqRel) {
                return None;
            }
            let (say, hear) = mpsc::channel();
            let asked = Arc::clone(device);
            let spawned = thread::Builder::new()
                .name("ajian-drive-check".to_owned())
                .spawn(move || {
                    let answer = asked.answers();
                    asked.checking.store(false, Ordering::Release);
                    let _ = say.send(answer);
                });
            if spawned.is_err() {
                device.checking.store(false, Ordering::Release);
                return None;
            }
            Some(hear)
        })
        .collect();
    waiting
        .into_iter()
        .zip(devices)
        .map(|(hear, device)| {
            if device.gone() {
                return Some(false);
            }
            let left = ANSWER_LIMIT.saturating_sub(started.elapsed());
            hear?.recv_timeout(left).ok()?
        })
        .collect()
}

/// Whether the drive of each of `sessions` is open and still gives data;
/// `None` when it does not say in time. A drive that stopped giving data is
/// let go of: a card that was pulled out and put back has to be opened
/// again anyway.
pub(crate) fn are_open(sessions: &[PathBuf]) -> Vec<Option<bool>> {
    let kept: Vec<Option<Arc<Device>>> = sessions.iter().map(|session| kept(session)).collect();
    // Every drive is asked once, however many sessions read it.
    let mut drives: Vec<Arc<Device>> = Vec::new();
    for device in kept.iter().flatten() {
        if !drives.iter().any(|known| Arc::ptr_eq(known, device)) {
            drives.push(Arc::clone(device));
        }
    }
    let answers = answers_soon(&drives);
    for (drive, answer) in drives.iter().zip(&answers) {
        if *answer == Some(false) {
            drop_all(drive);
        }
    }
    kept.iter()
        .map(|device| match device {
            None => Some(false),
            Some(device) => drives
                .iter()
                .zip(&answers)
                .find(|(drive, _)| Arc::ptr_eq(drive, device))
                .and_then(|(_, answer)| *answer),
        })
        .collect()
}

/// As [`are_open`], for one session.
pub(crate) fn is_open(session: &Path) -> Option<bool> {
    are_open(&[session.to_path_buf()]).into_iter().next()?
}

/// As if the drive of `session` had been pulled out.
/// Lets the reads of a session's drive fail as `fault` says, in tests.
#[cfg(test)]
pub(crate) fn set_fault(session: &Path, fault: Option<Fault>) {
    let device = kept(session).unwrap();
    *lock(&device.reader.inner().inner().fault) = fault;
}

#[cfg(test)]
pub(crate) fn pull_out(session: &Path) {
    kept(session).unwrap().gone.store(true, Ordering::Relaxed);
}

/// The device node a session of a drive scanned, from its source
/// identifier; `None` for a session of an image file.
pub(crate) fn node_of(identifier: &str) -> Option<&str> {
    identifier.strip_prefix(IDENTIFIER_PREFIX)
}

/// Where a session reads from.
pub(crate) struct Source {
    pub(crate) reader: Arc<dyn ReadAt>,
    /// The same once more, when it is a drive. It stays open as long as
    /// this value, whoever releases it meanwhile.
    pub(crate) device: Option<Arc<Device>>,
}

/// What `session` reads: its open drive, or the image file `image`.
pub(crate) fn source_of(
    session_path: &Path,
    session: &Session,
    image: Option<&Path>,
) -> Result<Source> {
    let info = session.source().map_err(text)?;
    if node_of(&info.identifier).is_some() {
        let device = kept(session_path).ok_or(NOT_OPEN)?;
        return Ok(Source {
            reader: Arc::clone(&device) as Arc<dyn ReadAt>,
            device: Some(device),
        });
    }
    let image = image.ok_or("the request names no image file")?;
    Ok(Source {
        reader: Arc::new(ImageFile::open(image).map_err(text)?),
        device: None,
    })
}

/// An error when `device` is certainly gone. One that is slow to answer, as
/// failing drives are, is still worth reading.
pub(crate) fn require(device: &Arc<Device>) -> Result<()> {
    if answers_now(device) == Some(false) {
        Err(NOT_OPEN.to_owned())
    } else {
        Ok(())
    }
}

/// The name of the disk behind a device node: `disk4` for `/dev/rdisk4`.
#[cfg(target_os = "macos")]
fn disk_name(node: &Path) -> Option<String> {
    let raw = raw_disk(node)?;
    let name = raw.file_name()?.to_str()?;
    name.strip_prefix('r').map(str::to_owned)
}

/// The nearest folder at or above `dest` that exists: a folder that does not
/// exist yet is made in it.
fn existing_folder(dest: &Path) -> Result<&Path> {
    for path in dest.ancestors() {
        match fs::metadata(path) {
            Ok(_) => return Ok(path),
            // Not a link to something that is missing: where that leads
            // cannot be said.
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    && fs::symlink_metadata(path).is_err() => {}
            Err(error) => return Err(format!("{UNKNOWN_DRIVE}: {}: {error}", path.display())),
        }
    }
    Err("the destination is not a full path".to_owned())
}

/// Refuses `dest` when writing there would write to `device`: any volume of
/// the same physical drive counts, not only the one being scanned. Refuses
/// as well when the system does not say. The folder need not exist yet.
pub(crate) fn refuse_same_drive(device: &Device, dest: &Path) -> Result<()> {
    refuse_place(&device.identity, device.path(), dest)
}

fn refuse_place(identity: &Identity, source: &Path, dest: &Path) -> Result<()> {
    // Where `missing/..` leads is only known once `missing` exists.
    if dest.components().any(|part| part == Component::ParentDir) {
        return Err("the destination folder must not contain `..`".to_owned());
    }
    let folder = existing_folder(dest)?;
    let same = match identity {
        #[cfg(any(target_os = "macos", windows))]
        Identity::Disk(medium) => media::folder_is_on(&medium.chain, folder)?,
        // A file standing in for a drive, in tests.
        _ => dest_holds_source(source, dest) || folder == source,
    };
    if same {
        return Err(SAME_DRIVE.to_owned());
    }
    Ok(())
}

/// As [`refuse_same_drive`] for the session file `session`, before the
/// drive at `path` is opened and the user is asked for anything. What
/// cannot be said about the drive itself is left to the opening.
pub(crate) fn refuse_session_place(path: &Path, expected: &Expected, session: &Path) -> Result<()> {
    if !READS_DRIVES || raw_disk(path).is_none() {
        return Ok(());
    }
    let Ok(identity) = identity_at(path, None) else {
        return Ok(());
    };
    // Another drive than the one that was chosen: the opening says so.
    if identity.id().is_none() || identity.id() != expected.id {
        return Ok(());
    }
    refuse_place(&identity, path, session)
}

/// Opens the new folder `folder` and refuses as [`refuse_same_drive`] does,
/// now for the folder that is open: a path may lead elsewhere a moment
/// later. Every file has to be on the volume this returns.
pub(crate) fn checked_volume(device: &Device, folder: &Path) -> Result<Volume> {
    let volume = Volume::of(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let same = match &device.identity {
        #[cfg(any(target_os = "macos", windows))]
        Identity::Disk(medium) => media::open_folder_is_on(&medium.chain, volume.folder())?,
        _ => dest_holds_source(device.path(), folder),
    };
    if same {
        return Err(SAME_DRIVE.to_owned());
    }
    Ok(volume)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::watch::Count;
    use crate::watch::tests::Slot;

    const ANY: Expected = Expected {
        size: None,
        id: None,
    };

    fn sized(size: u64) -> Expected {
        Expected {
            size: Some(size),
            id: None,
        }
    }

    #[cfg(windows)]
    #[test]
    fn only_whole_disks_go_to_the_broker() {
        let whole = Path::new(r"\\.\PhysicalDrive4");
        assert_eq!(raw_disk(whole), Some(whole.to_path_buf()));
        for bad in [r"\\.\C:", r"C:\x", r"\\.\PhysicalDrive4\x", "/dev/disk4"] {
            assert_eq!(raw_disk(Path::new(bad)), None, "{bad}");
        }
    }

    /// A drive that nobody has, or of which nobody says which one is meant:
    /// Windows is not even asked for permission.
    #[cfg(windows)]
    #[test]
    fn no_question_is_asked_for_a_drive_that_is_not_known() {
        let path = Path::new(r"\\.\PhysicalDrive9999");
        let error = open(path, &ANY, false, &|| false).err().unwrap();
        assert!(error.message.contains("which drive"), "{}", error.message);
        let chosen = Expected {
            size: None,
            id: Some(1),
        };
        let error = open(path, &chosen, false, &|| false).err().unwrap();
        assert!(error.message.contains("not there"), "{}", error.message);
    }

    /// A real drive, as the broker would open it. Only read.
    #[cfg(windows)]
    #[test]
    fn a_real_drive_is_read_and_protected() {
        let path = PathBuf::from(r"\\.\PhysicalDrive0");
        let device = match open(&path, &ANY, true, &|| false) {
            Ok(device) => device,
            Err(error) => {
                println!("skipped, no administrator rights? {}", error.message);
                return;
            }
        };
        assert!(ajian_broker::windows::is_read_only(device.file()).unwrap());
        assert_eq!(device.answers(), Some(true));
        // Neither a whole sector, nor on its border.
        let mut sector = [0u8; 512];
        assert_eq!(device.read_at(0, &mut sector).unwrap(), 512);
        let mut piece = [0u8; 7];
        assert_eq!(device.read_at(505, &mut piece).unwrap(), 7);
        assert_eq!(piece, sector[505..]);
        let mut end = [0u8; 100];
        let read = device.read_at(device.size() - 10, &mut end);
        assert_eq!(read.unwrap(), 10);
        // The folder of the system is on some drive, and never on "another
        // one" when it is this one.
        let system = std::env::var_os("SystemRoot").unwrap();
        let system = Path::new(&system);
        let number = ajian_broker::disk::number_in(path.to_str().unwrap()).unwrap();
        if media::folder_is_on(&number, system) == Ok(true) {
            let inside = system.join("Temp").join("x");
            let refused = refuse_same_drive(&device, &inside);
            assert_eq!(refused, Err(SAME_DRIVE.to_owned()));
            let refused = checked_volume(&device, system).map(|_| ());
            assert_eq!(refused, Err(SAME_DRIVE.to_owned()));
        } else {
            println!("skipped: the system is not on this drive");
        }
    }

    #[test]
    fn only_sectors_of_a_sensible_size_are_believed() {
        for good in [512, 1024, 4096, 65536] {
            assert!(is_sector_size(good), "{good}");
        }
        for bad in [0, 1, 256, 513, 4097, 131_072, 1 << 31, usize::MAX] {
            assert!(!is_sector_size(bad), "{bad}");
        }
    }

    /// A device whose file stands in for the card in `reader`.
    fn watched(folder: &Folder, reader: &Slot) -> Device {
        let mut device = opened(folder, 4 * CACHE_BLOCK);
        let file = OpenOptions::new().read(true).open(device.path()).unwrap();
        let drive = DeviceFile::new(file, device.size());
        // What is asked about the card is answered by `reader`.
        let watch = Watch::new(Box::new(reader.clone()), &drive, 512, 0).unwrap();
        let watched = Watched {
            drive,
            watch: Some(watch),
            fault: Mutex::default(),
        };
        device.reader = Cached::new(Aligned::new(watched, 512), CACHE_BLOCK, CACHE_BLOCKS);
        device
    }

    /// A reader whose card is swapped: the open file goes on reading.
    #[test]
    fn nothing_is_read_from_another_card() {
        let folder = Folder::new("card");
        let reader = Slot::new(vec![7u8; 4 * CACHE_BLOCK]);
        let device = watched(&folder, &reader);
        let mut buf = [0u8; 16];
        assert_eq!(device.read_at(0, &mut buf).unwrap(), 16);
        // Nothing on it is telling, so the count is enough.
        reader.set(|fake| fake.count += 1);
        // The data would come, and is not given out.
        let far = u64::try_from(2 * CACHE_BLOCK).unwrap();
        assert!(device.read_at(far, &mut buf).is_err());
        assert!(device.gone());
        // Not even what is remembered, and it counts as no bad place.
        assert!(device.read_at(0, &mut buf).is_err());
        assert_eq!(device.unreadable(), 0);
        // The same when it is only asked.
        let folder = Folder::new("card-asked");
        let reader = Slot::new(vec![7u8; 4 * CACHE_BLOCK]);
        let device = watched(&folder, &reader);
        assert_eq!(device.answers(), Some(true));
        reader.set(|fake| fake.count += 1);
        assert_eq!(device.answers(), Some(false));
        assert!(device.gone());
    }

    #[test]
    fn a_card_that_cannot_be_asked_about_fails_the_read_only() {
        let folder = Folder::new("card-unsure");
        let reader = Slot::new(vec![7u8; 4 * CACHE_BLOCK]);
        let device = watched(&folder, &reader);
        // Once through the cache and once without it, and four times each.
        reader.set(|fake| fake.answers = vec![Count::Failed("busy".to_owned()); 8].into());
        let mut buf = [0u8; 16];
        assert!(device.read_at(0, &mut buf).is_err());
        assert!(!device.gone());
        assert_eq!(device.unreadable(), 16);
        assert_eq!(device.read_at(0, &mut buf).unwrap(), 16);
        assert_eq!(device.unreadable(), 0);
    }

    /// A failed read of `code` that the drive `device` gave at some place.
    #[cfg(unix)]
    fn failure(code: i32) -> ajian_io::Error {
        ajian_io::Error::Read {
            offset: 4096,
            source: io::Error::from_raw_os_error(code),
        }
    }

    /// Lets every read of `device` fail that touches one of `places`.
    #[cfg(unix)]
    fn fail_at(device: &Device, places: &'static [u64], code: i32) {
        *lock(&device.reader.inner().inner().fault) = Some(Box::new(move |start, end| {
            let hit = places.iter().any(|at| (start..end).contains(at));
            hit.then(|| io::Error::from_raw_os_error(code))
        }));
    }

    #[cfg(unix)]
    #[test]
    fn a_place_is_bad_only_while_the_drive_proves_that_it_is_there() {
        let folder = Folder::new("bad-place");
        let device = opened(&folder, 4 * CACHE_BLOCK);
        let bad = failure(libc::EIO);
        assert!(device.is_bad_place(&bad, &[0]));
        // Nothing to prove it with.
        assert!(!device.is_bad_place(&bad, &[]));
        // Any one place that reads is enough, and one past the end is none.
        fail_at(&device, &[0, 8192], libc::EIO);
        assert!(!device.is_bad_place(&bad, &[0, 8192]));
        assert!(!device.is_bad_place(&bad, &[0, 1 << 40]));
        assert!(device.is_bad_place(&bad, &[0, 8192, 65536]));
        // The cache remembers this place; the drive does not give it now.
        fail_at(&device, &[], libc::EIO);
        assert_eq!(device.read_at(8192, &mut [0u8; 16]).unwrap(), 16);
        fail_at(&device, &[8192], libc::EIO);
        assert_eq!(device.read_at(8192, &mut [0u8; 16]).unwrap(), 16);
        assert!(!device.is_bad_place(&bad, &[8192]));
        assert!(!device.gone());

        // Errors of a drive that is busy, asleep or not to be read now, and
        // failures that are not from the system.
        fail_at(&device, &[], libc::EIO);
        for code in [
            libc::EBUSY,
            libc::ETIMEDOUT,
            libc::EAGAIN,
            libc::EACCES,
            libc::EBADF,
            libc::EINVAL,
        ] {
            assert!(!device.is_bad_place(&failure(code), &[0]), "{code}");
        }
        for source in [
            io::Error::other("the drive does not say which card it holds"),
            io::Error::from(io::ErrorKind::UnexpectedEof),
        ] {
            let error = ajian_io::Error::Read { offset: 0, source };
            assert!(!device.is_bad_place(&error, &[0]), "{error}");
        }
        let outside = ajian_io::Error::OutOfBounds {
            offset: 0,
            len: 1,
            size: 0,
        };
        assert!(!device.is_bad_place(&outside, &[0]));
        assert!(!device.gone());

        // That the drive has left may be said by the place that should read.
        fail_at(&device, &[0], libc::ENXIO);
        assert!(!device.is_bad_place(&bad, &[0, 65536]));
        assert!(device.gone());
        fail_at(&device, &[], libc::EIO);
        assert!(!device.is_bad_place(&bad, &[0]));
    }

    /// The error is that of a bad sector, and the open file goes on reading.
    #[cfg(unix)]
    #[test]
    fn a_swapped_drive_has_no_bad_places() {
        let bad = failure(libc::EIO);
        let folder = Folder::new("bad-swapped");
        let device = opened(&folder, 4 * CACHE_BLOCK);
        assert!(device.is_bad_place(&bad, &[0]));
        fs::rename(device.path(), folder.0.join("away")).unwrap();
        fs::write(device.path(), vec![1u8; 4 * CACHE_BLOCK]).unwrap();
        assert!(!device.is_bad_place(&bad, &[0]));
        assert!(device.gone());

        // A reader that keeps its name, as on Windows.
        let folder = Folder::new("bad-card");
        let reader = Slot::new(vec![7u8; 4 * CACHE_BLOCK]);
        let device = watched(&folder, &reader);
        assert!(device.is_bad_place(&bad, &[0]));
        // It does not say which card it holds: no proof.
        reader.set(|fake| fake.answers = vec![Count::Failed("busy".to_owned()); 8].into());
        assert!(!device.is_bad_place(&bad, &[0]));
        assert!(!device.gone());
        reader.set(|fake| {
            fake.answers.clear();
            fake.count += 1;
        });
        assert!(!device.is_bad_place(&bad, &[0]));
        assert!(device.gone());
    }

    #[test]
    fn a_session_file_may_only_be_kept_elsewhere() {
        let folder = Folder::new("session-place");
        let session = folder.0.join("one.ajian");
        // A file standing in for a drive is looked at once it is open.
        let file = folder.0.join("drive");
        assert_eq!(refuse_session_place(&file, &ANY, &session), Ok(()));
        // The computer's own drive, which nobody opens for this.
        #[cfg(target_os = "macos")]
        {
            let place = |disk: &Path, id| {
                refuse_session_place(disk, &Expected { size: None, id }, &session)
            };
            let own = (0..32)
                .map(|n| PathBuf::from(format!("/dev/disk{n}")))
                .find(|disk| {
                    let id = identity_at(disk, None).ok().and_then(|there| there.id());
                    let refused = place(disk, id) == Err(SAME_DRIVE.to_owned());
                    // Another drive than the chosen one is for `open` to say.
                    assert_eq!(place(disk, id.map(|id| id ^ 1)), Ok(()));
                    assert_eq!(place(disk, None), Ok(()));
                    refused
                });
            assert!(own.is_some());
        }
    }

    #[cfg(not(windows))]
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
        let error = open(Path::new("/etc/hosts"), &ANY, false, &|| false)
            .err()
            .unwrap();
        assert_eq!(error.code, "failed");
        assert!(error.message.contains("not a whole disk"));
    }

    #[test]
    fn an_empty_file_is_no_drive() {
        let path = std::env::temp_dir().join(format!("ajian-empty-drive-{}", std::process::id()));
        fs::write(&path, b"").unwrap();
        let error = open(&path, &ANY, true, &|| false).err().unwrap();
        let _ = fs::remove_file(&path);
        assert_eq!(error.code, "no_card");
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
        open(&path, &ANY, true, &|| false).ok().unwrap()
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
        assert!(open(&path, &sized(8192), true, &|| false).is_ok());
        let error = open(&path, &sized(4096), true, &|| false).err().unwrap();
        assert_eq!(error.code, "replaced");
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

    /// Two cards of the same model have the same size: only their numbers
    /// tell them apart.
    #[cfg(unix)]
    #[test]
    fn a_drive_of_the_same_size_in_its_place_is_not_taken_for_it() {
        let folder = Folder::new("same-size");
        let device = opened(&folder, 4096);
        let path = device.path().to_path_buf();
        let chosen = Expected {
            size: Some(4096),
            id: device.identity.id(),
        };
        assert!(open(&path, &chosen, true, &|| false).is_ok());
        assert_eq!(device.answers(), Some(true));

        let other = folder.0.join("other");
        fs::write(&other, vec![9u8; 4096]).unwrap();
        fs::rename(&other, &path).unwrap();
        let error = open(&path, &chosen, true, &|| false).err().unwrap();
        assert_eq!(error.code, "replaced");
        // The one that was open is known to be gone, too.
        let device = Arc::new(device);
        assert_eq!(require(&device), Err(NOT_OPEN.to_owned()));
        assert!(device.gone());
    }

    #[test]
    fn a_drive_is_open_once_and_can_be_let_go_of() {
        let folder = Folder::new("once");
        let device = Arc::new(opened(&folder, 4096));
        let (one, two) = (folder.0.join("one"), folder.0.join("two"));
        keep(&one, &device);
        // Scanned again: the drive that is open is used, not the path.
        let again = Arc::new(open(device.path(), &ANY, false, &|| false).ok().unwrap());
        keep(&two, &again);
        assert!(Arc::ptr_eq(&kept(&one).unwrap(), &again));
        assert_eq!(are_open(&[one.clone(), two.clone()]), [Some(true); 2]);
        assert_eq!(is_open(&folder.0.join("three")), Some(false));
        // One session less, and then none.
        forget(&two);
        assert_eq!(is_open(&one), Some(true));
        keep(&two, &again);
        // Not while something reads it, for whichever session.
        let (scan, restore) = (InUse::new(&again), InUse::new(&device));
        assert_eq!(release(&two), Err(BUSY.to_owned()));
        drop(scan);
        assert_eq!(release(&one), Err(BUSY.to_owned()));
        assert_eq!(is_open(&one), Some(true));
        drop(restore);
        assert_eq!(release(&one), Ok(()));
        assert_eq!(are_open(&[one, two]), [Some(false); 2]);
        assert!(open(device.path(), &ANY, false, &|| false).is_err());
    }

    #[test]
    fn a_drive_that_does_not_answer_holds_nobody_up() {
        let folder = Folder::new("busy");
        let device = Arc::new(opened(&folder, 4096));
        let session = folder.0.join("one");
        keep(&session, &device);
        device.checking.store(true, Ordering::Release);
        assert_eq!(is_open(&session), None);
        // Not knowing neither lets go of it nor refuses to read it, and
        // nobody is asked for a password again.
        assert_eq!(require(&device), Ok(()));
        assert!(open_already(device.path()).is_some());
        device.checking.store(false, Ordering::Release);
        assert_eq!(is_open(&session), Some(true));
        release(&session).unwrap();
    }

    /// Only certainty lets go of a drive for good.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_registry_that_does_not_answer_is_no_drive_that_left() {
        use std::cell::Cell;

        let asked = Cell::new(0u32);
        let there = || media::identify("disk0");
        let after = |answers: [Option<()>; 2]| {
            asked.set(0);
            disk_at(
                &|| {
                    let number = usize::try_from(asked.replace(asked.get() + 1)).unwrap();
                    match answers.get(number) {
                        Some(Some(())) => Ok(None),
                        Some(None) => Err(media::Unknown),
                        None => there(),
                    }
                },
                None,
            )
        };
        let disk = there().unwrap().unwrap();
        for answers in [[None, None], [Some(()), None], [Some(()), Some(())]] {
            assert_eq!(after(answers), Ok(Identity::Disk(disk.clone())));
        }
        let unknown = disk_at(&|| Err(media::Unknown), None);
        assert_eq!(unknown, Err(Missing::Unknown));
        assert_eq!(disk_at(&|| Ok(None), None), Err(Missing::Gone));
    }

    /// The drive says it is larger than what can be read, by a real failed
    /// read of the system.
    #[test]
    fn what_a_drive_cannot_read_is_counted_once() {
        const KIB: usize = 1024;
        let folder = Folder::new("losses");
        let device = opened(&folder, 2048 * KIB);
        let file = OpenOptions::new().write(true).open(device.path()).unwrap();
        file.set_len(1024 * 1024 + 64 * 1024).unwrap();
        let mut buf = vec![0u8; 1024 * KIB];

        assert_eq!(device.read_at(0, &mut buf).unwrap(), 1024 * KIB);
        assert_eq!(device.unreadable(), 0);
        for _ in 0..2 {
            let read = device.read_at(1024 * 1024, &mut buf);
            assert!(matches!(read, Err(ajian_io::Error::Read { .. })));
            assert_eq!(device.unreadable(), 1024 * 1024);
        }
        // A smaller read gets what is there, although the block of the
        // cache around it fails; and that stays known.
        let mut piece = vec![0u8; 64 * KIB];
        assert_eq!(device.read_at(1024 * 1024, &mut piece).unwrap(), 64 * KIB);
        assert!(piece.iter().all(|b| *b == 7));
        assert_eq!(device.unreadable(), 960 * 1024);
        assert!(device.read_at(1024 * 1024, &mut buf).is_err());
        assert_eq!(device.unreadable(), 960 * 1024);
        assert!(!device.gone());
        // Scanned again, it starts with nothing held against it.
        assert_eq!(device.again(&ANY).ok().unwrap().unreadable(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_destination_nobody_can_place_is_refused() {
        let folder = Folder::new("dest-odd");
        let device = opened(&folder, 512);
        let other = Folder::new("dest-odd-other");
        let link = other.0.join("link");
        std::os::unix::fs::symlink(other.0.join("nowhere"), &link).unwrap();
        let file = other.0.join("file");
        fs::write(&file, b"x").unwrap();
        for dest in [link.join("out"), file.join("out")] {
            let error = refuse_same_drive(&device, &dest).unwrap_err();
            assert!(error.starts_with(UNKNOWN_DRIVE), "{error}");
        }
        assert!(refuse_same_drive(&device, Path::new("relative")).is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_partition_is_no_drive() {
        let error = open(Path::new("/dev/null"), &ANY, true, &|| false)
            .err()
            .unwrap();
        assert!(error.message.contains("not a whole disk"));
        // The prompt is not even shown without knowing which drive is meant.
        let error = open(Path::new("/dev/disk9999"), &ANY, false, &|| false)
            .err()
            .unwrap();
        assert!(error.message.contains("which drive"));
    }
}
