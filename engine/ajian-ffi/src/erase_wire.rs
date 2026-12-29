//! The JSON of a plan and of an erase. The engine's words are passed on one
//! by one, none left out and none made milder.

use std::collections::BTreeMap;
use std::path::Path;

use ajian_erase::{
    Erased, Item, ItemKind, Obstacle, Outcome, Plan, PlanError, Remains, Report, Skipped,
};
use serde::{Deserialize, Serialize};

/// Which list a page is from.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Part {
    /// What the plan would erase.
    Planned,
    /// What the plan leaves alone.
    Skipped,
    /// Every planned item and what happened to it.
    Result,
    /// Of the result, only what is still there.
    Kept,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    #[default]
    Planning,
    /// Waiting for the confirmation. Nothing was touched.
    Planned,
    Erasing,
    Done,
    Failed,
}

/// The state of a plan and its erase, as the app polls it.
#[derive(Debug, Clone, Default, Serialize)]
pub(crate) struct EraseState {
    pub(crate) phase: Phase,
    pub(crate) plan: Option<PlanSummary>,
    /// The confirmation did not fit the plan. Nothing was touched.
    pub(crate) refused: bool,
    pub(crate) items_done: u64,
    pub(crate) bytes_done: u64,
    /// Told to stop, and not there yet.
    pub(crate) stopping: bool,
    pub(crate) result: Option<ResultSummary>,
    pub(crate) failure: Option<Failure>,
}

/// Why a job as a whole could not go on.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Failure {
    code: &'static str,
    path: Option<String>,
    detail: Option<String>,
}

impl Failure {
    const fn new(code: &'static str) -> Self {
        Self {
            code,
            path: None,
            detail: None,
        }
    }

    /// The engine failed before anything was touched.
    pub(crate) const fn planning() -> Self {
        Self::new("planning")
    }

    /// The engine failed while erasing: some items may be gone or damaged,
    /// and there is no report.
    pub(crate) const fn erasing() -> Self {
        Self::new("erasing")
    }
}

impl From<PlanError> for Failure {
    fn from(error: PlanError) -> Self {
        match error {
            PlanError::HomeUnknown => Self::new("home_unknown"),
            PlanError::Unprotected { path, kind } => Self {
                code: "unprotected",
                path: Some(shown(&path)),
                detail: Some(kind.to_string()),
            },
        }
    }
}

/// A reason why old contents may survive, and how many files it concerns.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Doubt {
    remains: &'static str,
    files: u64,
}

/// What a plan comes to.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct PlanSummary {
    /// Items that would be erased: files, folders and links.
    items: usize,
    files: usize,
    folders: usize,
    links: usize,
    bytes: u64,
    skipped: usize,
    warnings: Vec<Doubt>,
    /// What the person has to type.
    phrase: String,
}

impl PlanSummary {
    pub(crate) fn of(plan: &Plan) -> Self {
        let count = |kind| plan.items().filter(|item| item.kind == kind).count();
        Self {
            items: plan.items().count(),
            files: count(ItemKind::File),
            folders: count(ItemKind::Folder),
            links: count(ItemKind::Link),
            bytes: plan.total_bytes(),
            skipped: plan.skipped().len(),
            warnings: plan
                .warnings()
                .map(|warning| Doubt {
                    remains: remains_name(warning.remains),
                    files: warning.files,
                })
                .collect(),
            phrase: plan.phrase(),
        }
    }
}

/// What an erase came to. Every planned item is in exactly one of the counts
/// from `overwritten` to `kept`.
#[derive(Debug, Clone, Default, Serialize)]
pub(crate) struct ResultSummary {
    overwritten: u64,
    may_remain: u64,
    /// Files that were deleted without being overwritten.
    deleted_only: u64,
    folders_removed: u64,
    links_removed: u64,
    /// Still there.
    kept: u64,
    /// Of those still there, the ones whose contents are lost.
    contents_lost: u64,
    /// Whether anything is still there because the erase was stopped.
    stopped: bool,
    doubts: Vec<Doubt>,
}

impl ResultSummary {
    pub(crate) fn of(report: &Report) -> Self {
        let mut sum = Self::default();
        let mut doubts: BTreeMap<Remains, u64> = BTreeMap::new();
        for item in &report.items {
            let (slot, remains) = match &item.outcome {
                Outcome::Overwritten => (&mut sum.overwritten, None),
                Outcome::MayRemain(remains) => (&mut sum.may_remain, Some(remains)),
                Outcome::DeletedOnly(remains) if item.kind == ItemKind::Link => {
                    (&mut sum.links_removed, Some(remains))
                }
                Outcome::DeletedOnly(remains) => (&mut sum.deleted_only, Some(remains)),
                Outcome::FolderRemoved => (&mut sum.folders_removed, None),
                Outcome::Kept {
                    why, contents_lost, ..
                } => {
                    sum.stopped |= *why == Obstacle::Stopped;
                    let lost = u64::from(*contents_lost);
                    sum.contents_lost = sum.contents_lost.saturating_add(lost);
                    (&mut sum.kept, None)
                }
            };
            *slot = slot.saturating_add(1);
            for remains in remains.into_iter().flatten() {
                let files = doubts.entry(*remains).or_default();
                *files = files.saturating_add(1);
            }
        }
        sum.doubts = doubts
            .into_iter()
            .map(|(remains, files)| Doubt {
                remains: remains_name(remains),
                files,
            })
            .collect();
        sum
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct Page {
    pub(crate) items: Vec<Entry>,
}

/// One row of a list.
#[derive(Debug, Serialize)]
pub(crate) struct Entry {
    path: String,
    /// `None` for something left out of the plan: nobody looked further.
    kind: Option<&'static str>,
    size: u64,
    /// What happened; `None` in the lists of a plan.
    outcome: Option<&'static str>,
    why: Option<Reason>,
    remains: Vec<&'static str>,
    contents_lost: bool,
    /// The name it is left under, when it could not get its own back.
    left_as: Option<String>,
}

impl Entry {
    fn new(path: &Path, kind: Option<ItemKind>, size: u64) -> Self {
        Self {
            path: shown(path),
            kind: kind.map(kind_name),
            size,
            outcome: None,
            why: None,
            remains: Vec::new(),
            contents_lost: false,
            left_as: None,
        }
    }

    pub(crate) fn planned(item: &Item) -> Self {
        Self::new(&item.path, Some(item.kind), item.size)
    }

    pub(crate) fn skipped(skipped: &Skipped) -> Self {
        Self {
            why: Some(Reason::from(&skipped.why)),
            ..Self::new(&skipped.path, None, 0)
        }
    }

    pub(crate) fn erased(item: &Erased) -> Self {
        let mut entry = Self::new(&item.path, Some(item.kind), item.size);
        let names = |list: &[Remains]| list.iter().copied().map(remains_name).collect();
        entry.outcome = Some(match &item.outcome {
            Outcome::Overwritten => "overwritten",
            Outcome::MayRemain(remains) => {
                entry.remains = names(remains);
                "may_remain"
            }
            Outcome::DeletedOnly(remains) => {
                entry.remains = names(remains);
                "deleted_only"
            }
            Outcome::FolderRemoved => "folder_removed",
            Outcome::Kept {
                why,
                contents_lost,
                left_as,
            } => {
                entry.why = Some(Reason::from(why));
                entry.contents_lost = *contents_lost;
                entry.left_as = left_as.as_deref().map(shown);
                "kept"
            }
        });
        entry
    }
}

/// Why something is not erased.
#[derive(Debug, Serialize)]
struct Reason {
    code: &'static str,
    /// How many names the contents have, for `hard_linked`.
    names: Option<u64>,
    /// The system's own words, for `io`.
    detail: Option<String>,
}

impl From<&Obstacle> for Reason {
    fn from(why: &Obstacle) -> Self {
        let (mut names, mut detail) = (None, None);
        let code = match why {
            Obstacle::FilesystemRoot => "filesystem_root",
            Obstacle::MountPoint => "mount_point",
            Obstacle::HomeFolder => "home_folder",
            Obstacle::SystemFolder => "system_folder",
            Obstacle::AppData => "app_data",
            Obstacle::HoldsProtected => "holds_protected",
            Obstacle::ChosenLink => "chosen_link",
            Obstacle::NotAFile => "not_a_file",
            Obstacle::HardLinked { names: count } => {
                names = Some(*count);
                "hard_linked"
            }
            Obstacle::MountUnknown => "mount_unknown",
            Obstacle::SameNumber => "same_number",
            Obstacle::TooMany => "too_many",
            Obstacle::CloudOnly => "cloud_only",
            Obstacle::ReadOnly => "read_only",
            Obstacle::Locked => "locked",
            Obstacle::InUse => "in_use",
            Obstacle::TooDeep => "too_deep",
            Obstacle::Missing => "missing",
            Obstacle::Changed => "changed",
            Obstacle::FolderNotEmpty => "folder_not_empty",
            Obstacle::Stopped => "stopped",
            Obstacle::Io { message, .. } => {
                detail = Some(message.clone());
                "io"
            }
            // A reason newer than this list still reaches the person.
            other => {
                detail = Some(format!("{other:?}"));
                "other"
            }
        };
        Self {
            code,
            names,
            detail,
        }
    }
}

const fn kind_name(kind: ItemKind) -> &'static str {
    match kind {
        ItemKind::File => "file",
        ItemKind::Folder => "folder",
        ItemKind::Link => "link",
    }
}

const fn remains_name(remains: Remains) -> &'static str {
    match remains {
        Remains::DriveMayKeepOldBlocks => "drive_may_keep_old_blocks",
        Remains::CopyOnWrite => "copy_on_write",
        Remains::SharedBlocks => "shared_blocks",
        Remains::Snapshots => "snapshots",
        Remains::Journal => "journal",
        Remains::NetworkDrive => "network_drive",
        Remains::UnknownFilesystem => "unknown_filesystem",
        Remains::SyncedFolder => "synced_folder",
        Remains::Compressed => "compressed",
        Remains::Sparse => "sparse",
        Remains::ExtraData => "extra_data",
        Remains::BlockTail => "block_tail",
        Remains::NotFlushed => "not_flushed",
        _ => "other",
    }
}

/// A path for people. A file name can hold control characters or turn the
/// direction of the text, to look like another file.
fn shown(path: &Path) -> String {
    let mut text = String::new();
    for c in path.to_string_lossy().chars() {
        let turns = matches!(
            c,
            '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
        );
        if c.is_control() || turns {
            text.extend(c.escape_unicode());
        } else {
            text.push(c);
        }
    }
    text
}
