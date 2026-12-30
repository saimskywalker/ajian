//! The JSON that crosses the library's boundary.

use std::path::PathBuf;

use ajian_model::{Kind, Origin, Provenance, Sourced, State};
use ajian_session::{Health, KINDS, StoredItem, Tally};
use serde::{Deserialize, Serialize};

use crate::erase_wire::Part;
use crate::query::Query;

fn partial_mark() -> String {
    "partial".to_owned()
}

/// One request, named by its `method`.
#[derive(Debug, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub(crate) enum Request {
    /// The size and name of an image file.
    OpenImage {
        path: PathBuf,
    },
    /// Starts a scan of `image` into the new session file `session`.
    ScanStart {
        image: PathBuf,
        session: PathBuf,
        #[serde(default = "yes")]
        deep: bool,
        /// The kinds to keep; empty keeps every kind.
        #[serde(default)]
        kinds: Vec<KindName>,
    },
    /// Starts a scan of the drive `device` (such as `/dev/rdisk4`) into the
    /// new session file `session`. The drive is opened on the job's thread,
    /// after the system's administrator prompt.
    ScanDevice {
        device: PathBuf,
        /// The drive's name for people, kept in the session.
        name: String,
        /// The size the user was shown. A drive of another size is not the
        /// one they chose, and is refused.
        #[serde(default)]
        size: Option<u64>,
        /// The number the system's registry gave the drive's medium. Another
        /// drive has another one, even with the same name and size.
        #[serde(default)]
        registry_id: Option<u64>,
        /// What kind of drive it is, for the texts about its session.
        #[serde(default)]
        kind: Option<DriveKind>,
        session: PathBuf,
        #[serde(default = "yes")]
        deep: bool,
        #[serde(default)]
        kinds: Vec<KindName>,
        /// Opens the device as this user, without the prompt. Only for
        /// tests, with a device the user may read anyway (an attached disk
        /// image).
        #[serde(default)]
        direct: bool,
    },
    /// The external drives that are connected now (Windows). Asks the
    /// drives nothing that needs administrator rights.
    Drives,
    ScanPoll {
        job: u64,
    },
    ScanPause {
        job: u64,
    },
    ScanResume {
        job: u64,
    },
    ScanStop {
        job: u64,
    },
    /// Ends a scan as if it had never been started: its session file is
    /// removed and its drive let go of.
    ScanCancel {
        job: u64,
    },
    /// The same for a scan that is over already.
    SessionDiscard {
        session: PathBuf,
    },
    /// What a session file scanned and how much it holds.
    SessionInfo {
        session: PathBuf,
    },
    /// Whether the drives of these sessions are open and still give data.
    DeviceStatus {
        sessions: Vec<PathBuf>,
    },
    /// Lets go of the drive of a session, for every session that reads it.
    /// Previews and restores then need the drive scanned again.
    DeviceClose {
        session: PathBuf,
    },
    Page {
        session: PathBuf,
        #[serde(default)]
        query: Query,
        offset: u64,
        limit: u32,
    },
    Count {
        session: PathBuf,
        #[serde(default)]
        query: Query,
    },
    Folders {
        session: PathBuf,
    },
    Totals {
        session: PathBuf,
    },
    Days {
        session: PathBuf,
    },
    Item {
        session: PathBuf,
        id: i64,
    },
    /// The items with these numbers, in this order; unknown ones are left
    /// out.
    Items {
        session: PathBuf,
        ids: Vec<i64>,
    },
    /// Starts restoring the items `ids` of `session` into the folder `dest`.
    /// A session of an image file names the image; one of a drive reads
    /// the drive it keeps open.
    RestoreStart {
        #[serde(default)]
        image: Option<PathBuf>,
        session: PathBuf,
        ids: Vec<i64>,
        dest: PathBuf,
        /// A new folder to make inside `dest` for this restore.
        folder: String,
        /// What stands in brackets in the name of a file that could not be
        /// read completely, in the user's language.
        #[serde(default = "partial_mark")]
        partial_mark: String,
    },
    RestorePoll {
        job: u64,
    },
    RestoreCancel {
        job: u64,
    },
    /// Lists what erasing `paths` would do. Changes nothing. The plan stays
    /// in the job, and [`Request::EraseStart`] can only act on that one.
    ErasePlan {
        paths: Vec<PathBuf>,
        /// The app's own folders, which are never erased.
        app_data: Vec<PathBuf>,
    },
    /// How paths are written for people to read.
    ErasePaths {
        paths: Vec<PathBuf>,
    },
    ErasePoll {
        job: u64,
    },
    /// Rows of the plan, of what it leaves alone, or of the result.
    ErasePage {
        job: u64,
        part: Part,
        offset: usize,
        limit: usize,
    },
    /// Erases what the job's plan lists, once, if `confirmation` is the
    /// plan's phrase.
    EraseStart {
        job: u64,
        confirmation: String,
    },
    EraseStop {
        job: u64,
    },
    /// Starts repairing the video `broken` into the new file `output`, which
    /// must not exist. `reference` is a healthy video of the same camera.
    /// Both are only read.
    RepairStart {
        broken: PathBuf,
        #[serde(default)]
        reference: Option<PathBuf>,
        output: PathBuf,
    },
    RepairPoll {
        job: u64,
    },
    RepairStop {
        job: u64,
    },
    /// Forgets a job. A job that still runs is told to stop.
    JobClose {
        job: u64,
    },
}

const fn yes() -> bool {
    true
}

/// The request for the bytes of a picture.
#[derive(Debug, Deserialize)]
pub(crate) struct PreviewRequest {
    /// The image file of a session of one; a session of a drive reads the
    /// drive it keeps open.
    #[serde(default)]
    pub(crate) image: Option<PathBuf>,
    pub(crate) session: PathBuf,
    pub(crate) id: i64,
    pub(crate) max_bytes: u64,
}

/// A kind as the app names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum KindName {
    Photo,
    Video,
    Document,
    Audio,
    Archive,
    Other,
}

impl From<KindName> for Kind {
    fn from(name: KindName) -> Self {
        match name {
            KindName::Photo => Self::Photo,
            KindName::Video => Self::Video,
            KindName::Document => Self::Document,
            KindName::Audio => Self::Audio,
            KindName::Archive => Self::Archive,
            KindName::Other => Self::Other,
        }
    }
}

/// What kind of drive a session scanned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DriveKind {
    SdCard,
    UsbStick,
    External,
}

impl DriveKind {
    /// The number a session file keeps for it.
    pub(crate) const fn number(self) -> u64 {
        match self {
            Self::SdCard => 1,
            Self::UsbStick => 2,
            Self::External => 3,
        }
    }

    pub(crate) fn from_number(number: u64) -> Option<Self> {
        [Self::SdCard, Self::UsbStick, Self::External]
            .into_iter()
            .find(|kind| kind.number() == number)
    }
}

/// An external drive that is connected now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Drive {
    /// What a scan of it is asked with, such as `\\.\PhysicalDrive1`.
    pub(crate) device: String,
    /// The maker's name; empty when the drive has none.
    pub(crate) name: String,
    pub(crate) size: u64,
    pub(crate) kind: DriveKind,
    /// `false` for a spinning disk, `None` when it does not say.
    pub(crate) solid_state: Option<bool>,
    /// The filesystem and the name of its first volume.
    pub(crate) filesystem: Option<String>,
    pub(crate) volume: Option<String>,
    /// The letters and folders its volumes are reached by.
    pub(crate) mounts: Vec<String>,
    pub(crate) registry_id: u64,
}

/// A state as the app names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StateName {
    Deleted,
    Existing,
}

impl From<StateName> for State {
    fn from(name: StateName) -> Self {
        match name {
            StateName::Deleted => Self::Deleted,
            StateName::Existing => Self::Existing,
        }
    }
}

const fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Photo => "photo",
        Kind::Video => "video",
        Kind::Document => "document",
        Kind::Audio => "audio",
        Kind::Archive => "archive",
        Kind::Other => "other",
    }
}

const fn provenance_name(from: Provenance) -> &'static str {
    match from {
        Provenance::Filesystem => "filesystem",
        Provenance::Journal => "journal",
        Provenance::RecycleBin => "recycle_bin",
        Provenance::Content => "content",
        Provenance::Derived => "derived",
    }
}

const fn health_name(health: Health) -> &'static str {
    match health {
        Health::Unknown => "unknown",
        Health::Intact => "intact",
        Health::Partial => "partial",
        Health::Damaged => "damaged",
    }
}

/// The answer to a request that starts a job.
#[derive(Debug, Serialize)]
pub(crate) struct Started {
    pub(crate) job: u64,
}

#[derive(Debug, Serialize)]
pub(crate) struct DeviceStatus {
    /// One answer per session, in the order they were named; `None` when
    /// the drive did not say in time.
    pub(crate) open: Vec<Option<bool>>,
}

#[derive(Debug, Serialize)]
pub(crate) struct Image {
    pub(crate) name: String,
    pub(crate) size: u64,
}

/// A number per kind.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub(crate) struct KindCounts {
    pub(crate) photo: u64,
    pub(crate) video: u64,
    pub(crate) document: u64,
    pub(crate) audio: u64,
    pub(crate) archive: u64,
    pub(crate) other: u64,
}

impl KindCounts {
    pub(crate) fn add(&mut self, kind: Kind, count: u64) {
        let slot = match kind {
            Kind::Photo => &mut self.photo,
            Kind::Video => &mut self.video,
            Kind::Document => &mut self.document,
            Kind::Audio => &mut self.audio,
            Kind::Archive => &mut self.archive,
            Kind::Other => &mut self.other,
        };
        *slot = slot.saturating_add(count);
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct SessionInfo {
    pub(crate) name: String,
    pub(crate) size: u64,
    /// The path of the image the session scanned; for a drive, its source
    /// identifier.
    pub(crate) image: String,
    /// The device node of the drive the session scanned, if it scanned one.
    pub(crate) device: Option<String>,
    /// What kind of drive that was, if the app said so.
    pub(crate) drive_kind: Option<DriveKind>,
    /// Whether that drive is open in this run of the app and still gives
    /// data; previews and restores need it. `None` when it does not say in
    /// time.
    pub(crate) device_open: Option<bool>,
    pub(crate) started: i64,
    /// When the scan ended, or `None` when the session does not say.
    pub(crate) ended: Option<i64>,
    pub(crate) items: u64,
    pub(crate) found: KindCounts,
    /// Whether the scan ran to its end.
    pub(crate) finished: bool,
    /// Whether there was a deep scan.
    pub(crate) deep: bool,
    /// Bytes nobody looked at: no known filesystem describes them, and there
    /// was no deep scan.
    pub(crate) unsearched: u64,
    /// Bytes that could not be read during the scan.
    pub(crate) unreadable: u64,
}

#[derive(Debug, Serialize)]
pub(crate) struct WithSource<T> {
    value: T,
    from: &'static str,
    /// For a time: how many minutes its clock was ahead of UTC, when the
    /// file records that.
    #[serde(skip_serializing_if = "Option::is_none")]
    offset: Option<i16>,
}

fn with_source<T>(sourced: Option<Sourced<T>>) -> Option<WithSource<T>> {
    sourced.map(|sourced| WithSource {
        value: sourced.value,
        from: provenance_name(sourced.from),
        offset: None,
    })
}

fn time(sourced: Option<Sourced<i64>>, offset: Option<i16>) -> Option<WithSource<i64>> {
    with_source(sourced).map(|time| WithSource { offset, ..time })
}

/// A found item. Times are seconds since 1970-01-01 UTC.
#[derive(Debug, Serialize)]
pub(crate) struct Item {
    id: i64,
    name: Option<WithSource<String>>,
    folder: Option<WithSource<String>>,
    size: u64,
    kind: &'static str,
    state: &'static str,
    origin: &'static str,
    format: Option<String>,
    modified: Option<WithSource<i64>>,
    created: Option<WithSource<i64>>,
    deleted_at: Option<WithSource<i64>>,
    device: Option<WithSource<String>>,
    extents_certain: bool,
    /// What the session says about the contents. Nothing checks them yet,
    /// so this is "unknown" for every item a scan stores.
    health: &'static str,
    /// In how many pieces the file lies on the source.
    fragments: usize,
}

impl From<StoredItem> for Item {
    fn from(stored: StoredItem) -> Self {
        let item = stored.item;
        Self {
            id: stored.id.0,
            name: with_source(item.name),
            folder: with_source(item.folder),
            size: item.size,
            kind: kind_name(item.kind),
            state: match item.state {
                State::Deleted => "deleted",
                State::Existing => "existing",
            },
            origin: match item.origin {
                Origin::Filesystem => "filesystem",
                Origin::Carved => "carved",
            },
            format: item.format,
            modified: time(item.modified, item.modified_offset),
            created: time(item.created, item.created_offset),
            deleted_at: with_source(item.deleted_at),
            device: with_source(item.device),
            extents_certain: item.extents_certain,
            health: health_name(stored.health),
            fragments: item.extents.len(),
        }
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct Page {
    pub(crate) items: Vec<Item>,
    /// How many items match the query in all.
    pub(crate) total: u64,
}

#[derive(Debug, Serialize)]
pub(crate) struct Counts {
    pub(crate) total: u64,
    pub(crate) bytes: u64,
    /// Items per kind that match the query without its kinds.
    pub(crate) by_kind: KindCounts,
}

#[derive(Debug, Serialize)]
pub(crate) struct Folder {
    pub(crate) path: String,
    /// Items directly in this folder.
    pub(crate) count: u64,
}

#[derive(Debug, Serialize)]
pub(crate) struct Folders {
    pub(crate) folders: Vec<Folder>,
    /// Every item of the session, with or without a folder.
    pub(crate) total: u64,
}

#[derive(Debug, Serialize)]
pub(crate) struct Day {
    /// The start of the day, in seconds since 1970-01-01 UTC.
    pub(crate) day: i64,
    pub(crate) count: u64,
}

#[derive(Debug, Serialize)]
struct WireTally {
    count: u64,
    bytes: u64,
}

impl From<Tally> for WireTally {
    fn from(tally: Tally) -> Self {
        Self {
            count: tally.count,
            bytes: tally.bytes,
        }
    }
}

#[derive(Debug, Serialize)]
struct Named {
    name: &'static str,
    #[serde(flatten)]
    tally: WireTally,
}

#[derive(Debug, Serialize)]
pub(crate) struct Totals {
    all: WireTally,
    by_kind: Vec<Named>,
    by_health: Vec<Named>,
}

impl From<&ajian_session::Totals> for Totals {
    fn from(totals: &ajian_session::Totals) -> Self {
        Self {
            all: totals.all.into(),
            by_kind: KINDS
                .iter()
                .map(|kind| Named {
                    name: kind_name(*kind),
                    tally: totals.kind(*kind).into(),
                })
                .collect(),
            by_health: Health::ALL
                .iter()
                .map(|health| Named {
                    name: health_name(*health),
                    tally: totals.health(*health).into(),
                })
                .collect(),
        }
    }
}
