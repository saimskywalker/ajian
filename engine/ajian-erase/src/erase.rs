//! The second step: act on a plan, and only on it.

use std::collections::{BTreeSet, HashMap};
use std::ffi::OsStr;
use std::fs::File;
use std::hash::{BuildHasher, RandomState};
use std::io::{self, Seek, SeekFrom, Write};
use std::ops::{ControlFlow, Range};
use std::path::PathBuf;
use std::{fmt, fs};

use crate::plan::{Item, Plan, Target, looks_synced};
use crate::report::{ItemKind, Obstacle, Outcome, Remains};
use crate::sys::{self, Dir, Id};

/// How much is written at a time.
const CHUNK: usize = 1 << 20;

/// What happened to one planned item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Erased {
    /// Where it was.
    pub path: PathBuf,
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
/// `progress` is called after every chunk and every item. Returning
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
        report: Vec::new(),
        wiped: HashMap::new(),
        done: Progress::default(),
        stopped: false,
        progress,
    };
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
    if fs::canonicalize(&target.parent)? != target.parent {
        return Err(Obstacle::Changed);
    }
    let dir = Dir::open(&target.parent)?;
    if dir.stat()?.id != target.parent_id {
        return Err(Obstacle::Changed);
    }
    plan.guard.chosen(top.seen.id, &target.parent)?;
    Ok(dir)
}

fn kept(why: Obstacle) -> Outcome {
    Outcome::Kept {
        why,
        contents_lost: false,
    }
}

struct Run<'a> {
    report: Vec<Erased>,
    /// Contents already overwritten in this run, for files with more names.
    wiped: HashMap<Id, Outcome>,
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
            path: item.path.clone(),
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
                        ItemKind::Link => link(dir, name, item).unwrap_or_else(kept),
                        ItemKind::Folder => {
                            self.folder(dir, name, item, contents).unwrap_or_else(kept)
                        }
                    },
                }
            };
            all_gone &= !matches!(outcome, Outcome::Kept { .. });
            self.finish(item, outcome);
        }
        all_gone
    }

    fn folder(
        &mut self,
        dir: &Dir,
        name: &OsStr,
        item: &Item,
        contents: &[Item],
    ) -> Result<Outcome, Obstacle> {
        let opened = dir
            .open_dir(name)
            .map_err(Obstacle::from)
            .and_then(|child| {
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
                return Err(why);
            }
        };
        if !self.level(&child, contents) {
            return Err(Obstacle::FolderNotEmpty);
        }
        // Also things that appeared after the plan was made.
        if !child.names()?.is_empty() {
            return Err(Obstacle::FolderNotEmpty);
        }
        drop(child);
        dir.discard(name, None, &item.seen, &meaningless_name())?;
        // A folder has no contents to lose, so a missing flush is no doubt.
        let _ = dir.sync();
        Ok(Outcome::FolderRemoved)
    }

    fn file(&mut self, dir: &Dir, name: &OsStr, item: &Item) -> Outcome {
        if let Some(outcome) = self.wiped.get(&item.seen.id) {
            // Another name of contents this run has already overwritten.
            return match dir.discard(name, None, &item.seen, &meaningless_name()) {
                Ok(()) => outcome.clone(),
                Err(why) => kept(why),
            };
        }
        let mut file = match open_checked(dir, name, item) {
            Ok(file) => file,
            Err(why) => return kept(why),
        };
        let before = self.done.bytes_done;
        let mut doubts = dir.volume_doubts();
        doubts.extend(sys::file_doubts(&file));
        if looks_synced(&item.path) {
            doubts.insert(Remains::SyncedFolder);
        }
        let outcome = self
            .overwrite(&mut file, item, &mut doubts)
            .and_then(|overwritten| {
                file.set_len(0)?;
                let now = sys::stat_of(&file)?;
                dir.discard(name, Some(file), &now, &meaningless_name())?;
                if !dir.sync().unwrap_or(false) {
                    doubts.insert(Remains::NotFlushed);
                }
                let doubts: Vec<Remains> = doubts.iter().copied().collect();
                Ok(match (overwritten, doubts.is_empty()) {
                    (false, _) => Outcome::DeletedOnly(doubts),
                    (true, true) => Outcome::Overwritten,
                    (true, false) => Outcome::MayRemain(doubts),
                })
            });
        match outcome {
            Ok(outcome) => {
                if item.seen.links > 1 {
                    self.wiped.insert(item.seen.id, outcome.clone());
                }
                outcome
            }
            Err(why) => Outcome::Kept {
                why,
                contents_lost: self.done.bytes_done != before,
            },
        }
    }

    /// Overwrites the contents and flushes them to the drive. False when the
    /// way the file is stored makes overwriting pointless.
    fn overwrite(
        &mut self,
        file: &mut File,
        item: &Item,
        doubts: &mut BTreeSet<Remains>,
    ) -> Result<bool, Obstacle> {
        let size = item.size;
        if item.seen.compressed {
            doubts.insert(Remains::Compressed);
            return Ok(false);
        }
        let mut allocated = sys::stat_of(file)?.allocated;
        if allocated < size {
            // A new file may not have its blocks yet.
            sys::sync(file)?;
            allocated = sys::stat_of(file)?.allocated;
        }
        if allocated < size {
            // Writing into the holes would only take up space, perhaps more
            // than the drive has.
            doubts.insert(Remains::Sparse);
            match sys::data_ranges(file, size) {
                Some(ranges) => {
                    for range in ranges {
                        self.zero(file, range)?;
                    }
                }
                None => return Ok(false),
            }
        } else {
            self.zero(file, 0..size)?;
            // The rest of the last block can hold older contents.
            if zeros(file, size..allocated, &mut |_| Ok(())).is_err() {
                doubts.insert(Remains::BlockTail);
            }
        }
        if !sys::sync(file)? {
            doubts.insert(Remains::NotFlushed);
        }
        // Somebody else was still writing to it.
        if sys::stat_of(file)?.size > size.max(allocated) {
            return Err(Obstacle::Changed);
        }
        Ok(true)
    }

    fn zero(&mut self, file: &mut File, range: Range<u64>) -> Result<(), Obstacle> {
        zeros(file, range, &mut |written| {
            self.done.bytes_done = self.done.bytes_done.saturating_add(written);
            self.tick();
            if self.stopped {
                return Err(Obstacle::Stopped);
            }
            Ok(())
        })
    }
}

/// Writes zeros over `range`. One pass is enough (NIST SP 800-88), and zeros
/// leave nothing that a later scan could take for a file.
fn zeros(
    file: &mut File,
    range: Range<u64>,
    wrote: &mut dyn FnMut(u64) -> Result<(), Obstacle>,
) -> Result<(), Obstacle> {
    let block = vec![0u8; CHUNK];
    let mut left = range.end.saturating_sub(range.start);
    if left == 0 {
        return Ok(());
    }
    file.seek(SeekFrom::Start(range.start))?;
    while left > 0 {
        let want = usize::try_from(left).map_or(CHUNK, |left| left.min(CHUNK));
        let written = match file.write(block.get(..want).unwrap_or(&block)) {
            Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero).into()),
            Ok(written) => u64::try_from(written).unwrap_or(left),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.into()),
        };
        left = left.saturating_sub(written);
        wrote(written)?;
    }
    Ok(())
}

/// Opens a planned file for writing, and makes sure through the open file
/// that it is the one the plan saw.
fn open_checked(dir: &Dir, name: &OsStr, item: &Item) -> Result<File, Obstacle> {
    if !dir.look(name)?.unchanged(&item.seen) {
        return Err(Obstacle::Changed);
    }
    let file = dir.open_file(name)?;
    if !sys::stat_of(&file)?.unchanged(&item.seen) {
        return Err(Obstacle::Changed);
    }
    Ok(file)
}

fn link(dir: &Dir, name: &OsStr, item: &Item) -> Result<Outcome, Obstacle> {
    if !dir.look(name)?.unchanged(&item.seen) {
        return Err(Obstacle::Changed);
    }
    dir.discard(name, None, &item.seen, &meaningless_name())?;
    let _ = dir.sync();
    Ok(Outcome::DeletedOnly(Vec::new()))
}

/// A name that says nothing and that nobody can guess: 32 random hex digits.
fn meaningless_name() -> String {
    // The standard library seeds each `RandomState` from the system.
    let half = |salt: u8| RandomState::new().hash_one(salt);
    format!("{:016x}{:016x}", half(0), half(1))
}
