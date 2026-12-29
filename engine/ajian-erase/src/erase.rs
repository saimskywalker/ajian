//! The second step: act on a plan, and only on it.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fmt;
use std::fs::File;
use std::hash::{BuildHasher, RandomState};
use std::io::{self, Seek, SeekFrom, Write};
use std::ops::{ControlFlow, Range};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::plan::{Item, Plan, Target, looks_synced};
use crate::report::{ItemKind, Obstacle, Outcome, Remains};
use crate::sys::{self, Dir, NotDiscarded};

/// How much is written at a time.
const CHUNK: usize = 1 << 20;

/// What happened to one planned item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Erased {
    /// Where it was.
    pub path: Arc<Path>,
    /// What it was.
    pub kind: ItemKind,
    /// The size of its contents.
    pub size: u64,
    /// What happened.
    pub outcome: Outcome,
}

/// The result of an erase: one entry for every planned item, in the order
/// they were finished (contents before their folder).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// The items.
    pub items: Vec<Erased>,
}

/// How far an erase is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Progress {
    /// Items finished, whatever the outcome.
    pub items_done: u64,
    /// Bytes overwritten so far.
    pub bytes_done: u64,
}

/// The text given is not the plan's phrase. Nothing was touched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WrongPhrase;

impl fmt::Display for WrongPhrase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the confirmation does not match the plan; nothing was erased")
    }
}

impl std::error::Error for WrongPhrase {}

/// Erases what `plan` lists, if `confirmation` is the plan's phrase.
///
/// Every item is checked again right before it is touched, through the open
/// file itself; one that is not exactly what the plan saw is left alone. A
/// failure is reported for its item and the rest goes on.
///
/// `progress` is called before the first item, and after every chunk and every
/// item. Returning
/// [`ControlFlow::Break`] stops the erase; a file that is being overwritten
/// at that moment stays, with its contents partly gone.
pub fn erase(
    plan: &Plan,
    confirmation: &str,
    progress: &mut dyn FnMut(Progress) -> ControlFlow<()>,
) -> Result<Report, WrongPhrase> {
    if confirmation != plan.phrase() {
        return Err(WrongPhrase);
    }
    let mut run = Run {
        // All the memory the report needs, before anything is touched; the
        // paths are shared with the plan.
        report: Vec::with_capacity(plan.items().count()),
        zeros: vec![0; CHUNK],
        done: Progress::default(),
        stopped: false,
        progress,
    };
    run.tick();
    for target in &plan.targets {
        match open_parent(plan, target) {
            Ok(dir) => {
                run.level(&dir, &target.items);
            }
            Err(why) => run.keep_all(&target.items, &why),
        }
    }
    Ok(Report { items: run.report })
}

/// Opens the folder a chosen item is in, if it is still the same folder in
/// the same place and the item may still be erased.
fn open_parent(plan: &Plan, target: &Target) -> Result<Dir, Obstacle> {
    let top = target.items.first().ok_or(Obstacle::Missing)?;
    let (dir, above) = Dir::open(&target.parent)?;
    if dir.stat()?.id != target.parent_id {
        return Err(Obstacle::Changed);
    }
    plan.guard.chosen(top.seen.id, &above)?;
    Ok(dir)
}

fn kept(why: Obstacle) -> Outcome {
    Outcome::Kept {
        why,
        contents_lost: false,
        left_as: None,
    }
}

/// The outcome for an item that could not be deleted.
fn not_discarded(item: &Item, failure: NotDiscarded, contents_lost: bool) -> Outcome {
    let place = |name: String| -> PathBuf { item.path.with_file_name(name) };
    Outcome::Kept {
        why: failure.why,
        contents_lost,
        left_as: failure.left_as.map(place),
    }
}

struct Run<'a> {
    report: Vec<Erased>,
    /// A chunk of zeros to write.
    zeros: Vec<u8>,
    done: Progress,
    stopped: bool,
    progress: &'a mut dyn FnMut(Progress) -> ControlFlow<()>,
}

impl Run<'_> {
    fn tick(&mut self) {
        if (self.progress)(self.done).is_break() {
            self.stopped = true;
        }
    }

    fn finish(&mut self, item: &Item, outcome: Outcome) {
        self.report.push(Erased {
            path: Arc::clone(&item.path),
            kind: item.kind,
            size: item.size,
            outcome,
        });
        self.done.items_done = self.done.items_done.saturating_add(1);
        self.tick();
    }

    fn keep_all(&mut self, items: &[Item], why: &Obstacle) {
        for item in items {
            self.finish(item, kept(why.clone()));
        }
    }

    /// Erases the items of one folder: the first item, and those at the same
    /// depth after it. True when all of them are gone.
    fn level(&mut self, dir: &Dir, mut items: &[Item]) -> bool {
        let mut all_gone = true;
        while let Some((item, rest)) = items.split_first() {
            let inside = rest
                .iter()
                .position(|next| next.depth <= item.depth)
                .unwrap_or(rest.len());
            let (contents, after) = rest.split_at(inside);
            items = after;
            let outcome = if self.stopped {
                self.keep_all(contents, &Obstacle::Stopped);
                kept(Obstacle::Stopped)
            } else {
                match item.path.file_name() {
                    None => kept(Obstacle::FilesystemRoot),
                    Some(name) => match item.kind {
                        ItemKind::File => self.file(dir, name, item),
                        ItemKind::Link => link(dir, name, item),
                        ItemKind::Folder => self.folder(dir, name, item, contents),
                    },
                }
            };
            all_gone &= !matches!(outcome, Outcome::Kept { .. });
            self.finish(item, outcome);
        }
        all_gone
    }

    fn folder(&mut self, dir: &Dir, name: &OsStr, item: &Item, contents: &[Item]) -> Outcome {
        let opened = dir.open_dir(name).and_then(|child| {
            // A folder's size and dates change as it is emptied; what counts
            // is that it is the same folder.
            if child.stat()?.id == item.seen.id {
                Ok(child)
            } else {
                Err(Obstacle::Changed)
            }
        });
        let child = match opened {
            Ok(child) => child,
            Err(why) => {
                self.keep_all(contents, &why);
                return kept(why);
            }
        };
        let all_gone = self.level(&child, contents);
        // Nothing may be left, also nothing that came after the plan.
        match child.names(0) {
            Ok(_) if all_gone => {}
            Ok(_) | Err(Obstacle::TooMany) => return kept(Obstacle::FolderNotEmpty),
            Err(why) => return kept(why),
        }
        drop(child);
        match dir.discard(name, None, &item.seen, &meaningless_name()) {
            Ok(()) => {
                // A folder has no contents to lose, so a missing flush is no
                // doubt.
                let _ = dir.sync();
                Outcome::FolderRemoved
            }
            Err(failure) => not_discarded(item, failure, false),
        }
    }

    fn file(&mut self, dir: &Dir, name: &OsStr, item: &Item) -> Outcome {
        let file = match open_checked(dir, name, item) {
            Ok(file) => file,
            Err(why) => return kept(why),
        };
        let mut wipe = Wipe {
            run: self,
            file,
            touched: false,
            doubts: dir.volume_doubts(),
        };
        if item.seen.synced || looks_synced(&item.path) {
            wipe.doubts.insert(Remains::SyncedFolder);
        }
        let overwritten = match wipe.contents(item) {
            Ok(overwritten) => overwritten,
            Err(why) => {
                return Outcome::Kept {
                    why,
                    contents_lost: wipe.touched,
                    left_as: None,
                };
            }
        };
        let Wipe {
            file,
            touched,
            mut doubts,
            ..
        } = wipe;
        let discarded = sys::stat_of(&file)
            .map_err(NotDiscarded::from)
            .and_then(|now| dir.discard(name, Some(file), &now, &meaningless_name()));
        if let Err(failure) = discarded {
            return not_discarded(item, failure, touched);
        }
        if !dir.sync().unwrap_or(false) {
            doubts.insert(Remains::NotFlushed);
        }
        let doubts: Vec<Remains> = doubts.into_iter().collect();
        match (overwritten, doubts.is_empty()) {
            (false, _) => Outcome::DeletedOnly(doubts),
            (true, true) => Outcome::Overwritten,
            (true, false) => Outcome::MayRemain(doubts),
        }
    }
}

/// A file whose contents are being destroyed.
struct Wipe<'a, 'b> {
    run: &'a mut Run<'b>,
    file: File,
    /// Set before the first change to the file. From then on its contents
    /// count as lost, whatever happens.
    touched: bool,
    doubts: BTreeSet<Remains>,
}

impl Wipe<'_, '_> {
    /// Overwrites the contents, flushes them to the drive and cuts the file
    /// to zero length. False when the way the file is stored makes that
    /// pointless; then the file is as it was.
    fn contents(&mut self, item: &Item) -> Result<bool, Obstacle> {
        let size = item.size;
        self.doubts.extend(sys::file_doubts(&self.file));
        if item.seen.compressed {
            self.doubts.insert(Remains::Compressed);
            return Ok(false);
        }
        let mut allocated = sys::stat_of(&self.file)?.allocated;
        if allocated < size {
            // A new file may not have its blocks yet.
            sys::sync(&self.file)?;
            allocated = sys::stat_of(&self.file)?.allocated;
        }
        let mut end = size;
        if allocated < size {
            // Writing into the holes would only take up space, perhaps more
            // than the drive has.
            self.doubts.insert(Remains::Sparse);
            let Some(ranges) = sys::data_ranges(&self.file, size) else {
                return Ok(false);
            };
            for range in ranges {
                self.zero(range, true)?;
            }
        } else {
            self.zero(0..size, true)?;
            // Somebody else may be adding to it.
            self.expect_size(size)?;
            // The rest of the last block can hold older contents.
            if self.zero(size..allocated, false).is_ok() {
                end = allocated;
            } else {
                self.doubts.insert(Remains::BlockTail);
                end = sys::stat_of(&self.file)?.size.min(allocated);
            }
        }
        if !sys::sync(&self.file)? {
            self.doubts.insert(Remains::NotFlushed);
        }
        self.expect_size(end)?;
        if end > 0 {
            self.touched = true;
            self.file.set_len(0)?;
            self.expect_size(0)?;
        }
        Ok(true)
    }

    fn expect_size(&self, size: u64) -> Result<(), Obstacle> {
        if sys::stat_of(&self.file)?.size == size {
            Ok(())
        } else {
            Err(Obstacle::Changed)
        }
    }

    /// Writes zeros over `range`. One pass is enough (NIST SP 800-88), and
    /// zeros leave nothing that a later scan could take for a file. Only a
    /// range of `contents` counts as progress and can be stopped.
    fn zero(&mut self, range: Range<u64>, contents: bool) -> Result<(), Obstacle> {
        let mut left = range.end.saturating_sub(range.start);
        if left == 0 {
            return Ok(());
        }
        self.file.seek(SeekFrom::Start(range.start))?;
        self.touched = true;
        while left > 0 {
            let want = usize::try_from(left).map_or(CHUNK, |left| left.min(CHUNK));
            let zeros = self.run.zeros.get(..want).unwrap_or(&self.run.zeros);
            let written = match self.file.write(zeros) {
                Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero).into()),
                Ok(written) => u64::try_from(written).unwrap_or(left),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error.into()),
            };
            left = left.saturating_sub(written);
            if contents {
                let done = &mut self.run.done.bytes_done;
                *done = done.saturating_add(written);
                self.run.tick();
                if self.run.stopped {
                    return Err(Obstacle::Stopped);
                }
            }
        }
        Ok(())
    }
}

/// Opens a planned file, and makes sure through the open file
/// that it is the one the plan saw.
fn open_checked(dir: &Dir, name: &OsStr, item: &Item) -> Result<File, Obstacle> {
    if !dir.look(name)?.unchanged(&item.seen) {
        return Err(Obstacle::Changed);
    }
    // A compressed file is not overwritten. A Mac would unpack it on opening
    // it for writing: a second copy on the drive, and new dates.
    let file = dir.open_file(name, !item.seen.compressed)?;
    if !sys::stat_of(&file)?.unchanged(&item.seen) {
        return Err(Obstacle::Changed);
    }
    Ok(file)
}

fn link(dir: &Dir, name: &OsStr, item: &Item) -> Outcome {
    match dir.look(name) {
        Ok(now) if now.unchanged(&item.seen) => {}
        Ok(_) => return kept(Obstacle::Changed),
        Err(why) => return kept(why),
    }
    match dir.discard(name, None, &item.seen, &meaningless_name()) {
        Ok(()) => {
            let _ = dir.sync();
            Outcome::DeletedOnly(Vec::new())
        }
        Err(failure) => not_discarded(item, failure, false),
    }
}

/// A name that says nothing and that nobody can guess: 32 random hex digits.
pub(crate) fn meaningless_name() -> String {
    // The standard library seeds each `RandomState` from the system.
    let half = |salt: u8| RandomState::new().hash_one(salt);
    format!("{:016x}{:016x}", half(0), half(1))
}
