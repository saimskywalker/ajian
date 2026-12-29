//! A scan on a thread of its own, writing what it finds to a session file.

use std::cell::RefCell;
use std::fs;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use ajian_core::{Flow, Progress, ScanOptions, Structure};
use ajian_io::{ImageFile, ReadAt};
use ajian_model::{FoundItem, Kind, State};
use ajian_session::{Health, Session, SourceInfo};
use serde::Serialize;

use crate::device::{self, DISCONNECTED, Device, Expected, IDENTIFIER_PREFIX, InUse};
use crate::jobs::{self, Job, SessionInUse, lock};
use crate::ranges::{Failures, Ranges};
use crate::wire::{DriveKind, KindCounts};
use crate::{
    DEEP_STAGE, DRIVE_KIND_STAGE, FINISHED_STAGE, Result, UNREADABLE_STAGE, UNSEARCHED_STAGE,
    image_name, now, text,
};

/// Found items are stored this many at a time,
const BATCH: usize = 256;
/// or sooner, so that the first results show up at once.
const FLUSH_EVERY: Duration = Duration::from_millis(250);
/// How the app ends the names of its session files.
const SESSION_EXTENSION: &str = "ajian";
/// How often a paused scan looks whether it may go on.
const PAUSE_STEP: Duration = Duration::from_millis(50);

/// What the scan is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Stage {
    /// Waiting for the system's administrator prompt to be answered, before
    /// a drive is read.
    Permission,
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
    /// Bytes that were asked for and could not be read: of a drive at any
    /// time, of an image by the deep scan and known at its end.
    unreadable: u64,
    /// Items stored in the session so far, per kind.
    found: KindCounts,
    error: Option<String>,
    /// Why a drive could not be opened: `cancelled` (the prompt or the whole
    /// scan was cancelled), `refused`, `timed_out`, `replaced`, `no_card` or
    /// `failed`. There is no session file.
    access: Option<&'static str>,
}

/// Why a scan could not go on.
struct Failure {
    message: String,
    access: Option<&'static str>,
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self {
            message,
            access: None,
        }
    }
}

/// A scan that is running or has ended.
pub(crate) struct ScanJob {
    stop: AtomicBool,
    /// Set to stop as if the scan had never been started.
    discard: AtomicBool,
    paused: AtomicBool,
    state: Mutex<ScanState>,
}

impl ScanJob {
    fn new(stage: Stage, total: u64) -> Self {
        Self {
            stop: AtomicBool::new(false),
            discard: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            state: Mutex::new(ScanState {
                stage,
                status: Status::Running,
                scanned: 0,
                total,
                unsearched: 0,
                unreadable: 0,
                found: KindCounts::default(),
                error: None,
                access: None,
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

    /// Tells the scan to end and leave nothing behind: no session file, and
    /// a drive that is let go of.
    pub(crate) fn cancel(&self) {
        self.discard.store(true, Ordering::Relaxed);
        self.stop();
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

    /// Counts bytes read to judge files as progress of the filesystem pass,
    /// which has no other. The deep scan has its own.
    fn checked(&self, bytes: u64) {
        let mut state = lock(&self.state);
        if state.stage == Stage::Filesystem {
            state.scanned = state.scanned.saturating_add(bytes).min(state.total);
        }
    }

    fn finish(&self, status: Status, failure: Option<Failure>) {
        let mut state = lock(&self.state);
        state.stage = Stage::Done;
        state.status = status;
        if let Some(failure) = failure {
            state.error = Some(failure.message);
            state.access = failure.access;
        }
    }
}

/// The source as a scan reads it.
///
/// Once the scan is told to stop, every read fails: no pass over the source
/// goes on, wherever it is. After the search has taken note of that, it may
/// read for a moment more: only to say what the files are that it had found
/// by then. A place that could not be read is not read again
/// by the same scan: a failing drive may take seconds to say so each time,
/// and searching for the rest of a file asks for the same place over and
/// over. A smaller piece of it is still tried. Previews and restores read
/// the source itself, so that they do try again.
struct ScanSource {
    inner: Arc<dyn ReadAt>,
    job: Arc<ScanJob>,
    /// The source once more, when it is a drive.
    device: Option<Arc<Device>>,
    failures: Mutex<Failures>,
    /// Set once a read failed only because the scan is stopping.
    refused: AtomicBool,
    /// When the search took note that it is to stop.
    noted: Mutex<Option<Instant>>,
}

/// How long a search that stops may still read.
const WIND_UP: Duration = Duration::from_secs(2);

/// The smallest piece a bad place is narrowed down to: a sector of most
/// drives.
const NARROW: u64 = 4096;

impl ScanSource {
    fn new(job: &Arc<ScanJob>, inner: Arc<dyn ReadAt>, device: Option<Arc<Device>>) -> Self {
        Self {
            inner,
            job: Arc::clone(job),
            device,
            failures: Mutex::default(),
            refused: AtomicBool::new(false),
            noted: Mutex::default(),
        }
    }

    /// The search ends now, and only reports what it has found.
    fn wind_up(&self) {
        if !self.job.discard.load(Ordering::Relaxed) {
            lock(&self.noted).get_or_insert_with(Instant::now);
        }
    }

    fn may_read(&self) -> bool {
        self.job.may_go_on() || lock(&self.noted).is_some_and(|since| since.elapsed() < WIND_UP)
    }

    /// Finds what is bad between `start` and `end`, where a read failed, by
    /// halves. A range that overlaps an earlier one and fails as well is
    /// likely to be asked for with yet another start, so this is worth a few
    /// more reads.
    fn narrow(&self, mut start: u64, mut end: u64) -> (u64, u64) {
        let mut buffer = Vec::new();
        while end.saturating_sub(start) > NARROW && !self.job.stopping() {
            let half = end.saturating_sub(start).div_ceil(2);
            let Some(middle) = start
                .saturating_add(half)
                .checked_next_multiple_of(NARROW)
                .filter(|&middle| middle < end)
            else {
                break;
            };
            let Ok(len) = usize::try_from(middle.saturating_sub(start)) else {
                break;
            };
            buffer.resize(len, 0u8);
            if self.inner.read_exact_at(start, &mut buffer).is_err() {
                end = middle;
            } else {
                start = middle;
            }
        }
        (start, end)
    }
}

impl ReadAt for ScanSource {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> ajian_io::Result<usize> {
        let failed = |why: &str| ajian_io::Error::Read {
            offset,
            source: io::Error::other(why.to_owned()),
        };
        if !self.may_read() {
            self.refused.store(true, Ordering::Relaxed);
            return Err(failed("the scan was stopped"));
        }
        let len = u64::try_from(buf.len()).unwrap_or(u64::MAX);
        let end = offset.saturating_add(len).min(self.size());
        if lock(&self.failures).within(offset, end) {
            if let Some(device) = &self.device {
                device.lost(offset, end);
            }
            return Err(failed("this place could not be read before"));
        }
        let result = self.inner.read_at(offset, buf);
        if let Ok(read) = &result {
            let read = offset.saturating_add(u64::try_from(*read).unwrap_or(0));
            lock(&self.failures).came(offset, read);
        }
        if result.is_err() && !self.device.as_ref().is_some_and(|device| device.gone()) {
            let near = lock(&self.failures).touches(offset, end);
            let (from, to) = if near {
                self.narrow(offset, end)
            } else {
                (offset, end)
            };
            lock(&self.failures).add(from, to);
        }
        result
    }

    fn size(&self) -> u64 {
        self.inner.size()
    }
}

/// Stores found items in the session, a batch at a time.
struct Writer<'a> {
    job: &'a ScanJob,
    input: &'a Input,
    /// How many bytes may still be read only to judge files.
    health_left: u64,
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
                    if self.job.stopping() {
                        break;
                    }
                    let health = health(self.job, self.input, item, &mut self.health_left);
                    if self.input.gone() || self.job.stopping() {
                        // Then a failed read says nothing about the file.
                        break;
                    }
                    if let Some(health) = health {
                        // A health that cannot be stored stays unknown.
                        let _ = self.session.set_health(id, health);
                    }
                }
                let mut state = lock(&self.job.state);
                for item in &self.batch {
                    state.found.add(item.kind, 1);
                }
                if let Some(device) = &self.input.device {
                    state.unreadable = device.unreadable();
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

/// A source that remembers what was read from it.
struct Traced<'a> {
    inner: &'a dyn ReadAt,
    seen: Mutex<Ranges>,
}

impl ReadAt for Traced<'_> {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> ajian_io::Result<usize> {
        let n = self.inner.read_at(offset, buf)?;
        let end = offset.saturating_add(u64::try_from(n).unwrap_or(0));
        lock(&self.seen).add(offset, end);
        Ok(n)
    }

    fn size(&self) -> u64 {
        self.inner.size()
    }
}

/// How much is read at a time to see whether it can be.
const PROBE: usize = 1 << 20;

/// How much of a drive one scan reads only to see whether files can be read
/// completely. Without a limit, a card full of long videos would take as long
/// as a deep scan before the first result of one.
const HEALTH_BUDGET: u64 = 4 << 30;

/// Judges `item` by its structure; `None` when that says nothing.
///
/// Following a structure skips most of a video: its media data has no
/// structure. On a drive with bad sectors those bytes may be unreadable, so
/// a file from a drive only counts as intact once all of it was read. That
/// is done for deleted files, as long as `budget` lasts. A file that is
/// still there is left unjudged instead of reading all of the drive's used
/// space.
fn health(job: &ScanJob, input: &Input, item: &FoundItem, budget: &mut u64) -> Option<Health> {
    if input.device.is_none() {
        return match ajian_core::structure(&input.source, item) {
            Structure::Whole => Some(Health::Intact),
            Structure::Cut => Some(Health::Partial),
            Structure::Unknown => None,
        };
    }
    let source = Traced {
        inner: &input.source,
        seen: Mutex::default(),
    };
    match ajian_core::structure(&source, item) {
        Structure::Unknown => return None,
        Structure::Cut => return Some(Health::Partial),
        Structure::Whole => {}
    }
    let seen = source.seen.into_inner().unwrap_or_default();
    let mut unseen = Vec::new();
    let mut left = item.size;
    for extent in &item.extents {
        let len = extent.len.min(left);
        left = left.saturating_sub(len);
        unseen.extend(seen.missing(extent.offset, extent.offset.saturating_add(len)));
    }
    let total = unseen.iter().fold(0u64, |sum, (at, end)| {
        sum.saturating_add(end.saturating_sub(*at))
    });
    if total > 0 && (item.state != State::Deleted || total > *budget) {
        return None;
    }
    let mut buffer = vec![0u8; PROBE.min(usize::try_from(total).unwrap_or(PROBE))];
    for (mut at, end) in unseen {
        while at < end {
            let want = usize::try_from(end.saturating_sub(at)).map_or(PROBE, |n| n.min(PROBE));
            let part = buffer.get_mut(..want)?;
            let step = u64::try_from(want).ok()?;
            *budget = budget.saturating_sub(step);
            if input.source.read_exact_at(at, part).is_err() {
                return (!job.stopping()).then_some(Health::Partial);
            }
            job.checked(step);
            at = at.saturating_add(step);
        }
    }
    Some(Health::Intact)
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
    let total = source.size();
    let source: Arc<dyn ReadAt> = Arc::new(source);
    let job = Arc::new(ScanJob::new(Stage::Filesystem, total));
    spawn(job, session_path, deep, kinds, move |job| {
        Ok((Input::new(job, source, None), session))
    })
}

/// What a scan of a drive needs to know.
pub(crate) struct DeviceScan {
    /// The device node, such as `/dev/rdisk4`.
    pub(crate) device: PathBuf,
    /// The drive's name for people.
    pub(crate) name: String,
    /// The drive the user was shown.
    pub(crate) expected: Expected,
    /// What to call it in the session's texts, when the app knows.
    pub(crate) kind: Option<DriveKind>,
    pub(crate) session: PathBuf,
    /// Open the device as this user, without the prompt (tests).
    pub(crate) direct: bool,
}

/// Starts a scan of a drive and returns the job's number.
///
/// The job first opens the drive, which shows the system's administrator
/// prompt and waits for it to be answered (stage `permission`). Only once
/// the drive is open is the session file made; a cancelled prompt leaves
/// nothing behind. A session file on the drive itself is refused, since that
/// would write to it. The open drive stays open for the session's previews and
/// restores.
pub(crate) fn start_device(scan: DeviceScan, deep: bool, kinds: &[Kind]) -> Result<u64> {
    if scan.session.exists() {
        return Err("a file already exists at the session path".to_owned());
    }
    let job = Arc::new(ScanJob::new(Stage::Permission, 0));
    let session = scan.session.clone();
    spawn(job, &session, deep, kinds, open_device(scan))
}

/// Opens the drive of `scan` and makes its session file.
fn open_device(scan: DeviceScan) -> impl FnOnce(&Arc<ScanJob>) -> Opened + Send + 'static {
    move |job| {
        let not_read = |message: String, code| Failure {
            message,
            access: Some(code),
        };
        // Before the user is asked for permission.
        device::refuse_session_place(&scan.device, &scan.expected, &scan.session)
            .map_err(|message| not_read(message, "session_place"))?;
        let opened = device::open(&scan.device, &scan.expected, scan.direct, &|| {
            job.stopping()
        })
        .map_err(|error| not_read(error.message, error.code))?;
        if job.stopping() {
            return Err(not_read("the scan was cancelled".to_owned(), "cancelled"));
        }
        device::refuse_same_drive(&opened, &scan.session)
            .map_err(|message| not_read(message, "session_place"))?;
        let size = opened.size();
        let info = SourceInfo {
            name: scan.name,
            size,
            identifier: format!("{IDENTIFIER_PREFIX}{}", opened.path().display()),
            started: now(),
        };
        let mut session = Session::create(&scan.session, &info)
            .map_err(|error| not_read(text(error), "failed"))?;
        if let Some(kind) = scan.kind {
            // Only its name depends on this.
            let _ = session.checkpoint(DRIVE_KIND_STAGE, kind.number());
        }
        let opened = Arc::new(opened);
        device::keep(&scan.session, &opened);
        {
            let mut state = lock(&job.state);
            state.stage = Stage::Filesystem;
            state.total = size;
        }
        let source = Arc::clone(&opened) as Arc<dyn ReadAt>;
        Ok((Input::new(job, source, Some(opened)), session))
    }
}

/// What a job reads.
struct Input {
    source: ScanSource,
    /// The source once more, when it is a drive that can be unplugged.
    device: Option<Arc<Device>>,
    /// Keeps the drive from being let go of.
    _in_use: Option<InUse>,
}

impl Input {
    fn new(job: &Arc<ScanJob>, source: Arc<dyn ReadAt>, device: Option<Arc<Device>>) -> Self {
        Self {
            source: ScanSource::new(job, source, device.clone()),
            _in_use: device.as_ref().map(InUse::new),
            device,
        }
    }

    fn gone(&self) -> bool {
        self.device.as_ref().is_some_and(|device| device.gone())
    }
}

/// What a job opens before it scans: the source and the session file.
type Opened = std::result::Result<(Input, Session), Failure>;

/// Removes the session file of a scan that was cancelled, and lets go of
/// its drive.
fn discard(session: &Path) {
    device::forget(session);
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut path = session.as_os_str().to_owned();
        path.push(suffix);
        // Most of them do not exist.
        let _ = fs::remove_file(PathBuf::from(path));
    }
}

/// As [`discard`], for a scan that is over and that the app gave up late.
///
/// The path comes with a request, so it is only believed to be what it says
/// when everything fits: a full path (which leaves out the `file:` addresses
/// `SQLite` knows), named like a session, of an ordinary file and no link,
/// which says what it scanned, and which no job uses.
pub(crate) fn discard_ended(session: &Path) -> Result<()> {
    if !session.is_absolute()
        || session
            .extension()
            .is_none_or(|end| end != SESSION_EXTENSION)
    {
        return Err("the request names no session file".to_owned());
    }
    if !fs::symlink_metadata(session).map_err(text)?.is_file() {
        return Err("the session is not an ordinary file".to_owned());
    }
    jobs::unless_in_use(session, || ())?;
    // Closed again before the file is removed, as Windows wants it.
    Session::open(session)
        .and_then(|session| session.source())
        .map_err(text)?;
    jobs::unless_in_use(session, || discard(session))
}

/// Starts `job`, which calls `open` and scans what it gives into
/// `session_path`, on a thread of its own. Returns its number.
fn spawn(
    job: Arc<ScanJob>,
    session_path: &Path,
    deep: bool,
    kinds: &[Kind],
    open: impl FnOnce(&Arc<ScanJob>) -> Opened + Send + 'static,
) -> Result<u64> {
    let id = jobs::add(Job::Scan(Arc::clone(&job)));
    let kinds = kinds.to_vec();
    let session_path = session_path.to_path_buf();
    let in_use = SessionInUse::new(&session_path);
    let spawned = thread::Builder::new()
        .name("ajian-scan".to_owned())
        .spawn(move || {
            // A panic must end the job, not leave it "running" for ever.
            let outcome = catch_unwind(AssertUnwindSafe(|| {
                let (input, session) = open(&job)?;
                run(&job, &input, session, deep, &kinds).map_err(Failure::from)
            }));
            // Before the job says it is done: the app may give the session up
            // right after that.
            drop(in_use);
            if job.discard.load(Ordering::Relaxed) {
                // When the drive did not even open, no session was made and
                // whatever is at its path is not ours.
                if !matches!(&outcome, Ok(Err(failure)) if failure.access.is_some()) {
                    discard(&session_path);
                }
                let failure = Failure {
                    message: "the scan was cancelled".to_owned(),
                    access: Some("cancelled"),
                };
                return job.finish(Status::Stopped, Some(failure));
            }
            match outcome {
                Ok(Ok(true)) => job.finish(Status::Finished, None),
                Ok(Ok(false)) => job.finish(Status::Stopped, None),
                Ok(Err(failure)) => job.finish(Status::Failed, Some(failure)),
                Err(_) => job.finish(
                    Status::Failed,
                    Some(Failure::from("the scan failed unexpectedly".to_owned())),
                ),
            }
        });
    if let Err(error) = spawned {
        jobs::close(id);
        return Err(text(error));
    }
    Ok(id)
}

/// Writes how much could not be read, if that is anything.
fn note_unreadable(job: &ScanJob, session: &mut Session, unreadable: u64) {
    lock(&job.state).unreadable = unreadable;
    if unreadable > 0 {
        // The app says it from the state as well.
        let _ = session.checkpoint(UNREADABLE_STAGE, unreadable);
    }
}

/// Runs the scan. Returns whether it ran to its end.
fn run(job: &ScanJob, input: &Input, session: Session, deep: bool, kinds: &[Kind]) -> Result<bool> {
    let writer = RefCell::new(Writer {
        job,
        input,
        health_left: HEALTH_BUDGET,
        session,
        batch: Vec::new(),
        flushed: Instant::now(),
        error: None,
    });
    let mut deep_scanned = 0u64;
    // Of an image. What stopping refuses to read is not unreadable.
    let mut unreadable = 0u64;
    let refused = || input.source.refused.load(Ordering::Relaxed);
    let mut progress = |progress: Progress| {
        deep_scanned = progress.scanned;
        if !refused() {
            unreadable = progress.unreadable;
        }
        {
            let mut state = lock(&job.state);
            state.stage = Stage::Deep;
            if let Some(device) = &input.device {
                state.unreadable = device.unreadable();
            }
            state.scanned = progress.scanned;
            state.total = progress.total;
        }
        // Long stretches without a find must not hold back the last ones.
        writer.borrow_mut().flush_if_due();
        if job.may_go_on() && !input.gone() {
            Flow::Continue
        } else {
            input.source.wind_up();
            Flow::Stop
        }
    };
    let mut sink = |item: FoundItem| {
        if !kinds.is_empty() && !kinds.contains(&item.kind) {
            return;
        }
        // The filesystem pass is told of failed reads only by what is
        // missing: with its last reads refused, it may misjudge a file.
        // The search leaves such files out itself.
        if refused() && lock(&job.state).stage == Stage::Filesystem {
            return;
        }
        // It has no other place to wait, either.
        job.may_go_on();
        writer.borrow_mut().add(item);
    };
    let outcome = ajian_core::scan(
        &input.source,
        ScanOptions { deep },
        &mut progress,
        &mut sink,
    );

    let mut writer = writer.into_inner();
    writer.flush();
    if let Some(error) = writer.error {
        return Err(error);
    }
    let mut session = writer.session;
    if let Some(device) = &input.device {
        // Kept however the scan ended.
        note_unreadable(job, &mut session, device.unreadable());
    }
    // This too. Without it the time of the file says when, so failing to
    // store it does not make a failed scan.
    let _ = session.set_ended(now());
    if input.gone() {
        // What was found so far is stored; the session is not finished.
        return Err(DISCONNECTED.to_owned());
    }
    let summary = match outcome {
        // It could not read on because it was told to stop.
        Err(_) if job.stopping() => return Ok(false),
        outcome => outcome.map_err(text)?,
    };
    if input.device.is_none() {
        if !refused() {
            unreadable = summary.deep.map_or(0, |deep| deep.bytes_unreadable);
        }
        note_unreadable(job, &mut session, unreadable);
    }
    let finished = !job.stopping();
    // A pass that was cut short does not know what it would have found.
    let unsearched = if finished { summary.unsearched } else { 0 };
    lock(&job.state).unsearched = unsearched;
    if deep {
        session.checkpoint(DEEP_STAGE, deep_scanned).map_err(text)?;
    }
    if unsearched > 0 {
        session
            .checkpoint(UNSEARCHED_STAGE, unsearched)
            .map_err(text)?;
    }
    if finished {
        session.checkpoint(FINISHED_STAGE, 1).map_err(text)?;
    }
    Ok(finished)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(job: &ScanJob, until: impl Fn(&ScanState) -> bool) -> ScanState {
        let started = Instant::now();
        loop {
            let state = job.snapshot();
            if until(&state) {
                return state;
            }
            assert!(started.elapsed() < Duration::from_secs(30));
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// A paused scan of a file standing in for a drive, once it is open.
    fn paused(folder: &Path) -> (Arc<ScanJob>, PathBuf) {
        fs::create_dir_all(folder).unwrap();
        let drive = folder.join("drive");
        fs::write(&drive, vec![0u8; 8 << 20]).unwrap();
        let session = folder.join("one.ajian");
        let scan = DeviceScan {
            device: drive,
            name: "x".to_owned(),
            expected: Expected::default(),
            kind: None,
            session: session.clone(),
            direct: true,
        };
        // Not `start_device`: the job has to be paused before it runs.
        let job = Arc::new(ScanJob::new(Stage::Permission, 0));
        job.set_paused(true);
        spawn(Arc::clone(&job), &session, true, &[], open_device(scan)).unwrap();
        wait(&job, |state| state.total != 0);
        (job, session)
    }

    #[test]
    fn a_drive_pulled_out_ends_the_scan_and_keeps_what_was_found() {
        let folder = std::env::temp_dir().join(format!("ajian-pulled-{}", std::process::id()));
        let (job, session) = paused(&folder);
        device::pull_out(&session);
        job.set_paused(false);
        let state = wait(&job, |state| state.stage == Stage::Done);
        assert_eq!(state.status, Status::Failed);
        assert_eq!(state.error.as_deref(), Some(DISCONNECTED));
        // The drive had been opened, so there is a session to look at.
        assert_eq!(state.access, None);
        assert_eq!(device::is_open(&session), Some(false));
        let stored = Session::open(&session).unwrap();
        assert_eq!(stored.checkpoint_of(FINISHED_STAGE).unwrap(), None);
        assert!(stored.ended().unwrap().is_some());
        drop(stored);
        let _ = fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_scan_stopped_before_the_drive_opened_leaves_nothing() {
        let folder = std::env::temp_dir().join(format!("ajian-early-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let drive = folder.join("drive");
        fs::write(&drive, vec![0u8; 4096]).unwrap();
        let session = folder.join("one.ajian");
        let job = Arc::new(ScanJob::new(Stage::Permission, 0));
        job.stop();
        let scan = DeviceScan {
            device: drive,
            name: "x".to_owned(),
            expected: Expected::default(),
            kind: None,
            session: session.clone(),
            direct: true,
        };
        spawn(Arc::clone(&job), &session, true, &[], open_device(scan)).unwrap();
        let state = wait(&job, |state| state.stage == Stage::Done);
        assert_eq!(state.access, Some("cancelled"));
        assert!(!session.exists());
        assert_eq!(device::is_open(&session), Some(false));
        let _ = fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_cancelled_scan_leaves_nothing_even_after_the_drive_opened() {
        let folder = std::env::temp_dir().join(format!("ajian-cancel-{}", std::process::id()));
        let (job, session) = paused(&folder);
        assert!(session.exists());
        job.cancel();
        let state = wait(&job, |state| state.stage == Stage::Done);
        assert_eq!(state.status, Status::Stopped);
        assert_eq!(state.access, Some("cancelled"));
        let left: Vec<_> = fs::read_dir(&folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(left, ["drive"]);
        assert_eq!(device::is_open(&session), Some(false));
        let _ = fs::remove_dir_all(&folder);
    }

    /// A source with one bad block that counts how often it is asked.
    struct Failing {
        size: u64,
        bad: std::ops::Range<u64>,
        failed: std::sync::atomic::AtomicU32,
    }

    impl ReadAt for Failing {
        fn read_at(&self, offset: u64, buf: &mut [u8]) -> ajian_io::Result<usize> {
            let end = offset + buf.len() as u64;
            if offset < self.bad.end && self.bad.start < end {
                self.failed.fetch_add(1, Ordering::Relaxed);
                return Err(ajian_io::Error::Read {
                    offset,
                    source: io::Error::other("bad sector"),
                });
            }
            buf.fill(1);
            Ok(buf.len())
        }

        fn size(&self) -> u64 {
            self.size
        }
    }

    #[test]
    fn a_bad_place_is_not_read_again_and_again() {
        const KIB: u64 = 1024;
        let drive = Arc::new(Failing {
            size: 1024 * KIB,
            bad: 300 * KIB..304 * KIB,
            failed: std::sync::atomic::AtomicU32::new(0),
        });
        let job = Arc::new(ScanJob::new(Stage::Deep, 0));
        let source = ScanSource::new(&job, Arc::clone(&drive) as Arc<dyn ReadAt>, None);
        let read = |at: u64, len: u64| {
            let mut buf = vec![0u8; usize::try_from(len).unwrap()];
            source.read_exact_at(at, &mut buf).is_ok()
        };
        for _ in 0..100 {
            assert!(!read(256 * KIB, 64 * KIB));
        }
        assert_eq!(drive.failed.load(Ordering::Relaxed), 1);
        // The same place with every start there is, as a search for the rest
        // of a file asks for it.
        for _ in 0..10 {
            for start in (200 * KIB..340 * KIB).step_by(512) {
                let bad = start < 304 * KIB && start + 64 * KIB > 300 * KIB;
                assert_eq!(read(start, 64 * KIB), !bad, "{start}");
            }
        }
        // Of more than 1300 reads that touch it.
        let failed = drive.failed.load(Ordering::Relaxed);
        assert!(failed < 64, "{failed}");
        // Everything around it is still read.
        assert!(read(256 * KIB, 44 * KIB) && read(304 * KIB, 16 * KIB));
        // Stopping ends every read, also of what is fine.
        job.stop();
        assert!(!read(0, 512));
        assert!(source.refused.load(Ordering::Relaxed));
    }

    /// An image that asks for a stop once something at `trigger` is read.
    struct Trigger {
        data: Vec<u8>,
        trigger: u64,
        bad: std::ops::Range<u64>,
        job: Arc<ScanJob>,
        /// First pause, and stop a little later.
        pause: bool,
    }

    impl ReadAt for Trigger {
        fn read_at(&self, offset: u64, buf: &mut [u8]) -> ajian_io::Result<usize> {
            let end = offset + buf.len() as u64;
            if offset < self.bad.end && self.bad.start < end {
                return Err(ajian_io::Error::Read {
                    offset,
                    source: io::Error::other("bad sector"),
                });
            }
            // The chunks of the search are longer than what a format reads.
            if (offset..end).contains(&self.trigger) && buf.len() < 512 << 10 {
                if self.pause {
                    self.job.set_paused(true);
                    let job = Arc::clone(&self.job);
                    thread::spawn(move || {
                        thread::sleep(Duration::from_millis(100));
                        job.stop();
                    });
                } else {
                    self.job.stop();
                }
            }
            let at = usize::try_from(offset).unwrap().min(self.data.len());
            let len = buf.len().min(self.data.len() - at);
            buf[..len].copy_from_slice(&self.data[at..at + len]);
            Ok(len)
        }

        fn size(&self) -> u64 {
            self.data.len() as u64
        }
    }

    /// A JPEG with `len` bytes of picture data; cut off without its end.
    fn jpeg(len: usize, whole: bool) -> Vec<u8> {
        let mut file = vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 16];
        file.extend(b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
        file.extend([0xFF, 0xDB, 0, 67, 0]);
        file.extend([1; 64]);
        file.extend([0xFF, 0xC0, 0, 11, 8, 0, 64, 0, 64, 1, 1, 0x11, 0]);
        file.extend([0xFF, 0xC4, 0, 20, 0, 1]);
        file.extend([0; 16]);
        file.extend([0xFF, 0xDA, 0, 8, 1, 1, 0, 0, 63, 0]);
        file.extend((0..len).map(|i| u8::try_from(i % 251).unwrap()));
        if whole {
            file.extend([0xFF, 0xD9]);
        }
        file
    }

    /// A file that is being measured when the scan stops must not be kept
    /// as one that is cut off there. What was found before stays.
    #[test]
    fn stopping_in_the_middle_of_a_file_keeps_no_part_of_it() {
        let folder = std::env::temp_dir().join(format!("ajian-stop-mid-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        // Picture data ends at such a mark, so the search for the rest of the
        // broken file is quick.
        let mut data = [0xFF, 0xD8, 0, 0].repeat((6 << 20) / 4);
        let (before, cut, long) = (jpeg(5000, true), jpeg(9000, false), jpeg(1 << 20, true));
        let place = [0usize, 64 << 10, 3 << 20];
        for (at, file) in place.iter().zip([&before, &cut, &long]) {
            data[*at..at + file.len()].copy_from_slice(file);
        }
        let scan = |name: &str, trigger: u64, pause: bool| {
            let path = folder.join(name);
            let info = SourceInfo {
                name: "x".to_owned(),
                size: data.len() as u64,
                identifier: "x".to_owned(),
                started: 0,
            };
            let session = Session::create(&path, &info).unwrap();
            let job = Arc::new(ScanJob::new(Stage::Filesystem, info.size));
            let source = Arc::new(Trigger {
                data: data.clone(),
                trigger,
                bad: 2 << 20..(2 << 20) + 4096,
                job: Arc::clone(&job),
                pause,
            });
            spawn(Arc::clone(&job), &path, true, &[], move |job| {
                Ok((Input::new(job, source, None), session))
            })
            .unwrap();
            let state = wait(&job, |state| state.stage == Stage::Done);
            let stored = Session::open(&path).unwrap();
            let items: Vec<(u64, u64, Option<String>)> = (1..10)
                .filter_map(|id| stored.item(ajian_session::ItemId(id)).unwrap())
                .map(|stored| stored.item)
                .map(|item| (item.extents[0].offset, item.size, item.format))
                .collect();
            (state, items)
        };
        let (state, all) = scan("all", u64::MAX, false);
        assert_eq!(state.status, Status::Finished);
        assert_eq!(state.unreadable, 64 << 10);
        let mut sizes: Vec<(u64, u64)> = all.iter().map(|item| (item.0, item.1)).collect();
        sizes.sort_unstable();
        assert_eq!(sizes.len(), 3);
        assert_eq!(sizes[0], (0, before.len() as u64));
        assert_eq!(sizes[1].0, 64 << 10);
        assert!(sizes[1].1 <= cut.len() as u64 + 2, "{sizes:?}");
        assert_eq!(sizes[2], (3 << 20, long.len() as u64));

        for (name, pause) in [("stop", false), ("pause", true)] {
            let (state, items) = scan(name, (3 << 20) + (600 << 10), pause);
            assert_eq!(state.status, Status::Stopped, "{name}");
            // What could not be read before the stop is still said.
            assert_eq!(state.unreadable, 64 << 10, "{name}");
            // Nothing of the long file, and the two others as they were.
            let mut expected: Vec<_> = all.iter().filter(|item| item.0 < 3 << 20).collect();
            expected.sort();
            let mut items: Vec<_> = items.iter().collect();
            items.sort();
            assert_eq!(items, expected, "{name}");
        }
        let _ = fs::remove_dir_all(&folder);
    }

    /// A source that gives nothing any more, for good, once a read reaches
    /// `end`.
    struct Dying {
        data: Vec<u8>,
        end: u64,
        dead: AtomicBool,
    }

    impl ReadAt for Dying {
        fn read_at(&self, offset: u64, buf: &mut [u8]) -> ajian_io::Result<usize> {
            // The first pass looks at the end of the disk as well.
            if offset == self.end && buf.len() > 512 << 10 {
                self.dead.store(true, Ordering::Relaxed);
            }
            if self.dead.load(Ordering::Relaxed) {
                return Err(ajian_io::Error::Read {
                    offset,
                    source: io::Error::other("dead"),
                });
            }
            let at = usize::try_from(offset).unwrap().min(self.data.len());
            let len = buf.len().min(self.data.len() - at);
            buf[..len].copy_from_slice(&self.data[at..at + len]);
            Ok(len)
        }

        fn size(&self) -> u64 {
            self.data.len() as u64
        }
    }

    /// An entry of a ZIP archive, not compressed.
    fn zipped(name: &str, body: &[u8]) -> Vec<u8> {
        let mut out = b"PK\x03\x04\x14\0\0\0\0\0\0\0\0\0\0\0\0\0".to_vec();
        for _ in 0..2 {
            out.extend(u32::try_from(body.len()).unwrap().to_le_bytes());
        }
        out.extend(u16::try_from(name.len()).unwrap().to_le_bytes());
        out.extend([0, 0]);
        out.extend(name.as_bytes());
        out.extend(body);
        out
    }

    /// Broken files wait for the rest of them. What they are is known by
    /// then, whatever becomes of the drive.
    #[test]
    fn a_waiting_file_keeps_its_type_when_the_source_dies() {
        let folder = std::env::temp_dir().join(format!("ajian-dying-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let mut data = vec![0u8; 4 << 20];
        let mut heic = boxed(b"ftyp", b"heic\0\0\0\0mif1heic");
        // The picture data goes on past the end of the disk.
        heic.extend((8u32 << 20).to_be_bytes());
        heic.extend(b"mdat");
        data[64 << 10..(64 << 10) + heic.len()].copy_from_slice(&heic);
        let mut docx = zipped("[Content_Types].xml", &[b'x'; 700]);
        docx.extend(zipped("word/document.xml", &[b'y'; 900]));
        data[128 << 10..(128 << 10) + docx.len()].copy_from_slice(&docx);
        let scan = |name: &str, kinds: &[Kind], end: u64| {
            let path = folder.join(name);
            let info = SourceInfo {
                name: "x".to_owned(),
                size: data.len() as u64,
                identifier: "x".to_owned(),
                started: 0,
            };
            let session = Session::create(&path, &info).unwrap();
            let source = Arc::new(Dying {
                data: data.clone(),
                end,
                dead: AtomicBool::new(false),
            });
            let job = Arc::new(ScanJob::new(Stage::Filesystem, info.size));
            spawn(Arc::clone(&job), &path, true, kinds, move |job| {
                Ok((Input::new(job, source, None), session))
            })
            .unwrap();
            let state = wait(&job, |state| state.stage == Stage::Done);
            assert_eq!(state.status, Status::Finished);
            assert_eq!(state.unreadable > 0, end != u64::MAX);
            let stored = Session::open(&path).unwrap();
            let mut items: Vec<(String, Kind)> = (1..10)
                .filter_map(|id| stored.item(ajian_session::ItemId(id)).unwrap())
                .map(|stored| (stored.item.format.unwrap(), stored.item.kind))
                .collect();
            items.sort_by(|a, b| a.0.cmp(&b.0));
            items
        };
        let photo = ("heic".to_owned(), Kind::Photo);
        let both = [("docx".to_owned(), Kind::Document), photo.clone()];
        for (name, end) in [("whole", u64::MAX), ("dies", 2 << 20)] {
            assert_eq!(scan(&format!("{name}-all"), &[], end), both, "{name}");
            let photos = scan(&format!("{name}-photos"), &[Kind::Photo], end);
            assert_eq!(photos, std::slice::from_ref(&photo), "{name}");
        }
        let _ = fs::remove_dir_all(&folder);
    }

    /// Only a session file nobody uses is removed for a late cancel.
    #[test]
    fn only_a_session_that_is_not_in_use_is_discarded() {
        let folder = std::env::temp_dir().join(format!("ajian-discard-{}", std::process::id()));
        let (job, session) = paused(&folder);
        // The scan still runs.
        let refused = discard_ended(&session).unwrap_err();
        assert!(refused.contains("still uses"), "{refused}");
        // By another path to the same file, too.
        let detour = folder.join("..").join(folder.file_name().unwrap());
        let refused = discard_ended(&detour.join("one.ajian")).unwrap_err();
        assert!(refused.contains("still uses"), "{refused}");
        assert!(session.exists());
        job.stop();
        job.set_paused(false);
        wait(&job, |state| state.stage == Stage::Done);

        // The same file under another name, and as an address.
        let other = folder.join("one.db");
        fs::copy(&session, &other).unwrap();
        assert!(discard_ended(&other).is_err());
        let address = format!("file:{}", session.display());
        for no_path in [address.as_str(), "one.ajian"] {
            let refused = discard_ended(Path::new(no_path)).unwrap_err();
            assert!(refused.contains("names no session"), "{refused}");
        }
        assert!(discard_ended(&folder.join("missing.ajian")).is_err());
        let place = folder.join("folder.ajian");
        fs::create_dir(&place).unwrap();
        assert!(discard_ended(&place).is_err());
        #[cfg(unix)]
        {
            let link = folder.join("link.ajian");
            std::os::unix::fs::symlink(&session, &link).unwrap();
            assert!(discard_ended(&link).is_err());
            assert!(fs::symlink_metadata(&link).is_ok());
        }
        let text = folder.join("text.ajian");
        fs::write(&text, b"no session").unwrap();
        assert!(discard_ended(&text).is_err());
        // A database with the right version that does not say what it is of.
        let mut bytes = fs::read(&session).unwrap();
        let key = b"identifier";
        let places: Vec<usize> = (0..bytes.len() - key.len())
            .filter(|&at| bytes[at..].starts_with(key))
            .collect();
        for at in places {
            bytes[at + key.len() - 1] = b's';
        }
        let foreign = folder.join("foreign.ajian");
        fs::write(&foreign, bytes).unwrap();
        assert!(Session::open(&foreign).is_ok());
        assert!(discard_ended(&foreign).is_err());
        assert!(foreign.exists());
        assert!(other.exists() && session.exists() && place.exists() && text.exists());

        // Given up right after its end, it goes.
        assert_eq!(discard_ended(&session), Ok(()));
        assert!(!session.exists() && other.exists());
        let _ = fs::remove_dir_all(&folder);
    }

    /// Stopped in the filesystem pass, a scan ends at once, as stopped and
    /// not as failed, and claims nothing.
    #[test]
    fn a_scan_stopped_in_the_filesystem_pass_ends_there() {
        let folder = std::env::temp_dir().join(format!("ajian-stop-fs-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let image = folder.join("card.img");
        fs::write(&image, vec![0u8; 4 << 20]).unwrap();
        for deep in [false, true] {
            let path = folder.join(format!("{deep}.ajian"));
            let session = Session::create(
                &path,
                &SourceInfo {
                    name: "x".to_owned(),
                    size: 4 << 20,
                    identifier: "x".to_owned(),
                    started: 0,
                },
            )
            .unwrap();
            let job = Arc::new(ScanJob::new(Stage::Filesystem, 4 << 20));
            job.set_paused(true);
            let source = Arc::new(ImageFile::open(&image).unwrap());
            spawn(Arc::clone(&job), &path, deep, &[], move |job| {
                Ok((Input::new(job, source, None), session))
            })
            .unwrap();
            thread::sleep(Duration::from_millis(100));
            assert_eq!(job.snapshot().stage, Stage::Filesystem);
            job.stop();
            let state = wait(&job, |state| state.stage == Stage::Done);
            assert_eq!(state.status, Status::Stopped);
            assert_eq!(
                (state.error, state.unsearched, state.unreadable),
                (None, 0, 0)
            );
        }
        let _ = fs::remove_dir_all(&folder);
    }

    fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = u32::try_from(body.len() + 8)
            .unwrap()
            .to_be_bytes()
            .to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        out
    }

    /// The structure of a video is whole even when its pictures cannot be
    /// read; then it must not be called intact.
    #[test]
    fn a_video_with_unreadable_media_is_not_intact() {
        let folder = std::env::temp_dir().join(format!("ajian-video-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let mut video = boxed(b"ftyp", b"isom\0\0\0\0isom");
        video.extend(boxed(b"moov", &boxed(b"mvhd", &[0; 100])));
        video.extend(boxed(b"mdat", &vec![5; 3 << 20]));
        let path = folder.join("drive");
        fs::write(&path, &video).unwrap();
        let size = video.len() as u64;
        let job = Arc::new(ScanJob::new(Stage::Filesystem, size));
        let open = || {
            let device = device::open(&path, &Expected::default(), true, &|| false);
            let device = Arc::new(device.ok().unwrap());
            let source = Arc::clone(&device) as Arc<dyn ReadAt>;
            Input::new(&job, source, Some(device))
        };
        let judge =
            |input: &Input, item: &FoundItem| health(&job, input, item, &mut HEALTH_BUDGET.clone());
        let item = |state| {
            FoundItem::new(
                size,
                vec![ajian_model::Extent::new(0, size)],
                ajian_model::Origin::Filesystem,
                state,
            )
        };
        let (deleted, existing) = (item(State::Deleted), item(State::Existing));
        assert_eq!(judge(&open(), &deleted), Some(Health::Intact));
        // The app sees that something is going on.
        let checked = job.snapshot().scanned;
        assert!(checked > 2 << 20 && checked <= size, "{checked}");
        // Nobody read all of it, so nothing is claimed.
        assert_eq!(judge(&open(), &existing), None);
        // Nor when that would take too long.
        let mut budget = 1 << 20;
        assert_eq!(health(&job, &open(), &deleted, &mut budget), None);
        assert_eq!(budget, 1 << 20);

        let input = open();
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(2 << 20)
            .unwrap();
        let structure = ajian_core::structure(&input.source, &deleted);
        assert_eq!(structure, Structure::Whole);
        assert_eq!(judge(&input, &deleted), Some(Health::Partial));
        assert!(input.device.unwrap().unreadable() > 0);
        // Told to stop, it does not go on reading.
        fs::write(&path, &video).unwrap();
        job.stop();
        assert_eq!(judge(&open(), &deleted), None);
        let _ = fs::remove_dir_all(&folder);
    }

    #[test]
    fn what_could_not_be_read_is_kept_with_the_session() {
        let folder = std::env::temp_dir().join(format!("ajian-lost-{}", std::process::id()));
        let (job, session) = paused(&folder);
        fs::OpenOptions::new()
            .write(true)
            .open(folder.join("drive"))
            .unwrap()
            .set_len(6 << 20)
            .unwrap();
        job.set_paused(false);
        let state = wait(&job, |state| state.stage == Stage::Done);
        assert_eq!(state.status, Status::Finished);
        assert_eq!(state.unreadable, 2 << 20);
        let stored = Session::open(&session).unwrap();
        let kept = stored.checkpoint_of(UNREADABLE_STAGE).unwrap();
        assert_eq!(kept, Some(2 << 20));
        drop(stored);
        device::release(&session).unwrap();
        let _ = fs::remove_dir_all(&folder);
    }
}
