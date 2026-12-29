//! The scans, restores, erases and repairs that are running, by number.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

use crate::Result;
use crate::erase::EraseJob;
use crate::repair::RepairJob;
use crate::restore::RestoreJob;
use crate::scan::ScanJob;

/// A job the app can ask about.
pub(crate) enum Job {
    Scan(Arc<ScanJob>),
    Restore(Arc<RestoreJob>),
    Erase(Arc<EraseJob>),
    Repair(Arc<RepairJob>),
}

static JOBS: LazyLock<Mutex<HashMap<u64, Job>>> = LazyLock::new(Mutex::default);
static NEXT: AtomicU64 = AtomicU64::new(1);

/// Locks `mutex`. A thread that panicked while holding it leaves plain data
/// behind, which is still good enough to report.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The session files the running jobs read or write.
static SESSIONS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Says that a job uses a session file, as long as this exists.
pub(crate) struct SessionInUse(PathBuf);

impl SessionInUse {
    pub(crate) fn new(session: &Path) -> Self {
        lock(&SESSIONS).push(session.to_path_buf());
        Self(session.to_path_buf())
    }
}

impl Drop for SessionInUse {
    fn drop(&mut self) {
        let mut used = lock(&SESSIONS);
        if let Some(at) = used.iter().position(|path| *path == self.0) {
            used.swap_remove(at);
        }
    }
}

/// Calls `act` unless a job uses the session file `session`, by whatever
/// path. No job can start to use it meanwhile.
pub(crate) fn unless_in_use(session: &Path, act: impl FnOnce()) -> Result<()> {
    let real = |path: &Path| path.canonicalize().map_err(crate::text);
    let wanted = real(session)?;
    let used = lock(&SESSIONS);
    if used
        .iter()
        .any(|path| path == session || real(path).is_ok_and(|path| path == wanted))
    {
        return Err("a scan or restore still uses this session".to_owned());
    }
    act();
    Ok(())
}

/// Remembers `job` and returns its number.
pub(crate) fn add(job: Job) -> u64 {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    lock(&JOBS).insert(id, job);
    id
}

pub(crate) fn scan(id: u64) -> Result<Arc<ScanJob>> {
    match lock(&JOBS).get(&id) {
        Some(Job::Scan(job)) => Ok(Arc::clone(job)),
        _ => Err(format!("no scan has the number {id}")),
    }
}

pub(crate) fn restore(id: u64) -> Result<Arc<RestoreJob>> {
    match lock(&JOBS).get(&id) {
        Some(Job::Restore(job)) => Ok(Arc::clone(job)),
        _ => Err(format!("no restore has the number {id}")),
    }
}

pub(crate) fn erase(id: u64) -> Result<Arc<EraseJob>> {
    match lock(&JOBS).get(&id) {
        Some(Job::Erase(job)) => Ok(Arc::clone(job)),
        _ => Err(format!("no erase has the number {id}")),
    }
}

pub(crate) fn repair(id: u64) -> Result<Arc<RepairJob>> {
    match lock(&JOBS).get(&id) {
        Some(Job::Repair(job)) => Ok(Arc::clone(job)),
        _ => Err(format!("no repair has the number {id}")),
    }
}

/// Forgets a job and tells it to stop, in case it still runs.
pub(crate) fn close(id: u64) {
    // A large job takes a while to drop, and nobody should wait for that.
    let job = lock(&JOBS).remove(&id);
    match job {
        Some(Job::Scan(job)) => job.stop(),
        Some(Job::Restore(job)) => job.cancel(),
        Some(Job::Erase(job)) => job.close(),
        Some(Job::Repair(job)) => job.stop(),
        None => {}
    }
}
