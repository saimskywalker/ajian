//! A restore on a thread of its own.

use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use ajian_core::Namer;
use ajian_core::restore::{dest_holds_source, restore};
use ajian_io::ReadAt;
use ajian_session::{ItemId, Session};
use serde::Serialize;

use crate::device::{self, DISCONNECTED};
use crate::jobs::{self, Job, lock};
use crate::{Result, text};

/// What became of one file.
#[derive(Debug, Clone, Serialize)]
struct FileResult {
    id: i64,
    /// Where the file was written; `None` when it was not.
    path: Option<String>,
    /// Why it was not written.
    error: Option<String>,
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
            None => state.failed = state.failed.saturating_add(1),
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

/// A folder inside `dest` that does not exist yet: `name`, or `name (2)`
/// and so on. A restore never writes into a folder of an earlier one.
fn new_folder(dest: &Path, name: &str) -> Result<PathBuf> {
    for number in 1u32..1000 {
        let candidate = if number == 1 {
            dest.join(name)
        } else {
            dest.join(format!("{name} ({number})"))
        };
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    Err("the destination already holds too many restores of this name".to_owned())
}

/// Starts restoring the items `ids` of the session into `dest`, or into a
/// new folder `folder` inside it when one is named.
///
/// The session reads its open drive, or the image file `image`. Refuses a
/// destination on that drive, or one that holds the image: writing there
/// could change the very data being recovered from.
pub(crate) fn start(
    image: Option<&Path>,
    session_path: &Path,
    ids: Vec<i64>,
    dest: &Path,
    folder: Option<&str>,
) -> Result<Started> {
    let session = Session::open(session_path).map_err(text)?;
    let source = device::source_of(session_path, &session, image)?;
    let drive = device::of_session(session_path);
    if let Some(drive) = &drive {
        device::refuse_same_drive(drive, dest)?;
    }
    if let Some(image) = image
        && dest_holds_source(image, dest)
    {
        return Err("the destination holds the image; choose another folder".to_owned());
    }
    let target = match folder {
        Some(name) if is_plain_name(name) => new_folder(dest, name)?,
        Some(_) => return Err("the folder name is not valid".to_owned()),
        None => dest.to_path_buf(),
    };
    fs::create_dir_all(&target).map_err(|error| format!("{}: {error}", target.display()))?;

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
                run(&job, source.as_ref(), &session, &ids, &target)?;
                match drive {
                    Some(drive) if drive.gone() => Err(DISCONNECTED.to_owned()),
                    _ => Ok(()),
                }
            }));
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

fn run(
    job: &RestoreJob,
    source: &dyn ReadAt,
    session: &Session,
    ids: &[i64],
    target: &Path,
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
        let failed = |error: String| FileResult {
            id: *id,
            path: None,
            error: Some(error),
        };
        let item = match session.item(ItemId(*id)) {
            Ok(Some(stored)) => stored.item,
            Ok(None) => {
                job.record(0, failed("the session has no such item".to_owned()), None);
                continue;
            }
            Err(error) => {
                job.record(0, failed(text(error)), None);
                continue;
            }
        };
        let relative = namer.path_for(&item);
        let path = target.join(&relative);
        lock(&job.state).current = Some(relative.to_string_lossy().into_owned());
        // `restore` never overwrites, and reads the file back to compare it
        // with the source before it reports success.
        match restore(source, &item, &path) {
            Ok(bytes) => job.record(
                item.size,
                FileResult {
                    id: *id,
                    path: Some(path.to_string_lossy().into_owned()),
                    error: None,
                },
                Some(bytes),
            ),
            Err(error) => job.record(item.size, failed(text(error)), None),
        }
    }
    Ok(())
}
