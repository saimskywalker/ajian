//! The scans, restores and erases that are running, by number.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

use crate::Result;
use crate::erase::EraseJob;
use crate::restore::RestoreJob;
use crate::scan::ScanJob;

/// A job the app can ask about.
pub(crate) enum Job {
    Scan(Arc<ScanJob>),
    Restore(Arc<RestoreJob>),
    Erase(Arc<EraseJob>),
}

static JOBS: LazyLock<Mutex<HashMap<u64, Job>>> = LazyLock::new(Mutex::default);
static NEXT: AtomicU64 = AtomicU64::new(1);

/// Locks `mutex`. A thread that panicked while holding it leaves plain data
/// behind, which is still good enough to report.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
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

/// Forgets a job and tells it to stop, in case it still runs.
pub(crate) fn close(id: u64) {
    // A large job takes a while to drop, and nobody should wait for that.
    let job = lock(&JOBS).remove(&id);
    match job {
        Some(Job::Scan(job)) => job.stop(),
        Some(Job::Restore(job)) => job.cancel(),
        Some(Job::Erase(job)) => job.close(),
        None => {}
    }
}
