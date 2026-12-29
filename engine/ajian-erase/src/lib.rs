//! Lebur Saketi, first part: permanently erase files and folders the user
//! chose.
//!
//! Two steps. [`plan`] looks at the chosen paths and lists what would be
//! erased, what is left out and why, and what could survive. It changes
//! nothing. [`erase`] acts on that plan only, once the plan's phrase has been
//! typed, and leaves alone everything that changed in between.
//!
//! Each file is overwritten in place, flushed to the drive, cut to zero
//! length, renamed to a meaningless name and deleted.
//!
//! **What this can promise depends on the storage.** Flash drives, and
//! filesystems that never write in place, keep old blocks where no program
//! can reach them. The result says so for each file ([`Outcome`],
//! [`Remains`]); [`Outcome::Overwritten`] is used only when nothing is known
//! to stand in the way. Outside its reach in every case: copies made earlier
//! (backups, thumbnails, temporary files), sectors a drive has replaced, and
//! the old name, which may stay readable in the folder or the filesystem's
//! journal.
//!
//! A file with other names (hard links) is always left alone, because
//! overwriting it would reach outside the chosen folder.
//!
//! Files that OneDrive or a service like it keeps on this computer count as
//! ordinary files that are synchronised; those that are only in the cloud are
//! left alone. This follows Microsoft's description and has **not been tried**
//! with OneDrive itself.
//!
//! Whole drives, partitions and free space are not handled here.

#![cfg_attr(not(windows), forbid(unsafe_code))]

mod erase;
mod guard;
mod plan;
mod report;
mod shown;
mod sys;
#[cfg(test)]
mod tests;

pub use erase::{Erased, Progress, Report, WrongPhrase, erase};
pub use plan::{Item, Options, Plan, PlanError, Skipped, Warning, plan};
pub use report::{ItemKind, Obstacle, Outcome, Remains};
pub use shown::shown;
