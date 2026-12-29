//! The first step: look, list, touch nothing.

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::{fmt, io};

use crate::guard::Guard;
use crate::report::{ItemKind, Obstacle, Remains};
use crate::sys::{self, Dir, Id, Kind, Stat};

/// How many folders deep the engine goes. Each level keeps a folder open.
const MAX_DEPTH: usize = 100;

/// How much one plan can hold, so that a huge folder is refused instead of
/// filling the memory, now or halfway through the erase.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Room {
    /// Items, erased or skipped.
    pub(crate) entries: usize,
    /// Bytes of their paths.
    pub(crate) path_bytes: usize,
}

impl Room {
    /// Around 400 MB of memory when full.
    const PLAN: Self = Self {
        entries: 500_000,
        path_bytes: 128 << 20,
    };

    /// Makes room for `entries` whose paths have `path_bytes` together.
    fn take(&mut self, entries: usize, path_bytes: usize) -> Result<(), Obstacle> {
        let left = |room: usize, used: usize| room.checked_sub(used).ok_or(Obstacle::TooMany);
        *self = Self {
            entries: left(self.entries, entries)?,
            path_bytes: left(self.path_bytes, path_bytes)?,
        };
        Ok(())
    }
}

/// Choices for a plan.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Where the app keeps its own data: sessions, settings, logs. These are
    /// never erased.
    pub app_data: Vec<PathBuf>,
}

/// One thing the plan would erase.
#[derive(Debug, Clone)]
pub struct Item {
    /// The real path, with links in the folders above resolved.
    pub path: Arc<Path>,
    /// What it is.
    pub kind: ItemKind,
    /// The size of its contents in bytes; zero for folders and links.
    pub size: u64,
    /// How deep below the chosen item it is.
    pub(crate) depth: usize,
    pub(crate) seen: Stat,
}

/// Something the plan leaves alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    /// Where it is.
    pub path: PathBuf,
    /// Why it is left alone.
    pub why: Obstacle,
}

/// A reason why old contents may survive, and how many planned files it
/// concerns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Warning {
    /// The reason.
    pub remains: Remains,
    /// How many files.
    pub files: u64,
}

/// A chosen item with everything in it, folders before their contents.
#[derive(Debug)]
pub(crate) struct Target {
    pub(crate) parent: PathBuf,
    pub(crate) parent_id: Id,
    pub(crate) items: Vec<Item>,
}

/// Exactly what an erase would do. Only [`plan`] makes one.
#[derive(Debug)]
pub struct Plan {
    pub(crate) targets: Vec<Target>,
    pub(crate) guard: Guard,
    skipped: Vec<Skipped>,
    doubts: BTreeMap<Remains, u64>,
}

impl Plan {
    /// Everything that would be erased, each folder before its contents.
    pub fn items(&self) -> impl Iterator<Item = &Item> {
        self.targets.iter().flat_map(|target| &target.items)
    }

    /// Everything that was found or chosen but would be left alone.
    #[must_use]
    pub fn skipped(&self) -> &[Skipped] {
        &self.skipped
    }

    /// Why old contents may survive this erase. More may turn up while
    /// erasing; the result of each file has the final word.
    pub fn warnings(&self) -> impl Iterator<Item = Warning> {
        self.doubts
            .iter()
            .map(|(&remains, &files)| Warning { remains, files })
    }

    /// The bytes of contents that would be overwritten.
    #[must_use]
    pub fn total_bytes(&self) -> u64 {
        self.items()
            .fold(0, |sum, item| sum.saturating_add(item.size))
    }

    /// What the user has to type to confirm: `LEBUR`, the number of items,
    /// and a short code made from the items, so that the phrase of another
    /// plan does not fit, bar a coincidence of one in 16 million.
    #[must_use]
    pub fn phrase(&self) -> String {
        // Guards against mix-ups, not against forgery: a `Plan` cannot be
        // made outside this crate.
        let mut code = DefaultHasher::new();
        for item in self.items() {
            let seen = &item.seen;
            item.path.hash(&mut code);
            match item.kind {
                // Dates of a folder change with its contents, listed anyway.
                ItemKind::Folder => (0u8, seen.id).hash(&mut code),
                ItemKind::File if seen.is_empty_file() => {
                    (1u8, seen.modified, seen.changed).hash(&mut code);
                }
                ItemKind::File | ItemKind::Link => {
                    let dates = (seen.modified, seen.changed);
                    (2u8, seen.id, seen.size, dates).hash(&mut code);
                }
            }
        }
        let code = code.finish() & 0xFF_FFFF;
        format!("LEBUR {} {code:06X}", self.items().count())
    }
}

/// Why no plan could be made at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanError {
    /// The home folder is unknown, so it cannot be protected.
    HomeUnknown,
    /// Something that must never be erased cannot be looked at, so it could
    /// not be recognised.
    Unprotected {
        /// What should be protected.
        path: PathBuf,
        /// What went wrong.
        kind: io::ErrorKind,
    },
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HomeUnknown => {
                f.write_str("the home folder is unknown, so it cannot be protected")
            }
            Self::Unprotected { path, kind } => {
                write!(f, "{path:?} cannot be protected: {kind}")
            }
        }
    }
}

impl std::error::Error for PlanError {}

/// Lists what erasing `paths` would do. Reads folders and file details only:
/// nothing is opened for writing and nothing changes.
///
/// A path that cannot or may not be erased is not an error; it is in
/// [`Plan::skipped`] with the reason.
pub fn plan<P: AsRef<Path>>(paths: &[P], options: &Options) -> Result<Plan, PlanError> {
    let home = std::env::home_dir()
        .filter(|home| !home.as_os_str().is_empty())
        .ok_or(PlanError::HomeUnknown)?;
    let guard = Guard::new(&home, &options.app_data)?;
    Ok(plan_with(paths, guard, Room::PLAN))
}

pub(crate) fn plan_with<P: AsRef<Path>>(paths: &[P], guard: Guard, mut room: Room) -> Plan {
    let mut plan = Plan {
        targets: Vec::new(),
        guard,
        skipped: Vec::new(),
        doubts: BTreeMap::new(),
    };
    let mut chosen = Vec::new();
    for path in paths {
        match sys::resolve(path.as_ref()) {
            Ok(found) => chosen.push(found),
            Err(why) => plan.skipped.push(Skipped {
                path: path.as_ref().to_path_buf(),
                why,
            }),
        }
    }
    // Shortest first, so a folder comes before what is in it.
    chosen.sort_by_cached_key(|(parent, name)| (parent.components().count(), parent.join(name)));
    chosen.dedup();
    let mut planned = HashSet::new();
    let mut tops = HashSet::new();
    for (parent, name) in chosen {
        let path = parent.join(&name);
        match plan.look_through(&tops, &planned, room, parent, &name) {
            Ok(None) => {}
            Ok(Some(found)) => {
                tops.extend(found.target.items.first().map(|top| Arc::clone(&top.path)));
                planned.extend(found.target.items.iter().filter_map(number));
                room = found.room;
                plan.targets.push(found.target);
                plan.skipped.extend(found.skipped);
                for (remains, files) in found.doubts {
                    let all = plan.doubts.entry(remains).or_default();
                    *all = all.saturating_add(files);
                }
            }
            Err(why) => plan.skipped.push(Skipped { path, why }),
        }
    }
    plan
}

/// The number a planned item can be recognised by.
fn number(item: &Item) -> Option<Id> {
    (!item.seen.is_empty_file()).then_some(item.seen.id)
}

/// Whether the path runs through a folder that a sync service is known to
/// use. A folder can be synchronised without this being true.
pub(crate) fn looks_synced(path: &Path) -> bool {
    path.components().any(|part| {
        let name = part.as_os_str().to_string_lossy().to_lowercase();
        ["mobile documents", "cloudstorage"].contains(&name.as_str())
            || [
                "onedrive",
                "dropbox",
                "google drive",
                "googledrive",
                "icloud",
                "nextcloud",
                "owncloud",
            ]
            .iter()
            .any(|service| name.starts_with(service))
    })
}

/// What a chosen item came to.
struct Found {
    target: Target,
    skipped: Vec<Skipped>,
    doubts: BTreeMap<Remains, u64>,
    /// What is left for the next one.
    room: Room,
}

impl Plan {
    /// Looks through one chosen item. `tops` are the items chosen before that
    /// are planned, `planned` everything in them. `None` when an item chosen before
    /// covers it, by the same or, except on Windows, another spelling.
    fn look_through(
        &self,
        tops: &HashSet<Arc<Path>>,
        planned: &HashSet<Id>,
        room: Room,
        parent: PathBuf,
        name: &OsStr,
    ) -> Result<Option<Found>, Obstacle> {
        let path = parent.join(name);
        if path.ancestors().any(|above| tops.contains(above)) {
            return Ok(None);
        }
        let (dir, above) = Dir::open(&parent)?;
        let folder = dir.stat()?;
        let seen = dir.look(name)?;
        if !seen.is_empty_file() && planned.contains(&seen.id) {
            // A cloned drive has the same numbers on Windows. Leaving out the
            // copy in silence would let the user believe that it was erased.
            return if cfg!(windows) {
                Err(Obstacle::SameNumber)
            } else {
                Ok(None)
            };
        }
        self.guard.chosen(seen.id, &above)?;
        if seen.kind == Kind::Link {
            return Err(Obstacle::ChosenLink);
        }
        if sys::is_system_entry(&parent, &seen) {
            return Err(Obstacle::SystemFolder);
        }
        let mut walk = Walk {
            guard: &self.guard,
            items: Vec::new(),
            skipped: Vec::new(),
            doubts: BTreeMap::new(),
            room,
        };
        walk.room.take(1, path.as_os_str().len())?;
        walk.item(&dir, &folder, name, path, seen, 0)?;
        Ok(Some(Found {
            target: Target {
                parent,
                parent_id: folder.id,
                items: walk.items,
            },
            skipped: walk.skipped,
            doubts: walk.doubts,
            room: walk.room,
        }))
    }
}

struct Walk<'a> {
    guard: &'a Guard,
    items: Vec<Item>,
    skipped: Vec<Skipped>,
    doubts: BTreeMap<Remains, u64>,
    room: Room,
}

impl Walk<'_> {
    /// Adds `name` in the open folder `dir`, and everything below it. The
    /// room for `name` itself has been taken already.
    fn item(
        &mut self,
        dir: &Dir,
        folder: &Stat,
        name: &OsStr,
        path: PathBuf,
        seen: Stat,
        depth: usize,
    ) -> Result<(), Obstacle> {
        self.guard.inside(seen.id)?;
        seen.check_volume(folder)?;
        if let Some(why) = &seen.blocked {
            return Err(why.clone());
        }
        if !dir.may_change() {
            return Err(Obstacle::ReadOnly);
        }
        let (kind, size) = match seen.kind {
            Kind::File => (ItemKind::File, seen.size),
            Kind::Folder => (ItemKind::Folder, 0),
            Kind::Link => (ItemKind::Link, 0),
            Kind::Mount => return Err(Obstacle::MountPoint),
            Kind::Special => return Err(Obstacle::NotAFile),
        };
        let children = match kind {
            ItemKind::File => {
                self.check_file(dir, name, &path, &seen)?;
                None
            }
            ItemKind::Link => None,
            ItemKind::Folder if depth >= MAX_DEPTH => return Err(Obstacle::TooDeep),
            ItemKind::Folder => {
                let child = dir.open_dir(name)?;
                let opened = child.stat()?;
                if opened.id != seen.id {
                    return Err(Obstacle::Changed);
                }
                let names = child.names(self.room.entries)?;
                // All of them at once: the lists of every folder on the way
                // down are in memory together.
                let above = path.as_os_str().len().saturating_add(1);
                let path_bytes = names.iter().fold(0usize, |sum, name| {
                    sum.saturating_add(above).saturating_add(name.len())
                });
                self.room.take(names.len(), path_bytes)?;
                Some((child, opened, names))
            }
        };
        self.items.push(Item {
            path: Arc::from(path.as_path()),
            kind,
            size,
            depth,
            seen,
        });
        let Some((child, opened, names)) = children else {
            return Ok(());
        };
        for name in names {
            let below = path.join(&name);
            let done = child.look(&name).and_then(|seen| {
                let depth = depth.saturating_add(1);
                self.item(&child, &opened, &name, below.clone(), seen, depth)
            });
            match done {
                Ok(()) => {}
                // Half a list would be a wrong list.
                Err(Obstacle::TooMany) => return Err(Obstacle::TooMany),
                Err(why) => {
                    self.skipped.push(Skipped { path: below, why });
                }
            }
        }
        Ok(())
    }

    fn check_file(
        &mut self,
        dir: &Dir,
        name: &OsStr,
        path: &Path,
        seen: &Stat,
    ) -> Result<(), Obstacle> {
        if seen.links > 1 {
            return Err(Obstacle::HardLinked { names: seen.links });
        }
        if !dir.may_write(name) {
            return Err(Obstacle::ReadOnly);
        }
        let mut doubts = dir.volume_doubts();
        if seen.compressed {
            doubts.insert(Remains::Compressed);
        }
        if seen.synced || looks_synced(path) {
            doubts.insert(Remains::SyncedFolder);
        }
        for remains in doubts {
            let files = self.doubts.entry(remains).or_default();
            *files = files.saturating_add(1);
        }
        Ok(())
    }
}
