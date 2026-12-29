//! What may never be erased.
//!
//! Rules are compared by identity (volume and file number), not by spelling,
//! so another path to the same folder does not get around them.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::report::Obstacle;
use crate::sys::{self, Id};

/// How far a rule reaches.
#[derive(Debug, Clone)]
pub(crate) enum Reach {
    /// The folder and everything in it.
    Tree(Obstacle),
    /// The folder itself; what is in it may be chosen.
    Itself(Obstacle),
    /// A folder of home folders: neither it nor its direct children.
    Homes,
}

#[derive(Debug, Default)]
pub(crate) struct Guard {
    rules: Vec<(Id, Reach)>,
    /// Folders that contain a protected one.
    enclosing: HashSet<Id>,
}

impl Guard {
    /// The rules of this computer, with `app_data` added.
    pub(crate) fn new(home: &Path, app_data: &[PathBuf]) -> Self {
        let mut guard = Self::default();
        for (path, reach) in sys::protected(home) {
            guard.add(&path, reach);
        }
        guard.add(home, Reach::Itself(Obstacle::HomeFolder));
        for path in app_data {
            guard.add_app(path);
        }
        if let Ok(program) = std::env::current_exe() {
            // On macOS the whole bundle, elsewhere the program file.
            let bundle = program
                .ancestors()
                .find(|path| path.extension().is_some_and(|ext| ext == "app"));
            guard.add_app(bundle.unwrap_or(&program));
        }
        guard
    }

    /// Protects `path`, and refuses every folder that contains it. A path
    /// that does not exist has nothing to protect.
    pub(crate) fn add(&mut self, path: &Path, reach: Reach) {
        let Ok(path) = fs::canonicalize(path) else {
            return;
        };
        let Ok(seen) = sys::look(&path) else {
            return;
        };
        self.rules.push((seen.id, reach));
        for above in path.ancestors().skip(1) {
            if let Ok(seen) = sys::look(above) {
                self.enclosing.insert(seen.id);
            }
        }
    }

    /// Protects Ajian's own things. A folder that contains them can still be
    /// chosen; they are left out of it.
    fn add_app(&mut self, path: &Path) {
        if let Ok(path) = fs::canonicalize(path)
            && let Ok(seen) = sys::look(&path)
        {
            self.rules.push((seen.id, Reach::Tree(Obstacle::AppData)));
        }
    }

    fn rule(&self, id: Id) -> Option<&Reach> {
        self.rules
            .iter()
            .find(|(protected, _)| *protected == id)
            .map(|(_, reach)| reach)
    }

    /// Whether a chosen item may be erased. `parent` is its folder, with
    /// every link resolved.
    pub(crate) fn chosen(&self, item: Id, parent: &Path) -> Result<(), Obstacle> {
        self.inside(item)?;
        if self.enclosing.contains(&item) {
            return Err(Obstacle::HoldsProtected);
        }
        // The nearest rule above decides.
        for (depth, above) in parent.ancestors().enumerate() {
            let id = sys::look(above)?.id;
            match self.rule(id) {
                None => {}
                Some(Reach::Tree(why)) => return Err(why.clone()),
                Some(Reach::Homes) if depth == 0 => return Err(Obstacle::HomeFolder),
                Some(Reach::Itself(_) | Reach::Homes) => return Ok(()),
            }
        }
        Ok(())
    }

    /// Whether an item met inside a chosen folder may be erased.
    pub(crate) fn inside(&self, item: Id) -> Result<(), Obstacle> {
        match self.rule(item) {
            None => Ok(()),
            Some(Reach::Tree(why) | Reach::Itself(why)) => Err(why.clone()),
            Some(Reach::Homes) => Err(Obstacle::SystemFolder),
        }
    }
}
