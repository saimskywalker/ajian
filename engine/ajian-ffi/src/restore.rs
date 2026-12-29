//! A restore on a thread of its own.

use std::fs;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use ajian_core::Namer;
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
    /// Files written and read back equal to the source.
    saved: u64,
    saved_bytes: u64,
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

    fn record(&self, size: u64, result: FileResult, saved: Option<u64>) {
        let mut state = lock(&self.state);
        state.files_done = state.files_done.saturating_add(1);
        state.bytes_done = state.bytes_done.saturating_add(size);
        match saved {
            Some(bytes) => {
                state.saved = state.saved.saturating_add(1);
                state.saved_bytes = state.saved_bytes.saturating_add(bytes);
            }
            None => {
                state.failed = state.failed.saturating_add(1);
                if result.unreadable {
                    state.unreadable = state.unreadable.saturating_add(1);
                }
            }
        }
        state.results.push(result);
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
                    (&target, volume.as_ref()),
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
            state.cancelled = job.cancel.load(Ordering::Relaxed);
            state.done = true;
        });
    if let Err(error) = spawned {
        jobs::close(id);
        return Err(text(error));
    }
    Ok(Started { job: id, folder })
}

/// Restores into the folder of `target`, as long as that is on its volume.
fn run(
    job: &RestoreJob,
    source: &dyn ReadAt,
    device: Option<&Device>,
    session: &Session,
    ids: &[i64],
    (target, volume): (&Path, Option<&Volume>),
) -> Result<()> {
    // The whole size first, so the progress has an end from the start.
    let mut total = 0u64;
    for id in ids {
        if let Some(stored) = session.item(ItemId(*id)).map_err(text)? {
            total = total.saturating_add(stored.item.size);
        }
    }
    lock(&job.state).bytes_total = total;

    let mut namer = Namer::new();
    for id in ids {
        if job.cancel.load(Ordering::Relaxed) {
            break;
        }
        let failed = |error: String, unreadable: bool| FileResult {
            id: *id,
            path: None,
            error: Some(error),
            unreadable,
        };
        let item = match session.item(ItemId(*id)) {
            Ok(Some(stored)) => stored.item,
            Ok(None) => {
                job.record(
                    0,
                    failed("the session has no such item".to_owned(), true),
                    None,
                );
                continue;
            }
            Err(error) => {
                job.record(0, failed(text(error), true), None);
                continue;
            }
        };
        if device.is_some_and(Device::gone) {
            // Nothing more can be read; each file says so without a try.
            job.record(item.size, failed(DISCONNECTED.to_owned(), true), None);
            continue;
        }
        let mut naming = |relative: &Path| {
            lock(&job.state).current = Some(relative.to_string_lossy().into_owned());
        };
        // This never overwrites, and reads the file back to compare it with
        // the source before it reports success.
        let (path, outcome) = restore_into(volume, source, &item, target, &mut namer, &mut naming);
        match outcome {
            Ok(bytes) => job.record(
                item.size,
                FileResult {
                    id: *id,
                    path: Some(path.to_string_lossy().into_owned()),
                    error: None,
                    unreadable: false,
                },
                Some(bytes),
            ),
            Err(error) => {
                let unreadable = matches!(
                    error,
                    ajian_core::Error::Io(_) | ajian_core::Error::BadExtents
                );
                let elsewhere = matches!(error, ajian_core::Error::OtherVolume { .. });
                let error = text(error);
                job.record(item.size, failed(error.clone(), unreadable), None);
                if elsewhere {
                    // What is there now was never checked, and may be the
                    // drive being read.
                    return Err(error);
                }
            }
        }
    }
    if device.is_some_and(Device::gone) {
        return Err(DISCONNECTED.to_owned());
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
        let folder =
            std::env::temp_dir().join(format!("ajian-restore-{name}-{}", std::process::id()));
        fs::create_dir_all(folder.join("out")).unwrap();
        fs::create_dir_all(folder.join("card")).unwrap();
        let drive = folder.join("card").join("drive");
        fs::write(&drive, vec![7u8; 4096]).unwrap();
        let path = folder.join("one.ajian");
        let info = SourceInfo {
            name: "x".to_owned(),
            size: 4096,
            identifier: format!("{IDENTIFIER_PREFIX}{}", drive.display()),
            started: 0,
        };
        let items: Vec<FoundItem> = (0..4)
            .map(|n| {
                FoundItem::new(
                    1024,
                    vec![Extent::new(n * 1024, 1024)],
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
            let refused = start(None, &path, ids.clone(), dest, "Ajian").err();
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
                let refused = start(None, &path, ids.clone(), &card, "Ajian").err();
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
        let started = start(None, &path, many, &folder.0.join("out"), "Ajian").unwrap();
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
            (&out, Some(&checked)),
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
        let started = start(None, &path, ids, &folder.0.join("out"), "Ajian").unwrap();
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
            (&out, None),
        );
        assert_eq!(ended, Err(DISCONNECTED.to_owned()));
        let state = job.snapshot();
        assert_eq!((state.saved, state.failed, state.unreadable), (0, 4, 4));
        assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
        device::release(&path).unwrap();
    }
}
