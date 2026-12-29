//! Rawa Rontek for the app: the repair of one video into a new file.
//!
//! `ajian-repair` does the work and keeps the promises: the broken video and
//! the reference are only read, and nothing that exists is overwritten.

use std::fs;
use std::ops::ControlFlow;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use ajian_repair::{Limits, Progress, repair_file};

use crate::jobs::{self, Job, lock};
use crate::repair_wire::{Failure, Phase, RepairState, Summary, stage_name};
use crate::{Result, text};

/// One repair, running or over.
#[derive(Default)]
pub(crate) struct RepairJob {
    stop: AtomicBool,
    state: Mutex<RepairState>,
}

impl RepairJob {
    pub(crate) fn snapshot(&self) -> RepairState {
        let mut state = lock(&self.state).clone();
        state.stopping = state.phase == Phase::Running && self.stop.load(Ordering::Relaxed);
        state
    }

    /// Tells the repair to stop. One that is already giving its file the
    /// final name ends as done, so the state says what became of it.
    pub(crate) fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    fn fail(&self, failure: Failure) {
        let mut state = lock(&self.state);
        state.phase = Phase::Failed;
        state.failure = Some(failure);
    }

    fn run(&self, broken: &Path, reference: Option<&Path>, output: &Path) {
        // Opening a pipe waits until somebody writes to it, which may be
        // never. A path that cannot be looked at is for the engine to refuse.
        let special = |path: &Path| fs::metadata(path).is_ok_and(|data| !data.is_file());
        if special(broken) || reference.is_some_and(special) {
            return self.fail(Failure::not_a_file());
        }
        let mut progress = |progress: Progress| {
            let mut state = lock(&self.state);
            state.stage = stage_name(progress.stage);
            state.done = progress.done;
            state.total = progress.total;
            if self.stop.load(Ordering::Relaxed) {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        };
        match repair_file(broken, reference, output, &Limits::default(), &mut progress) {
            Ok(report) => {
                let mut state = lock(&self.state);
                state.report = Some(Summary::of(&report));
                state.phase = Phase::Done;
            }
            Err(error) => self.fail(Failure::from(&error)),
        }
    }
}

/// Starts a repair and returns the job's number. The answer comes at once:
/// no file is touched before the job's own thread runs.
pub(crate) fn start(broken: PathBuf, reference: Option<PathBuf>, output: PathBuf) -> Result<u64> {
    // Relative to what, nobody can say.
    if !(broken.is_absolute()
        && output.is_absolute()
        && reference.as_ref().is_none_or(|path| path.is_absolute()))
    {
        return Err("a path is not complete".to_owned());
    }
    let job = Arc::new(RepairJob::default());
    let worker = Arc::clone(&job);
    thread::Builder::new()
        .name("ajian-repair".to_owned())
        .spawn(move || {
            let work = || worker.run(&broken, reference.as_deref(), &output);
            // A panic becomes a failure of the job instead of leaving it
            // running for ever.
            if catch_unwind(AssertUnwindSafe(work)).is_err() {
                worker.fail(Failure::unexpected());
            }
        })
        .map_err(text)?;
    Ok(jobs::add(Job::Repair(job)))
}
