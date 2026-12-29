//! Opening a drive on Windows, where only an administrator may read one.
//!
//! The app itself never runs with administrator rights. It starts the small
//! program of this crate, `ajian-broker.exe`, for which Windows asks the
//! user. That program does one thing: it opens one whole drive for reading,
//! puts a copy of the open handle into the app's process, and ends. The app
//! then reads the drive itself.
//!
//! What crosses between the two is as little as possible:
//!
//! - Into the broker go three numbers on its command line: the number of the
//!   drive, and which process asked ([`Request`]). There is no path in it.
//! - Out of the broker comes its exit code: the handle's value in the app's
//!   process, or why there is none ([`Outcome`]). The app has the exit code
//!   from the process it started. There is no pipe, file or window that
//!   another program could open first or listen to.
//!
//! The broker does not take the command line's word for who asked. The
//! process must be the app that lies next to the broker, and must have
//! started at the very moment the command line says, so that a process that
//! got the same number later is not taken for it. It opens nothing but
//! external drives. A handle is only of use in the process it was put into,
//! so running the broker by hand gives the caller nothing.
//!
//! What this cannot prevent: a program of the same user that takes over the
//! app's own process. Windows has no border between two programs of one user.

#![cfg_attr(test, allow(clippy::arithmetic_side_effects))]

pub mod disk;
pub mod protocol;
#[cfg(windows)]
pub mod windows;

pub use protocol::{Caller, Outcome, Refusal, Request};

/// The file name of the broker, next to the app.
pub const BROKER: &str = "ajian-broker.exe";

/// The file name of the only program the broker serves.
pub const APP: &str = "ajian.exe";
