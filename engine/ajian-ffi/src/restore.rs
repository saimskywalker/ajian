//! A restore on a thread of its own.

use std::fs;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use ajian_core::Namer;
use ajian_core::rescue::{Damaged, Effort, Guard, Rescued, restore_in_part};
use ajian_core::restore::{Volume, dest_holds_source, restore_into};
use ajian_io::ReadAt;
use ajian_session::{ItemId, Session};
use serde::Serialize;

use crate::device::{self, DISCONNECTED, Device, InUse, Source};
use crate::jobs::{self, Job, SessionInUse, lock};
use crate::{Result, text};

/// What became of one file.
#[derive(Debug, Clone, Serialize)]
struct FileResult {
    id: i64,
    /// Where the file was written; `None` when it was not.
    path: Option<String>,
    /// Why it was not written.
    error: Option<String>,
    /// Whether that is because the source could not be read; otherwise the
    /// destination is to blame.
    unreadable: bool,
    /// How many bytes of the written file could not be read, and are zero in
    /// it. Such a file is not whole, and `path` says so too.
    missing: u64,
    /// Whether the start of the file is among them.
    start_missing: bool,
}

impl FileResult {
    fn failed(id: i64, error: String, unreadable: bool) -> Self {
        Self {
            id,
            path: None,
            error: Some(error),
            unreadable,
            missing: 0,
            start_missing: false,
        }
    }

    fn written(id: i64, path: &Path) -> Self {
        Self {
            id,
            path: Some(path.to_string_lossy().into_owned()),
            error: None,
            unreadable: false,
            missing: 0,
            start_missing: false,
        }
    }
}

/// The state of a restore, as the app polls it.
#[derive(Debug, Clone, Default, Serialize)]
pub(crate) struct RestoreState {
    files_done: u64,
    files_total: u64,
    /// Bytes of the files dealt with, written or not.
    bytes_done: u64,
    bytes_total: u64,
    /// The file being written.
    current: Option<String>,
    /// Files written whole.
    saved: u64,
    saved_bytes: u64,
    /// Those of them that were compared with a second reading of the source.
    /// One that was read only after an error is not read once more.
    verified: u64,
    /// Files written with gaps. Not counted in `saved`.
    partial: u64,
    /// How many bytes are missing in those.
    missing_bytes: u64,
    /// Whether the whole files are done, and the damaged ones are being read
    /// again.
    retrying: bool,
    failed: u64,
    /// Those of the failed ones the source could not give.
    unreadable: u64,
    done: bool,
    cancelled: bool,
    /// Why the restore as a whole could not go on.
    error: Option<String>,
    /// One entry per file dealt with. Sent only with the last state.
    results: Vec<FileResult>,
}

/// A restore that is running or has ended.
pub(crate) struct RestoreJob {
    cancel: AtomicBool,
    state: Mutex<RestoreState>,
}

impl RestoreJob {
    pub(crate) fn snapshot(&self) -> RestoreState {
        let state = lock(&self.state);
        RestoreState {
            current: state.current.clone(),
            error: state.error.clone(),
            results: if state.done {
                state.results.clone()
            } else {
                Vec::new()
            },
            ..*state
        }
    }

    /// Tells the restore to end. Files already written stay.
    pub(crate) fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Notes what became of a file of `size` bytes; `verified` when it was
    /// compared with the source.
    fn record(&self, size: u64, result: FileResult, verified: bool) {
        let mut state = lock(&self.state);
        state.files_done = state.files_done.saturating_add(1);
        state.bytes_done = state.bytes_done.saturating_add(size);
        if result.path.is_none() {
            state.failed = state.failed.saturating_add(1);
            if result.unreadable {
                state.unreadable = state.unreadable.saturating_add(1);
            }
        } else if result.missing > 0 {
            state.partial = state.partial.saturating_add(1);
            state.missing_bytes = state.missing_bytes.saturating_add(result.missing);
        } else {
            state.saved = state.saved.saturating_add(1);
            state.saved_bytes = state.saved_bytes.saturating_add(size);
            if verified {
                state.verified = state.verified.saturating_add(1);
            }
        }
        state.results.push(result);
    }

    fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn set_current(&self, relative: &Path) {
        lock(&self.state).current = Some(relative.to_string_lossy().into_owned());
    }
}

/// The answer to a request that starts a restore.
#[derive(Debug, Serialize)]
pub(crate) struct Started {
    pub(crate) job: u64,
    /// The folder the files go into.
    pub(crate) folder: String,
}

/// Whether `name` is one plain folder name, with nothing that could lead
/// out of the destination.
fn is_plain_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', ':', '\0'])
}

/// Makes a folder inside `dest` that did not exist: `name`, or `name (2)`
/// and so on. A restore never writes into a folder of an earlier one.
fn new_folder(dest: &Path, name: &str) -> Result<PathBuf> {
    let failed = |path: &Path, error| format!("{}: {error}", path.display());
    fs::create_dir_all(dest).map_err(|error| failed(dest, error))?;
    for number in 1u32..1000 {
        let candidate = if number == 1 {
            dest.join(name)
        } else {
            dest.join(format!("{name} ({number})"))
        };
        match fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(failed(&candidate, error)),
        }
    }
    Err("the destination already holds too many restores of this name".to_owned())
}

/// Starts restoring the items `ids` of the session into a new folder
/// `folder` inside `dest`.
///
/// The session reads its open drive, or the image file `image`. Refuses a
/// destination on that drive, or one that holds the image: writing there
/// could change the very data being recovered from.
pub(crate) fn start(
    image: Option<&Path>,
    session_path: &Path,
    ids: Vec<i64>,
    dest: &Path,
    folder: &str,
    partial_mark: String,
) -> Result<Started> {
    // Before it is opened: nobody may remove it from here on.
    let session_in_use = SessionInUse::new(session_path);
    let session = Session::open(session_path).map_err(text)?;
    // One lookup for the reading and the check: a drive released meanwhile
    // must not leave the reading without the check.
    let Source { reader, device } = device::source_of(session_path, &session, image)?;
    let in_use = device.as_ref().map(InUse::new);
    if let Some(drive) = &device {
        // First whether it is there: without it no destination can be judged.
        device::require(drive)?;
        device::refuse_same_drive(drive, dest)?;
    }
    if let Some(image) = image
        && dest_holds_source(image, dest)
    {
        return Err("the destination holds the image; choose another folder".to_owned());
    }
    if !is_plain_name(folder) {
        return Err("the folder name is not valid".to_owned());
    }
    let target = new_folder(dest, folder)?;
    let volume = match &device {
        Some(drive) => Some(device::checked_volume(drive, &target).inspect_err(|_| {
            // Empty, and only then removed.
            let _ = fs::remove_dir(&target);
        })?),
        None => None,
    };

    let job = Arc::new(RestoreJob {
        cancel: AtomicBool::new(false),
        state: Mutex::new(RestoreState {
            files_total: u64::try_from(ids.len()).unwrap_or(u64::MAX),
            ..RestoreState::default()
        }),
    });
    let id = jobs::add(Job::Restore(Arc::clone(&job)));
    let folder = target.to_string_lossy().into_owned();
    let spawned = thread::Builder::new()
        .name("ajian-restore".to_owned())
        .spawn(move || {
            // A panic must end the job, not leave it running for ever.
            let outcome = catch_unwind(AssertUnwindSafe(|| {
                run(
                    &job,
                    reader.as_ref(),
                    device.as_deref(),
                    &session,
                    &ids,
                    Target {
                        folder: &target,
                        volume: volume.as_ref(),
                        mark: &partial_mark,
                    },
                )
            }));
            // Before the job says it is done: the app may let go of the drive
            // or give up the session right after that.
            drop((in_use, session_in_use));
            let mut state = lock(&job.state);
            state.error = match outcome {
                Ok(Ok(())) => None,
                Ok(Err(error)) => Some(error),
                Err(_) => Some("the restore failed unexpectedly".to_owned()),
            };
            state.current = None;
            state.cancelled = job.is_cancelled();
            state.done = true;
        });
    if let Err(error) = spawned {
        jobs::close(id);
        return Err(text(error));
    }
    Ok(Started { job: id, folder })
}

/// Where the files go.
#[derive(Clone, Copy)]
struct Target<'a> {
    folder: &'a Path,
    volume: Option<&'a Volume>,
    /// The mark in the name of a file with gaps.
    mark: &'a str,
}

/// The source, until the restore is cancelled: a large file, or a slow drive,
/// must not hold that up.
struct Cancellable<'a> {
    source: &'a dyn ReadAt,
    job: &'a RestoreJob,
}

impl ReadAt for Cancellable<'_> {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> ajian_io::Result<usize> {
        if self.job.is_cancelled() {
            return Err(ajian_io::Error::Read {
                offset,
                source: io::Error::other("the restore was cancelled"),
            });
        }
        self.source.read_at(offset, buf)
    }

    fn size(&self) -> u64 {
        self.source.size()
    }
}

/// Tells a bad place from a drive that is not there.
struct Judge<'a> {
    job: &'a RestoreJob,
    /// `None` for an image file: nobody can say what its errors mean, so
    /// nothing is saved in part from one.
    device: Option<&'a Device>,
    /// Where the last whole file starts.
    read_before: Option<u64>,
}

impl Guard for Judge<'_> {
    fn is_bad_place(&mut self, error: &ajian_io::Error, good: Option<u64>) -> bool {
        let Some(device) = self.device else {
            return false;
        };
        let middle = device.size().checked_div(2);
        let places = [good, self.read_before, Some(0), middle];
        let places: Vec<u64> = places.into_iter().flatten().collect();
        !self.job.is_cancelled() && device.is_bad_place(error, &places)
    }

    fn go_on(&mut self) -> bool {
        !self.job.is_cancelled()
    }
}

/// Restores into the folder of `target`, as long as that is on its volume.
/// The files that lie on bad places come last: reading those can finish off a
/// failing drive.
fn run(
    job: &RestoreJob,
    source: &dyn ReadAt,
    device: Option<&Device>,
    session: &Session,
    ids: &[i64],
    target: Target<'_>,
) -> Result<()> {
    // The whole size first, so the progress has an end from the start.
    let mut total = 0u64;
    for id in ids {
        if let Some(stored) = session.item(ItemId(*id)).map_err(text)? {
            total = total.saturating_add(stored.item.size);
        }
    }
    lock(&job.state).bytes_total = total;

    let source = &Cancellable { source, job };
    let mut judge = Judge {
        job,
        device,
        read_before: None,
    };
    let mut namer = Namer::new();
    let mut damaged = Vec::new();
    for &id in ids {
        if job.is_cancelled() {
            return Ok(());
        }
        let item = match session.item(ItemId(id)) {
            Ok(Some(stored)) => stored.item,
            Ok(None) => {
                let error = "the session has no such item".to_owned();
                job.record(0, FileResult::failed(id, error, true), false);
                continue;
            }
            Err(error) => {
                job.record(0, FileResult::failed(id, text(error), true), false);
                continue;
            }
        };
        if device.is_some_and(Device::gone) {
            // Nothing more can be read; each file says so without a try.
            let left = FileResult::failed(id, DISCONNECTED.to_owned(), true);
            job.record(item.size, left, false);
            continue;
        }
        let mut relative = PathBuf::new();
        let mut naming = |name: &Path| {
            job.set_current(name);
            name.clone_into(&mut relative);
        };
        // This never overwrites, and reads the file back to compare it with
        // the source before it reports success.
        let (path, outcome) = restore_into(
            target.volume,
            source,
            &item,
            target.folder,
            &mut namer,
            &mut naming,
        );
        match outcome {
            Ok(_) => {
                judge.read_before = item.extents.first().map(|extent| extent.offset);
                job.record(item.size, FileResult::written(id, &path), true);
            }
            // Only this file was cut short, and nothing of it is left.
            Err(_) if job.is_cancelled() => return Ok(()),
            Err(ajian_core::Error::Io(error)) if judge.is_bad_place(&error, None) => {
                damaged.push((id, item.size, relative));
            }
            Err(error) => record_failure(job, id, item.size, error)?,
        }
    }

    if !damaged.is_empty() {
        lock(&job.state).retrying = true;
    }
    let mut effort = Effort::RESTORE;
    for (id, size, whole) in damaged {
        if job.is_cancelled() {
            return Ok(());
        }
        if device.is_some_and(Device::gone) {
            let left = FileResult::failed(id, DISCONNECTED.to_owned(), true);
            job.record(size, left, false);
            continue;
        }
        let Ok(Some(stored)) = session.item(ItemId(id)) else {
            let error = "the session has no such item".to_owned();
            job.record(size, FileResult::failed(id, error, true), false);
            continue;
        };
        job.set_current(&whole);
        let file = Damaged {
            item: &stored.item,
            folder: target.folder,
            volume: target.volume,
            whole: &whole,
            mark: target.mark,
        };
        match restore_in_part(source, file, &mut namer, &mut effort, &mut judge) {
            Ok(Rescued {
                path,
                missing,
                start_missing,
            }) => {
                let result = FileResult {
                    missing,
                    start_missing,
                    ..FileResult::written(id, &path)
                };
                job.record(size, result, false);
            }
            Err(_) if job.is_cancelled() => return Ok(()),
            Err(error) => record_failure(job, id, size, error)?,
        }
    }
    if device.is_some_and(Device::gone) {
        return Err(DISCONNECTED.to_owned());
    }
    Ok(())
}

/// Notes why a file was not written. Fails when nothing more may be written.
fn record_failure(job: &RestoreJob, id: i64, size: u64, error: ajian_core::Error) -> Result<()> {
    let unreadable = matches!(
        error,
        ajian_core::Error::Io(_) | ajian_core::Error::BadExtents | ajian_core::Error::TooDamaged
    );
    let elsewhere = matches!(error, ajian_core::Error::OtherVolume { .. });
    let error = text(error);
    job.record(
        size,
        FileResult::failed(id, error.clone(), unreadable),
        false,
    );
    if elsewhere {
        // What is there now was never checked, and may be the drive being
        // read.
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use ajian_model::{Extent, FoundItem, Origin, State};
    use ajian_session::SourceInfo;

    use super::*;
    use crate::device::{Expected, IDENTIFIER_PREFIX};

    struct Folder(PathBuf);

    fn to<'a>(folder: &'a Path, volume: Option<&'a Volume>) -> Target<'a> {
        Target {
            folder,
            volume,
            mark: "partial",
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn open_drive(session: &Path, drive: &Path) {
        let opened = device::open(drive, &Expected::default(), true, &|| false);
        device::keep(session, &Arc::new(opened.ok().unwrap()));
    }

    /// A session of a stand-in drive with one item per kilobyte, and the
    /// drive open.
    fn session(name: &str) -> (Folder, PathBuf, Vec<i64>) {
        session_of(name, 1024)
    }

    /// As [`session`], with four files of `len` bytes.
    fn session_of(name: &str, len: u64) -> (Folder, PathBuf, Vec<i64>) {
        let folder =
            std::env::temp_dir().join(format!("ajian-restore-{name}-{}", std::process::id()));
        fs::create_dir_all(folder.join("out")).unwrap();
        fs::create_dir_all(folder.join("card")).unwrap();
        let drive = folder.join("card").join("drive");
        fs::write(&drive, vec![7u8; usize::try_from(4 * len).unwrap()]).unwrap();
        let path = folder.join("one.ajian");
        let info = SourceInfo {
            name: "x".to_owned(),
            size: 4 * len,
            identifier: format!("{IDENTIFIER_PREFIX}{}", drive.display()),
            started: 0,
        };
        let items: Vec<FoundItem> = (0..4)
            .map(|n| {
                FoundItem::new(
                    len,
                    vec![Extent::new(n * len, len)],
                    Origin::Filesystem,
                    State::Deleted,
                )
            })
            .collect();
        let ids = Session::create(&path, &info)
            .unwrap()
            .add_items(&items)
            .unwrap();
        open_drive(&path, &drive);
        let ids = ids.into_iter().map(|id| id.0).collect();
        (Folder(folder), path, ids)
    }

    fn wait(job: u64) -> RestoreState {
        let started = Instant::now();
        loop {
            let state = jobs::restore(job).unwrap().snapshot();
            if state.done {
                return state;
            }
            assert!(started.elapsed() < Duration::from_secs(30));
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_missing_drive_is_said_first_and_nothing_is_made() {
        let (folder, path, ids) = session("missing");
        let new = folder.0.join("out").join("new");
        // Even for a destination that would be refused as well.
        for dest in [&folder.0.join("card"), &new] {
            device::pull_out(&path);
            let refused = start(
                None,
                &path,
                ids.clone(),
                dest,
                "Ajian",
                "partial".to_owned(),
            )
            .err();
            assert_eq!(refused.as_deref(), Some(device::NOT_OPEN));
            assert!(!new.exists());
            open_drive(&path, &folder.0.join("card").join("drive"));
        }
        device::release(&path).unwrap();
    }

    /// Whenever the drive is let go of, a restore onto it is refused: the
    /// reader and the check come from one lookup.
    #[test]
    fn a_drive_released_during_the_start_is_still_protected() {
        let (folder, path, ids) = session("released");
        let card = folder.0.join("card");
        let over = AtomicBool::new(false);
        let mut protected = 0;
        let mut unexpected = None;
        thread::scope(|scope| {
            scope.spawn(|| {
                while !over.load(Ordering::Relaxed) {
                    let _ = device::release(&path);
                    open_drive(&path, &card.join("drive"));
                }
            });
            let started = Instant::now();
            let mut tries = 0;
            // The drive is there only briefly in each round, and can be away
            // every time. So this goes on until it was there once.
            while tries < 300 || (protected == 0 && started.elapsed() < Duration::from_secs(30)) {
                tries += 1;
                let refused = start(
                    None,
                    &path,
                    ids.clone(),
                    &card,
                    "Ajian",
                    "partial".to_owned(),
                )
                .err();
                match refused.as_deref() {
                    Some(device::SAME_DRIVE) => protected += 1,
                    Some(device::NOT_OPEN) => {}
                    // Said after the scope, which waits for the other thread.
                    _ => {
                        unexpected = Some(refused);
                        break;
                    }
                }
            }
            over.store(true, Ordering::Relaxed);
        });
        assert_eq!(unexpected, None);
        assert!(protected > 0);
        let left: Vec<_> = fs::read_dir(&card).unwrap().collect();
        assert_eq!(left.len(), 1, "{left:?}");
        device::release(&path).unwrap();
    }

    /// A session is not discarded under a running restore, also when the app
    /// has closed the job already.
    #[test]
    fn a_session_being_restored_from_is_not_discarded() {
        let (folder, path, ids) = session("restoring");
        // Enough work to be still at it.
        let many = ids.repeat(5000);
        let started = start(
            None,
            &path,
            many,
            &folder.0.join("out"),
            "Ajian",
            "partial".to_owned(),
        )
        .unwrap();
        let job = jobs::restore(started.job).unwrap();
        let refused = crate::scan::discard_ended(&path).unwrap_err();
        assert!(refused.contains("still uses"), "{refused}");
        assert!(!job.snapshot().done && path.exists());
        job.cancel.store(true, Ordering::Relaxed);
        wait(started.job);
        assert_eq!(crate::scan::discard_ended(&path), Ok(()));
        assert!(!path.exists());
    }

    /// The destination turns out to be on a volume nobody checked: nothing
    /// more is tried.
    #[cfg(unix)]
    #[test]
    fn a_destination_that_was_replaced_ends_the_restore() {
        let (folder, path, ids) = session("replaced");
        let opened = Session::open(&path).unwrap();
        let source = device::source_of(&path, &opened, None).unwrap();
        let job = RestoreJob {
            cancel: AtomicBool::new(false),
            state: Mutex::default(),
        };
        let checked = Volume::of(Path::new("/dev")).unwrap();
        let out = folder.0.join("out");
        let ended = run(
            &job,
            source.reader.as_ref(),
            source.device.as_deref(),
            &opened,
            &ids,
            to(&out, Some(&checked)),
        );
        assert!(ended.unwrap_err().contains("another volume"));
        let state = job.snapshot();
        assert_eq!((state.saved, state.failed, state.unreadable), (0, 1, 0));
        assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
        device::release(&path).unwrap();
    }

    #[test]
    fn what_could_not_be_read_is_not_blamed_on_the_destination() {
        let (folder, path, ids) = session("unreadable");
        let drive = folder.0.join("card").join("drive");
        fs::OpenOptions::new()
            .write(true)
            .open(&drive)
            .unwrap()
            .set_len(2048)
            .unwrap();
        let started = start(
            None,
            &path,
            ids,
            &folder.0.join("out"),
            "Ajian",
            "partial".to_owned(),
        )
        .unwrap();
        let state = wait(started.job);
        assert_eq!((state.saved, state.failed, state.unreadable), (2, 2, 2));
        assert_eq!(state.error, None);
        device::release(&path).unwrap();
    }

    #[test]
    fn a_drive_that_leaves_ends_the_restore() {
        let (folder, path, ids) = session("leaves");
        let opened = Session::open(&path).unwrap();
        let source = device::source_of(&path, &opened, None).unwrap();
        device::pull_out(&path);
        let job = RestoreJob {
            cancel: AtomicBool::new(false),
            state: Mutex::default(),
        };
        let out = folder.0.join("out");
        let ended = run(
            &job,
            source.reader.as_ref(),
            source.device.as_deref(),
            &opened,
            &ids,
            to(&out, None),
        );
        assert_eq!(ended, Err(DISCONNECTED.to_owned()));
        let state = job.snapshot();
        assert_eq!((state.saved, state.failed, state.unreadable), (0, 4, 4));
        assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
        device::release(&path).unwrap();
    }

    const MIB: u64 = 1 << 20;
    /// In the second of four files of a megabyte.
    const BAD: u64 = MIB + 5000;

    fn job() -> Arc<RestoreJob> {
        Arc::new(RestoreJob {
            cancel: AtomicBool::new(false),
            state: Mutex::default(),
        })
    }

    /// Runs `job` to its end on this thread.
    fn run_here(job: &RestoreJob, path: &Path, ids: &[i64], out: &Path) -> Result<()> {
        let opened = Session::open(path).unwrap();
        let source = device::source_of(path, &opened, None).unwrap();
        run(
            job,
            source.reader.as_ref(),
            source.device.as_deref(),
            &opened,
            ids,
            to(out, None),
        )
    }

    fn names(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn error(code: i32) -> io::Error {
        io::Error::from_raw_os_error(code)
    }

    /// The error of a bad sector, on this system.
    #[cfg(unix)]
    const BAD_SECTOR: i32 = libc::EIO;
    #[cfg(windows)]
    const BAD_SECTOR: i32 = 23;

    fn bad_at(place: u64) -> Option<device::Fault> {
        Some(Box::new(move |start, end| {
            (start..end).contains(&place).then(|| error(BAD_SECTOR))
        }))
    }

    #[test]
    fn a_damaged_file_is_saved_last_and_never_said_to_be_whole() {
        let (folder, path, ids) = session_of("damaged", MIB);
        device::set_fault(&path, bad_at(BAD));
        let out = folder.0.join("out");
        let state = |mark: &str| {
            let started = start(None, &path, ids.clone(), &out, "Ajian", mark.to_owned()).unwrap();
            (wait(started.job), PathBuf::from(started.folder))
        };
        let (first, into) = state("sebagian");
        assert_eq!((first.saved, first.verified, first.partial), (3, 3, 1));
        assert_eq!((first.failed, first.unreadable), (0, 0));
        assert_eq!((first.missing_bytes, first.saved_bytes), (4096, 3 * MIB));
        assert_eq!((first.files_done, first.bytes_done), (4, 4 * MIB));
        assert_eq!(first.error, None);
        // The damaged one was second, and is dealt with last.
        let order: Vec<i64> = first.results.iter().map(|result| result.id).collect();
        assert_eq!(order, [ids[0], ids[2], ids[3], ids[1]]);
        let last = first.results.last().unwrap();
        assert_eq!((last.missing, last.start_missing), (4096, false));
        assert!(last.error.is_none() && !last.unreadable);
        assert!(first.results[..3].iter().all(|result| result.missing == 0));
        let saved = last.path.clone().unwrap();
        assert!(
            saved.ends_with("file_000000100000 (sebagian).bin"),
            "{saved}"
        );
        let data = fs::read(&saved).unwrap();
        let zeros: Vec<usize> = (0..data.len()).filter(|at| data[*at] == 0).collect();
        assert_eq!((zeros[0], zeros.len()), (4096, 4096));
        assert_eq!(u64::try_from(data.len()).unwrap(), MIB);

        // Once more: another folder, the same outcome, and the first one is
        // left as it was, whatever a restore that was cut off left there.
        fs::write(into.join("~ajian-1.tmp"), b"half").unwrap();
        let before = names(&into);
        let (again, second) = state("sebagian");
        assert_ne!(into, second);
        assert_eq!((again.saved, again.partial), (3, 1));
        assert_eq!(names(&into), before);
        assert_eq!(names(&second).len(), 4);
        assert!(names(&second).contains(&"file_000000100000 (sebagian).bin".to_owned()));
        device::release(&path).unwrap();
    }

    #[test]
    fn a_file_that_reads_at_the_second_try_is_whole_but_not_verified() {
        let (folder, path, ids) = session_of("second-try", MIB);
        let mut failures = 3;
        device::set_fault(
            &path,
            Some(Box::new(move |start, end| {
                let fails = (start..end).contains(&BAD) && failures > 0;
                failures -= i32::from(fails);
                fails.then(|| error(BAD_SECTOR))
            })),
        );
        let out = folder.0.join("out");
        let job = job();
        assert_eq!(run_here(&job, &path, &ids, &out), Ok(()));
        let state = job.snapshot();
        assert_eq!((state.saved, state.verified, state.partial), (4, 3, 0));
        assert_eq!(state.saved_bytes, 4 * MIB);
        assert!(names(&out).contains(&"file_000000100000.bin".to_owned()));
        assert!(!names(&out).iter().any(|name| name.contains("partial")));
        device::release(&path).unwrap();
    }

    /// The most important one. At whichever read the drive goes away, and
    /// however it says so, no file of zeros is made for it.
    #[test]
    fn a_drive_that_goes_away_is_never_taken_for_bad_places() {
        #[cfg(unix)]
        let codes = [libc::ENXIO, libc::ENODEV, libc::EIO, libc::ETIMEDOUT];
        #[cfg(windows)]
        let codes = [55, 433, 1110, 1112, 1167, 1617, 21, 121, 23, 1117];
        for code in codes {
            // From the read with this number on nothing comes any more.
            for from in 0..60u32 {
                let (folder, path, ids) = session_of(&format!("away-{code}-{from}"), MIB);
                let mut reads = 0;
                device::set_fault(
                    &path,
                    Some(Box::new(move |start, end| {
                        reads += 1;
                        if reads > from {
                            Some(error(code))
                        } else {
                            (start..end).contains(&BAD).then(|| error(BAD_SECTOR))
                        }
                    })),
                );
                let out = folder.0.join("out");
                let job = job();
                let ended = run_here(&job, &path, &ids, &out);
                let state = job.snapshot();
                let files = names(&out);
                assert!(!files.iter().any(|name| name.contains("tmp")), "{files:?}");
                assert_eq!(files.len() as u64, state.saved + state.partial);
                for name in &files {
                    let data = fs::read(out.join(name)).unwrap();
                    let zeros = data.iter().filter(|byte| **byte == 0).count();
                    let real = if name.contains("(partial)") { 4096 } else { 0 };
                    assert_eq!(zeros, real, "{name}, {code} from read {from}");
                }
                assert_eq!(state.files_done, 4);
                // The last file fails or was done before that.
                assert_eq!(state.partial + state.failed + state.saved, 4);
                if state.failed > 0 && is_gone_code(code) {
                    assert_eq!(ended, Err(DISCONNECTED.to_owned()));
                }
                device::release(&path).unwrap();
            }
        }
    }

    #[cfg(unix)]
    fn is_gone_code(code: i32) -> bool {
        [libc::ENXIO, libc::ENODEV].contains(&code)
    }
    #[cfg(windows)]
    fn is_gone_code(code: i32) -> bool {
        ajian_broker::disk::is_disconnect(code)
    }

    /// The drive is another one from some read on, and that one has bad
    /// places as well.
    #[cfg(unix)]
    #[test]
    fn a_drive_that_is_swapped_is_never_taken_for_bad_places() {
        for from in 0..40u32 {
            let (folder, path, ids) = session_of(&format!("swapped-{from}"), MIB);
            let drive = folder.0.join("card").join("drive");
            let mut reads = 0;
            device::set_fault(
                &path,
                Some(Box::new(move |start, end| {
                    let bad = (start..end).contains(&BAD);
                    if bad {
                        reads += 1;
                    }
                    if bad && reads == from {
                        fs::rename(&drive, drive.with_extension("away")).unwrap();
                        fs::write(&drive, vec![1u8; 4 << 20]).unwrap();
                    }
                    bad.then(|| error(BAD_SECTOR))
                })),
            );
            let out = folder.0.join("out");
            let job = job();
            let ended = run_here(&job, &path, &ids, &out);
            let state = job.snapshot();
            if ended.is_err() {
                assert_eq!(ended, Err(DISCONNECTED.to_owned()));
                assert_eq!(state.partial, 0, "{from}");
                assert!(!names(&out).iter().any(|name| name.contains("100000")));
            } else {
                // Not swapped at all: fewer reads than that touch the place.
                assert_eq!((state.saved, state.partial), (3, 1));
                assert!(from == 0 || from > 5, "{from}");
            }
            device::release(&path).unwrap();
        }
    }

    #[test]
    fn cancelling_ends_a_file_at_its_next_read() {
        // While whole files are copied, and while a damaged one is retried.
        // The first is in the middle of a file of many reads.
        for (len, at) in [(4 * MIB, 1), (MIB, 1), (MIB, 4), (MIB, 12), (MIB, 16)] {
            let (folder, path, ids) = session_of(&format!("cancel-{len}-{at}"), len);
            let job = job();
            let (cancelled, reads) = (Arc::clone(&job), Arc::new(Mutex::new(0)));
            let counted = Arc::clone(&reads);
            device::set_fault(
                &path,
                Some(Box::new(move |start, end| {
                    let mut reads = lock(&counted);
                    *reads += 1;
                    if *reads == at {
                        cancelled.cancel();
                    }
                    (start..end).contains(&BAD).then(|| error(BAD_SECTOR))
                })),
            );
            let out = folder.0.join("out");
            assert_eq!(run_here(&job, &path, &ids, &out), Ok(()));
            let state = job.snapshot();
            assert_eq!((state.partial, state.failed), (0, 0));
            assert_eq!(names(&out).len() as u64, state.saved);
            assert!(!names(&out).iter().any(|name| name.contains("tmp")));
            // At most the one it was in the middle of, past the cache.
            assert!(*lock(&reads) <= at + 1, "{len} {at}");
            device::release(&path).unwrap();
        }
    }

    #[test]
    fn a_file_of_which_nothing_reads_has_failed() {
        let (folder, path, ids) = session_of("nothing", MIB);
        device::set_fault(
            &path,
            Some(Box::new(|start, end| {
                (start < 2 * MIB && end > MIB).then(|| error(BAD_SECTOR))
            })),
        );
        let out = folder.0.join("out");
        let job = job();
        assert_eq!(run_here(&job, &path, &ids, &out), Ok(()));
        let state = job.snapshot();
        assert_eq!((state.saved, state.partial), (3, 0));
        assert_eq!((state.failed, state.unreadable), (1, 1));
        assert_eq!(names(&out).len(), 3);
        device::release(&path).unwrap();
    }
}
