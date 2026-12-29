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
    /// Like `Open`, for the system's folder of home folders: its direct
    /// children are protected too.
    Homes,
    /// A folder that is known to hold one home folder: it and its direct
    /// children. Anything deeper is up to the folders above.
    HomeParent,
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
        // Homes can be kept elsewhere than in the usual folder. Not so when
        // the home is right below the root, whose children are not homes.
        if let Some((home, _)) = find(home)?
            && let Some(parent) = home.parent().filter(|path| path.parent().is_some())
        {
            guard.add(parent, Reach::HomeParent)?;
        }
        for path in app_data {
            guard.add_app(path)?;
        }
        let program = std::env::current_exe().map_err(|error| PlanError::Unprotected {
            path: PathBuf::from("Ajian"),
            kind: error.kind(),
        })?;
        guard.add_app(program_folder(&program).unwrap_or(&program))?;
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

    /// The rules for one folder. There can be several.
    fn rules(&self, id: Id) -> impl Iterator<Item = &Reach> {
        self.rules
            .iter()
            .filter(move |(protected, _)| *protected == id)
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
            // Of several rules for a folder, the one that protects most
            // counts, in whatever order they were added.
            let (mut homes, mut open) = (false, false);
            for reach in self.rules(*id) {
                match reach {
                    Reach::Tree(why) => return Err(why.clone()),
                    Reach::Itself(_) => {}
                    Reach::Open => open = true,
                    Reach::Homes => (homes, open) = (true, true),
                    Reach::HomeParent => homes = true,
                }
            }
            if homes && distance == 0 {
                return Err(Obstacle::HomeFolder);
            }
            if open {
                return Ok(());
            }
        }
        Ok(())
    }

    /// Whether an item met inside a chosen folder may be erased.
    pub(crate) fn inside(&self, item: Id) -> Result<(), Obstacle> {
        match self.rules(item).next() {
            None => Ok(()),
            Some(Reach::Tree(why) | Reach::Itself(why)) => Err(why.clone()),
            Some(Reach::Open | Reach::Homes | Reach::HomeParent) => Err(Obstacle::SystemFolder),
        }
    }
}

/// The folder that is all Ajian's: the bundle on macOS, elsewhere the
/// program's folder when Ajian's own library is with it. A program file on its
/// own can lie among the user's files, in Downloads for example.
pub(crate) fn program_folder(program: &Path) -> Option<&Path> {
    let bundle = program
        .ancestors()
        .find(|path| path.extension().is_some_and(|ext| ext == "app"));
    bundle.or_else(|| {
        program.parent().filter(|folder| {
            ["ajian_ffi.dll", "lib/libajian_ffi.so"]
                .iter()
                // When in doubt, protect.
                .any(|library| folder.join(library).try_exists().unwrap_or(true))
        })
    })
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
