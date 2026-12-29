//! A scan on a thread of its own, writing what it finds to a session file.

use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use ajian_core::{Flow, Progress, ScanOptions, Structure};
use ajian_io::{ImageFile, ReadAt};
use ajian_model::{FoundItem, Kind};
use ajian_session::{Health, Session, SourceInfo};
use serde::Serialize;

use crate::jobs::{self, Job, lock};
use crate::wire::KindCounts;
use crate::{DEEP_STAGE, FINISHED_STAGE, Result, UNSEARCHED_STAGE, image_name, now, text};

/// Found items are stored this many at a time,
const BATCH: usize = 256;
/// or sooner, so that the first results show up at once.
const FLUSH_EVERY: Duration = Duration::from_millis(250);
/// How often a paused scan looks whether it may go on.
const PAUSE_STEP: Duration = Duration::from_millis(50);

/// What the scan is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Stage {
    /// Reading what the filesystem describes.
    Filesystem,
    /// Searching free space.
    Deep,
    /// Nothing more: the scan is over.
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Running,
    Paused,
    /// Ran to its end.
    Finished,
    /// Was told to stop. What it found is in the session.
    Stopped,
    /// Could not go on; `error` says why.
    Failed,
}

/// The state of a scan, as the app polls it.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ScanState {
    stage: Stage,
    status: Status,
    /// Bytes dealt with in the current stage.
    scanned: u64,
    /// Bytes the current stage covers.
    total: u64,
    /// Bytes nobody looked at: no known filesystem describes them, and there
    /// was no deep scan. Known at the end of the scan.
    unsearched: u64,
    /// Items stored in the session so far, per kind.
    found: KindCounts,
    error: Option<String>,
}

/// A scan that is running or has ended.
pub(crate) struct ScanJob {
    stop: AtomicBool,
    paused: AtomicBool,
    state: Mutex<ScanState>,
}

impl ScanJob {
    fn new(total: u64) -> Self {
        Self {
            stop: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            state: Mutex::new(ScanState {
                stage: Stage::Filesystem,
                status: Status::Running,
                scanned: 0,
                total,
                unsearched: 0,
                found: KindCounts::default(),
                error: None,
            }),
        }
    }

    pub(crate) fn snapshot(&self) -> ScanState {
        let mut state = lock(&self.state).clone();
        if state.status == Status::Running && self.paused.load(Ordering::Relaxed) {
            state.status = Status::Paused;
        }
        state
    }

    pub(crate) fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }

    /// Tells the scan to end. What it found so far stays in the session.
    pub(crate) fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    fn stopping(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// Waits while the scan is paused. Returns `false` when it must stop.
    fn may_go_on(&self) -> bool {
        while self.paused.load(Ordering::Relaxed) && !self.stopping() {
            thread::sleep(PAUSE_STEP);
        }
        !self.stopping()
    }

    fn finish(&self, status: Status, error: Option<String>) {
        let mut state = lock(&self.state);
        state.stage = Stage::Done;
        state.status = status;
        state.error = error;
    }
}

/// Stores found items in the session, a batch at a time.
struct Writer<'a> {
    job: &'a ScanJob,
    source: &'a dyn ReadAt,
    session: Session,
    batch: Vec<FoundItem>,
    flushed: Instant,
    /// Why the session could not be written. Nothing is stored after that.
    error: Option<String>,
}

impl Writer<'_> {
    fn add(&mut self, item: FoundItem) {
        if self.error.is_some() {
            return;
        }
        self.batch.push(item);
        if self.batch.len() >= BATCH {
            self.flush();
        } else {
            self.flush_if_due();
        }
    }

    fn flush_if_due(&mut self) {
        if self.flushed.elapsed() >= FLUSH_EVERY {
            self.flush();
        }
    }

    fn flush(&mut self) {
        self.flushed = Instant::now();
        if self.batch.is_empty() || self.error.is_some() {
            return;
        }
        match self.session.add_items(&self.batch) {
            Ok(ids) => {
                for (id, item) in ids.into_iter().zip(&self.batch) {
                    let health = match ajian_core::structure(self.source, item) {
                        Structure::Whole => Health::Intact,
                        Structure::Cut => Health::Partial,
                        Structure::Unknown => continue,
                    };
                    // A health that cannot be stored stays unknown.
                    let _ = self.session.set_health(id, health);
                }
                let mut state = lock(&self.job.state);
                for item in &self.batch {
                    state.found.add(item.kind, 1);
                }
            }
            Err(error) => {
                self.error = Some(text(error));
                // Scanning on would find files that cannot be kept.
                self.job.stop();
            }
        }
        self.batch.clear();
    }
}

/// Starts scanning `image` into the new session file `session_path` and
/// returns the job's number. Items of other kinds than `kinds` are left out;
/// an empty list keeps every kind.
pub(crate) fn start(image: &Path, session_path: &Path, deep: bool, kinds: &[Kind]) -> Result<u64> {
    let source = ImageFile::open(image).map_err(text)?;
    let info = SourceInfo {
        name: image_name(image),
        size: source.size(),
        identifier: image.to_string_lossy().into_owned(),
        started: now(),
    };
    let session = Session::create(session_path, &info).map_err(text)?;
    let job = Arc::new(ScanJob::new(source.size()));
    let id = jobs::add(Job::Scan(Arc::clone(&job)));
    let kinds = kinds.to_vec();
    let spawned = thread::Builder::new()
        .name("ajian-scan".to_owned())
        .spawn(move || {
            // A panic must end the job, not leave it "running" for ever.
            let outcome = catch_unwind(AssertUnwindSafe(|| {
                run(&job, &source, session, deep, &kinds)
            }));
            match outcome {
                Ok(Ok(true)) => job.finish(Status::Finished, None),
                Ok(Ok(false)) => job.finish(Status::Stopped, None),
                Ok(Err(error)) => job.finish(Status::Failed, Some(error)),
                Err(_) => job.finish(
                    Status::Failed,
                    Some("the scan failed unexpectedly".to_owned()),
                ),
            }
        });
    if let Err(error) = spawned {
        jobs::close(id);
        return Err(text(error));
    }
    Ok(id)
}

/// Runs the scan. Returns whether it ran to its end.
fn run(
    job: &ScanJob,
    source: &ImageFile,
    session: Session,
    deep: bool,
    kinds: &[Kind],
) -> Result<bool> {
    let writer = RefCell::new(Writer {
        job,
        source,
        session,
        batch: Vec::new(),
        flushed: Instant::now(),
        error: None,
    });
    let mut deep_scanned = 0u64;
    let mut progress = |progress: Progress| {
        deep_scanned = progress.scanned;
        {
            let mut state = lock(&job.state);
            state.stage = Stage::Deep;
            state.scanned = progress.scanned;
            state.total = progress.total;
        }
        // Long stretches without a find must not hold back the last ones.
        writer.borrow_mut().flush_if_due();
        if job.may_go_on() {
            Flow::Continue
        } else {
            Flow::Stop
        }
    };
    let mut sink = |item: FoundItem| {
        if !kinds.is_empty() && !kinds.contains(&item.kind) {
            return;
        }
        // The filesystem pass has no other place to wait.
        job.may_go_on();
        writer.borrow_mut().add(item);
    };
    let outcome = ajian_core::scan(source, ScanOptions { deep }, &mut progress, &mut sink);

    let mut writer = writer.into_inner();
    writer.flush();
    if let Some(error) = writer.error {
        return Err(error);
    }
    let summary = outcome.map_err(text)?;
    lock(&job.state).unsearched = summary.unsearched;
    let finished = !job.stopping();
    let mut session = writer.session;
    if deep {
        session.checkpoint(DEEP_STAGE, deep_scanned).map_err(text)?;
    }
    if summary.unsearched > 0 {
        session
            .checkpoint(UNSEARCHED_STAGE, summary.unsearched)
            .map_err(text)?;
    }
    if finished {
        session.checkpoint(FINISHED_STAGE, 1).map_err(text)?;
    }
    Ok(finished)
}
