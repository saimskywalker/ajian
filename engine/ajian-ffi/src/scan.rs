//! A scan on a thread of its own, writing what it finds to a session file.

use std::cell::RefCell;
use std::fs;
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

use crate::device::{self, DISCONNECTED, Device, Expected, IDENTIFIER_PREFIX};
use crate::jobs::{self, Job, lock};
use crate::ranges::Ranges;
use crate::wire::{DriveKind, KindCounts};
use crate::{
    DEEP_STAGE, DRIVE_KIND_STAGE, FINISHED_STAGE, Result, UNREADABLE_STAGE, UNSEARCHED_STAGE,
    image_name, now, text,
};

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

/// Stores found items in the session, a batch at a time.
struct Writer<'a> {
    job: &'a ScanJob,
    input: &'a Input,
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
                    let health = health(self.job, self.input, item);
                    if self.input.gone() {
                        // The drive left, which says nothing about the file.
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

/// Judges `item` by its structure; `None` when that says nothing.
///
/// Following a structure skips most of a video: its media data has no
/// structure. On a drive with bad sectors those bytes may be unreadable, so
/// a file from a drive only counts as intact once all of it was read. That
/// is done for deleted files. A file that is still there is left unjudged
/// instead of reading all of the drive's used space.
fn health(job: &ScanJob, input: &Input, item: &FoundItem) -> Option<Health> {
    if input.device.is_none() {
        return match ajian_core::structure(input.source.as_ref(), item) {
            Structure::Whole => Some(Health::Intact),
            Structure::Cut => Some(Health::Partial),
            Structure::Unknown => None,
        };
    }
    let source = Traced {
        inner: input.source.as_ref(),
        seen: Mutex::default(),
    };
    match ajian_core::structure(&source, item) {
        Structure::Unknown => return None,
        Structure::Cut => return Some(Health::Partial),
        Structure::Whole => {}
    }
    let seen = source.seen.into_inner().unwrap_or_default();
    let mut buffer = Vec::new();
    let mut left = item.size;
    for extent in &item.extents {
        let len = extent.len.min(left);
        left = left.saturating_sub(len);
        for (mut at, end) in seen.missing(extent.offset, extent.offset.saturating_add(len)) {
            if item.state != State::Deleted {
                return None;
            }
            buffer.resize(PROBE, 0u8);
            while at < end {
                if !job.may_go_on() {
                    return None;
                }
                let want = usize::try_from(end.saturating_sub(at)).map_or(PROBE, |n| n.min(PROBE));
                let part = buffer.get_mut(..want)?;
                if input.source.read_exact_at(at, part).is_err() {
                    return Some(Health::Partial);
                }
                at = at.saturating_add(u64::try_from(want).ok()?);
            }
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
    spawn(job, session_path, deep, kinds, move |_| {
        let input = Input {
            source,
            device: None,
        };
        Ok((input, session))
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
fn open_device(scan: DeviceScan) -> impl FnOnce(&ScanJob) -> Opened + Send + 'static {
    move |job| {
        let not_read = |message: String, code| Failure {
            message,
            access: Some(code),
        };
        let opened = device::open(&scan.device, &scan.expected, scan.direct, &|| {
            job.stopping()
        })
        .map_err(|error| not_read(error.message, error.code))?;
        if job.stopping() {
            return Err(not_read("the scan was cancelled".to_owned(), "cancelled"));
        }
        device::refuse_same_drive(&opened, &scan.session)
            .map_err(|message| not_read(message, "failed"))?;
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
        let input = Input {
            source: Arc::clone(&opened) as Arc<dyn ReadAt>,
            device: Some(opened),
        };
        Ok((input, session))
    }
}

/// What a job reads.
struct Input {
    source: Arc<dyn ReadAt>,
    /// The source once more, when it is a drive that can be unplugged.
    device: Option<Arc<Device>>,
}

impl Input {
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

/// Starts `job`, which calls `open` and scans what it gives into
/// `session_path`, on a thread of its own. Returns its number.
fn spawn(
    job: Arc<ScanJob>,
    session_path: &Path,
    deep: bool,
    kinds: &[Kind],
    open: impl FnOnce(&ScanJob) -> Opened + Send + 'static,
) -> Result<u64> {
    let id = jobs::add(Job::Scan(Arc::clone(&job)));
    let kinds = kinds.to_vec();
    let session_path = session_path.to_path_buf();
    let spawned = thread::Builder::new()
        .name("ajian-scan".to_owned())
        .spawn(move || {
            // A panic must end the job, not leave it "running" for ever.
            let outcome = catch_unwind(AssertUnwindSafe(|| {
                let (input, session) = open(&job)?;
                run(&job, &input, session, deep, &kinds).map_err(Failure::from)
            }));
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
    let outcome = ajian_core::scan(
        input.source.as_ref(),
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
    if input.gone() {
        // What was found so far is stored; the session is not finished.
        return Err(DISCONNECTED.to_owned());
    }
    let summary = outcome.map_err(text)?;
    if input.device.is_none() {
        let unreadable = summary.deep.map_or(0, |deep| deep.bytes_unreadable);
        note_unreadable(job, &mut session, unreadable);
    }
    lock(&job.state).unsearched = summary.unsearched;
    let finished = !job.stopping();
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
        let open = || {
            let device = device::open(&path, &Expected::default(), true, &|| false);
            let device = Arc::new(device.ok().unwrap());
            Input {
                source: Arc::clone(&device) as Arc<dyn ReadAt>,
                device: Some(device),
            }
        };
        let item = |state| {
            FoundItem::new(
                size,
                vec![ajian_model::Extent::new(0, size)],
                ajian_model::Origin::Filesystem,
                state,
            )
        };
        let (deleted, existing) = (item(State::Deleted), item(State::Existing));
        let job = ScanJob::new(Stage::Filesystem, 0);
        assert_eq!(health(&job, &open(), &deleted), Some(Health::Intact));
        // Nobody read all of it, so nothing is claimed.
        assert_eq!(health(&job, &open(), &existing), None);

        let input = open();
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(2 << 20)
            .unwrap();
        let structure = ajian_core::structure(input.source.as_ref(), &deleted);
        assert_eq!(structure, Structure::Whole);
        assert_eq!(health(&job, &input, &deleted), Some(Health::Partial));
        assert!(input.device.unwrap().unreadable() > 0);
        // Told to stop, it does not go on reading.
        fs::write(&path, &video).unwrap();
        job.stop();
        assert_eq!(health(&job, &open(), &deleted), None);
        let _ = fs::remove_dir_all(&folder);
    }

    #[test]
    fn what_could_not_be_read_is_kept_with_the_session() {
        let folder = std::env::temp_dir().join(format!("ajian-lost-{}", std::process::id()));
        let (job, session) = paused(&folder);
        // The file system pass is done: the scan waits before its first
        // chunk of the deep scan.
        wait(&job, |state| state.stage == Stage::Deep);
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
        device::release(&session);
        let _ = fs::remove_dir_all(&folder);
    }
}
