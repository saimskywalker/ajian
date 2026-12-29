//! The first step: look, list, touch nothing.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::{fmt, fs};

use crate::guard::Guard;
use crate::report::{ItemKind, Obstacle, Remains};
use crate::sys::{self, Dir, Id, Kind, Stat};

/// How many folders deep the engine goes. Each level keeps a folder open.
const MAX_DEPTH: usize = 100;

/// Choices for a plan.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Where the app keeps its own data: sessions, settings, logs. These are
    /// never erased.
    pub app_data: Vec<PathBuf>,
    /// Also erase files that have other names (hard links). Overwriting
    /// destroys the contents under **every** name, also outside the chosen
    /// folders. Without this they are left alone and listed as skipped.
    pub overwrite_hard_links: bool,
}

/// One thing the plan would erase.
#[derive(Debug, Clone)]
pub struct Item {
    /// The real path, with links in the folders above resolved.
    pub path: PathBuf,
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

    /// What the user has to type to confirm: `LEBUR` and the number of items.
    #[must_use]
    pub fn phrase(&self) -> String {
        format!("LEBUR {}", self.items().count())
    }
}

/// Why no plan could be made at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanError {
    /// The home folder is unknown, so it cannot be protected.
    HomeUnknown,
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the home folder is unknown, so it cannot be protected")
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
    Ok(plan_with(
        paths,
        options,
        Guard::new(&home, &options.app_data),
    ))
}

pub(crate) fn plan_with<P: AsRef<Path>>(paths: &[P], options: &Options, guard: Guard) -> Plan {
    let mut plan = Plan {
        targets: Vec::new(),
        guard,
        skipped: Vec::new(),
        doubts: BTreeMap::new(),
    };
    let mut chosen = Vec::new();
    for path in paths {
        match resolve(path.as_ref()) {
            Ok(found) => chosen.push(found),
            Err(why) => plan.skipped.push(Skipped {
                path: path.as_ref().to_path_buf(),
                why,
            }),
        }
    }
    // Shortest first, so a folder comes before what is in it.
    chosen.sort_by_cached_key(|(parent, name)| parent.join(name));
    chosen.dedup();
    for (parent, name) in chosen {
        let path = parent.join(&name);
        // Already part of a chosen folder.
        if plan
            .targets
            .iter()
            .filter_map(|target| target.items.first())
            .any(|top| path.starts_with(&top.path))
        {
            continue;
        }
        if let Err(why) = plan.add_target(options, parent, &name) {
            plan.skipped.push(Skipped { path, why });
        }
    }
    plan
}

/// Splits a chosen path into its real folder and its name. The name itself is
/// not resolved: if it is a link, the plan must see that.
fn resolve(path: &Path) -> Result<(PathBuf, OsString), Obstacle> {
    let path = std::path::absolute(path)?;
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
        return Ok((fs::canonicalize(parent)?, name.to_owned()));
    }
    // `/`, `C:\`, or a path that ends in `..`.
    let real = fs::canonicalize(path)?;
    match (real.parent(), real.file_name()) {
        (Some(parent), Some(name)) => Ok((parent.to_owned(), name.to_owned())),
        _ => Err(Obstacle::FilesystemRoot),
    }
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

impl Plan {
    fn add_target(
        &mut self,
        options: &Options,
        parent: PathBuf,
        name: &OsStr,
    ) -> Result<(), Obstacle> {
        let dir = Dir::open(&parent)?;
        let folder = dir.stat()?;
        let seen = dir.look(name)?;
        self.guard.chosen(seen.id, &parent)?;
        if seen.kind == Kind::Link {
            return Err(Obstacle::ChosenLink);
        }
        if sys::is_system_entry(&parent, &seen) {
            return Err(Obstacle::SystemFolder);
        }
        let mut walk = Walk {
            options,
            guard: &self.guard,
            items: Vec::new(),
            skipped: &mut self.skipped,
            doubts: &mut self.doubts,
        };
        walk.item(&dir, &folder, &parent, name, 0)?;
        self.targets.push(Target {
            parent,
            parent_id: folder.id,
            items: walk.items,
        });
        Ok(())
    }
}

struct Walk<'a> {
    options: &'a Options,
    guard: &'a Guard,
    items: Vec<Item>,
    skipped: &'a mut Vec<Skipped>,
    doubts: &'a mut BTreeMap<Remains, u64>,
}

impl Walk<'_> {
    /// Adds `name` in the open folder `dir`, and everything below it.
    fn item(
        &mut self,
        dir: &Dir,
        folder: &Stat,
        folder_path: &Path,
        name: &OsStr,
        depth: usize,
    ) -> Result<(), Obstacle> {
        let seen = dir.look(name)?;
        self.guard.inside(seen.id)?;
        if !seen.same_volume(folder) {
            return Err(Obstacle::MountPoint);
        }
        if let Some(why) = &seen.blocked {
            return Err(why.clone());
        }
        if !dir.may_change() {
            return Err(Obstacle::ReadOnly);
        }
        let path = folder_path.join(name);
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
                let names = child.names()?;
                Some((child, opened, names))
            }
        };
        self.items.push(Item {
            path: path.clone(),
            kind,
            size,
            depth,
            seen,
        });
        if let Some((child, opened, names)) = children {
            for name in names {
                if let Err(why) = self.item(&child, &opened, &path, &name, depth.saturating_add(1))
                {
                    self.skipped.push(Skipped {
                        path: path.join(&name),
                        why,
                    });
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
        if seen.links > 1 && !self.options.overwrite_hard_links {
            return Err(Obstacle::HardLinked { names: seen.links });
        }
        if !dir.may_write(name) {
            return Err(Obstacle::ReadOnly);
        }
        let mut doubts = dir.volume_doubts();
        if seen.compressed {
            doubts.insert(Remains::Compressed);
        }
        if looks_synced(path) {
            doubts.insert(Remains::SyncedFolder);
        }
        for remains in doubts {
            let files = self.doubts.entry(remains).or_default();
            *files = files.saturating_add(1);
        }
        Ok(())
    }
}
