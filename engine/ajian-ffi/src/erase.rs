//! Lebur Saketi for the app: a plan for the person to look at, and the erase
//! of exactly that plan.
//!
//! `ajian-erase` decides everything. The plan it made stays in the job and
//! never comes back in from outside, so nothing can be erased that was not
//! listed. A plan is acted on once.

use std::ops::ControlFlow;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::thread;

use ajian_erase::{Options, Outcome, Plan, Progress, Report, WrongPhrase};

use crate::erase_wire::{
    Entry, EraseState, Failure, Page, Part, Phase, PlanSummary, ResultSummary,
};
use crate::jobs::{self, Job, lock};
use crate::{Result, text};

/// The most rows one page holds, whatever the request asks for.
const MAX_ROWS: usize = 500;

/// A plan, and its erase once that was confirmed.
pub(crate) struct EraseJob {
    stop: AtomicBool,
    closed: AtomicBool,
    state: Mutex<EraseState>,
    /// Kept apart from the state: a poll never waits for a page.
    plan: RwLock<Option<Arc<Plan>>>,
    report: RwLock<Option<Arc<Report>>>,
}

fn get<T>(slot: &RwLock<Option<Arc<T>>>) -> Option<Arc<T>> {
    slot.read().unwrap_or_else(PoisonError::into_inner).clone()
}

fn put<T>(slot: &RwLock<Option<Arc<T>>>, value: T) {
    *slot.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(value));
}

impl EraseJob {
    pub(crate) fn snapshot(&self) -> EraseState {
        let mut state = lock(&self.state).clone();
        state.stopping = state.phase == Phase::Erasing && self.stop.load(Ordering::Relaxed);
        state
    }

    /// Tells the erase to stop. What is erased stays erased. A stop that
    /// comes before the request to start counts too: that erase then ends
    /// before the first item.
    pub(crate) fn stop(&self) {
        let _state = lock(&self.state);
        self.stop.store(true, Ordering::Relaxed);
    }

    /// Stops a running erase, and makes sure that none can start any more.
    pub(crate) fn close(&self) {
        // Under the lock that `begin` decides under.
        let _state = lock(&self.state);
        self.closed.store(true, Ordering::Relaxed);
        self.stop.store(true, Ordering::Relaxed);
    }

    /// Takes the job from planned to erasing. Fails for any other job, so a
    /// second request does nothing.
    fn begin(&self) -> Result<()> {
        let mut state = lock(&self.state);
        if state.phase != Phase::Planned || self.closed.load(Ordering::Relaxed) {
            return Err("there is no plan waiting to be confirmed".to_owned());
        }
        state.phase = Phase::Erasing;
        state.refused = false;
        Ok(())
    }

    /// Back to the plan: nothing was touched.
    fn back_to_plan(&self, refused: bool) {
        let mut state = lock(&self.state);
        self.stop
            .store(self.closed.load(Ordering::Relaxed), Ordering::Relaxed);
        state.phase = Phase::Planned;
        state.refused = refused;
    }

    fn fail(&self, failure: Failure) {
        let mut state = lock(&self.state);
        state.phase = Phase::Failed;
        state.failure = Some(failure);
    }

    /// Rows `offset..offset + limit` of a list.
    pub(crate) fn page(&self, part: Part, offset: usize, limit: usize) -> Result<Page> {
        let limit = limit.min(MAX_ROWS);
        let plan = || get(&self.plan).ok_or_else(|| "there is no plan yet".to_owned());
        let report = || get(&self.report).ok_or_else(|| "there is no result yet".to_owned());
        let items = match part {
            Part::Planned => {
                let plan = plan()?;
                let rows = plan.items().skip(offset).take(limit);
                rows.map(Entry::planned).collect()
            }
            Part::Skipped => {
                let plan = plan()?;
                let rows = plan.skipped().iter().skip(offset).take(limit);
                rows.map(Entry::skipped).collect()
            }
            Part::Kept => {
                let report = report()?;
                let kept = report
                    .items
                    .iter()
                    .filter(|item| matches!(item.outcome, Outcome::Kept { .. }));
                kept.skip(offset).take(limit).map(Entry::erased).collect()
            }
            Part::Result => {
                let report = report()?;
                let rows = report.items.iter().skip(offset).take(limit);
                rows.map(Entry::erased).collect()
            }
        };
        Ok(Page { items })
    }
}

/// Runs `work` on a thread of its own. A panic there becomes a failure of the
/// job instead of leaving it running for ever.
fn spawn(
    job: &Arc<EraseJob>,
    failure: fn() -> Failure,
    work: impl FnOnce(&EraseJob) + Send + 'static,
) -> Result<()> {
    let job = Arc::clone(job);
    thread::Builder::new()
        .name("ajian-erase".to_owned())
        .spawn(move || {
            if catch_unwind(AssertUnwindSafe(|| work(&job))).is_err() {
                job.fail(failure());
            }
        })
        .map(drop)
        .map_err(text)
}

/// Starts listing what erasing `paths` would do and returns the job's number.
/// `app_data` are the app's own folders, which are never erased; a request
/// that names none, or something that is no folder, is refused, because they
/// could not be protected.
pub(crate) fn plan(paths: Vec<PathBuf>, app_data: Vec<PathBuf>) -> Result<u64> {
    if app_data.is_empty()
        || app_data
            .iter()
            .any(|path| !(path.is_absolute() && path.is_dir()))
    {
        return Err("the app's own folders are not named".to_owned());
    }
    // Relative to what, nobody can say.
    if paths.iter().any(|path| !path.is_absolute()) {
        return Err("a path is not complete".to_owned());
    }
    let job = Arc::new(EraseJob {
        stop: AtomicBool::new(false),
        closed: AtomicBool::new(false),
        state: Mutex::default(),
        plan: RwLock::new(None),
        report: RwLock::new(None),
    });
    spawn(
        &job,
        Failure::planning,
        move |job| match ajian_erase::plan(&paths, &Options { app_data }) {
            Ok(plan) => {
                let summary = PlanSummary::of(&plan);
                put(&job.plan, plan);
                let mut state = lock(&job.state);
                state.plan = Some(summary);
                state.phase = Phase::Planned;
            }
            Err(error) => job.fail(Failure::from(error)),
        },
    )?;
    Ok(jobs::add(Job::Erase(job)))
}

/// Starts erasing what the job's plan lists. The engine compares
/// `confirmation` with the plan's phrase; when it does not fit, the job is
/// back at its plan and `refused` is set.
pub(crate) fn start(job: &Arc<EraseJob>, confirmation: String) -> Result<()> {
    job.begin()?;
    let started = spawn(job, Failure::erasing, move |job| {
        let Some(plan) = get(&job.plan) else {
            return job.fail(Failure::planning());
        };
        let mut progress = |progress: Progress| {
            let mut state = lock(&job.state);
            state.items_done = progress.items_done;
            state.bytes_done = progress.bytes_done;
            if job.stop.load(Ordering::Relaxed) {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        };
        match ajian_erase::erase(&plan, &confirmation, &mut progress) {
            Ok(report) => {
                let summary = ResultSummary::of(&report);
                put(&job.report, report);
                let mut state = lock(&job.state);
                state.result = Some(summary);
                state.phase = Phase::Done;
            }
            Err(WrongPhrase) => job.back_to_plan(true),
        }
    });
    if started.is_err() {
        job.back_to_plan(false);
    }
    started
}
