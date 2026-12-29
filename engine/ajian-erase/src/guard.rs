//! What may never be erased.
//!
//! Rules are compared by identity (volume and file number), not by spelling,
//! so another path to the same folder does not get around them.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::{fs, io};

use crate::plan::PlanError;
use crate::report::Obstacle;
use crate::sys::{self, Id};

/// How far a rule reaches.
#[derive(Debug, Clone)]
pub(crate) enum Reach {
    /// The folder and everything in it.
    Tree(Obstacle),
    /// The folder itself. What is in it is up to the folders above.
    Itself(Obstacle),
    /// The folder itself. What is in it may be chosen, also when a folder
    /// above is protected.
    #[cfg_attr(windows, allow(dead_code))]
    Open,
    /// Like `Open`, for a folder of home folders: its direct children are
    /// protected too.
    Homes,
}

#[derive(Debug, Default)]
pub(crate) struct Guard {
    rules: Vec<(Id, Reach)>,
    /// Folders that contain a protected one.
    enclosing: HashSet<Id>,
}

impl Guard {
    /// The rules of this computer, with `app_data` added. Fails when a folder
    /// that exists cannot be protected.
    pub(crate) fn new(home: &Path, app_data: &[PathBuf]) -> Result<Self, PlanError> {
        let mut guard = Self::default();
        for (path, reach) in sys::protected(home) {
            guard.add(&path, reach)?;
        }
        if !guard.add(home, Reach::Itself(Obstacle::HomeFolder))? {
            return Err(PlanError::HomeUnknown);
        }
        for path in app_data {
            guard.add_app(path)?;
        }
        let program = std::env::current_exe().map_err(|error| PlanError::Unprotected {
            path: PathBuf::from("Ajian"),
            kind: error.kind(),
        })?;
        // On macOS the whole bundle; elsewhere the program's folder, where
        // its libraries and data are.
        let bundle = program
            .ancestors()
            .find(|path| path.extension().is_some_and(|ext| ext == "app"));
        guard.add_app(bundle.or(program.parent()).unwrap_or(&program))?;
        guard.add_app(&program)?;
        Ok(guard)
    }

    /// Protects `path`, and refuses every folder that contains it. False when
    /// there is no such path, and so nothing to protect.
    pub(crate) fn add(&mut self, path: &Path, reach: Reach) -> Result<bool, PlanError> {
        let Some((path, id)) = find(path)? else {
            return Ok(false);
        };
        self.rules.push((id, reach));
        for above in path.ancestors().skip(1) {
            let seen = sys::look(above).map_err(|error| unprotected(above, &error))?;
            self.enclosing.insert(seen.id);
        }
        Ok(true)
    }

    /// Protects Ajian's own things. A folder that contains them can still be
    /// chosen; they are left out of it.
    fn add_app(&mut self, path: &Path) -> Result<(), PlanError> {
        if let Some((_, id)) = find(path)? {
            self.rules.push((id, Reach::Tree(Obstacle::AppData)));
        }
        Ok(())
    }

    /// The first rule for a folder counts; system folders are added first.
    fn rule(&self, id: Id) -> Option<&Reach> {
        self.rules
            .iter()
            .find(|(protected, _)| *protected == id)
            .map(|(_, reach)| reach)
    }

    /// Whether a chosen item may be erased. `above` are the folders it is in,
    /// as they were really opened: the nearest first, the root last.
    pub(crate) fn chosen(&self, item: Id, above: &[Id]) -> Result<(), Obstacle> {
        self.inside(item)?;
        if self.enclosing.contains(&item) {
            return Err(Obstacle::HoldsProtected);
        }
        for (distance, id) in above.iter().enumerate() {
            match self.rule(*id) {
                None | Some(Reach::Itself(_)) => {}
                Some(Reach::Tree(why)) => return Err(why.clone()),
                Some(Reach::Homes) if distance == 0 => return Err(Obstacle::HomeFolder),
                Some(Reach::Open | Reach::Homes) => return Ok(()),
            }
        }
        Ok(())
    }

    /// Whether an item met inside a chosen folder may be erased.
    pub(crate) fn inside(&self, item: Id) -> Result<(), Obstacle> {
        match self.rule(item) {
            None => Ok(()),
            Some(Reach::Tree(why) | Reach::Itself(why)) => Err(why.clone()),
            Some(Reach::Open | Reach::Homes) => Err(Obstacle::SystemFolder),
        }
    }
}

fn unprotected(path: &Path, error: &io::Error) -> PlanError {
    PlanError::Unprotected {
        path: path.to_path_buf(),
        kind: error.kind(),
    }
}

/// The real path of a folder to protect, and what it is. `None` when it does
/// not exist; any other failure is an error, because the folder may be there.
fn find(path: &Path) -> Result<Option<(PathBuf, Id)>, PlanError> {
    // An empty path would also be "not found".
    let path = std::path::absolute(path).map_err(|error| unprotected(path, &error))?;
    let found = fs::canonicalize(&path).and_then(|real| {
        let id = sys::look(&real)?.id;
        Ok((real, id))
    });
    match found {
        Ok(found) => Ok(Some(found)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(unprotected(&path, &error)),
    }
}
