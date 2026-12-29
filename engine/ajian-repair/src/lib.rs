//! Rawa Rontek: repair of MP4 and QuickTime recordings that were cut off.
//!
//! A camera writes the media (`mdat`) while it records and the index
//! (`moov`), without which no player opens the file, only at the end. When
//! the battery dies or the card is pulled out, the index is missing. This
//! crate writes a new file with the same media and a new index:
//!
//! - When the recording still has its own index, for example because only
//!   the end of the file is missing or the size of `mdat` was never filled
//!   in, that index is cut to the media that is there.
//! - Otherwise a healthy recording from the same camera and settings, the
//!   reference, supplies what the media does not say: the codec settings,
//!   the time scales, and how video and sound are laid out. The frames are
//!   found by following the media itself: H.264 and H.265 frames by their
//!   NAL unit lengths and slice headers, AAC frames by their own syntax,
//!   and uncompressed sound by the space it leaves between frames.
//!
//! Every method is first proved on the reference, whose index says where
//! things are. A method that fails there is not used on the recording.
//!
//! The input is only ever read. The output is a new file; an existing file
//! is never overwritten. After writing, the output is read back, compared
//! with the input and measured with `ajian-formats`; a file that does not
//! hold together is removed and reported as an error. What cannot be checked
//! here is whether the pictures look right, because nothing is decoded: see
//! [`Guess::SettingsNotConfirmed`].

#![forbid(unsafe_code)]
#![cfg_attr(
    test,
    allow(clippy::arithmetic_side_effects, clippy::cast_possible_truncation)
)]

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use ajian_io::{ImageFile, ReadAt};

mod aac;
mod bits;
mod boxes;
mod h264;
mod h265;
mod index;
mod locate;
mod nal;
mod plan;
mod reader;
mod reference;
mod report;
mod walk;

pub use plan::Plan;
pub use report::{Guess, Method, Report, SoundReport, VideoReport};

/// Bounds on the work done for one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    /// The largest `moov` that is read, in bytes.
    pub max_index: u64,
    /// How many samples a file may have.
    pub max_samples: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_index: 64 << 20,
            max_samples: 1 << 22,
        }
    }
}

/// What a repair is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// Looking for frames in the broken file.
    Reading,
    /// Writing the new file.
    Writing,
    /// Reading the new file back and comparing it.
    Checking,
}

/// How far a repair is, in bytes of the current stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    /// The current stage.
    pub stage: Stage,
    /// Bytes done in this stage.
    pub done: u64,
    /// Bytes to do in this stage.
    pub total: u64,
}

/// Why there is no repaired file.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The recording is whole. If it does not play, the cause is elsewhere.
    NothingToRepair,
    /// The recording has no index, so a healthy recording from the same
    /// camera is needed.
    ReferenceNeeded,
    /// The reference cannot be used. The text says why.
    UnusableReference(String),
    /// The recording was not made with the settings of the reference. The
    /// text says what differs.
    ReferenceMismatch(String),
    /// No video was found in the broken file.
    NoVideo,
    /// The file is of a kind that cannot be repaired yet. The text says why.
    Unsupported(String),
    /// The repaired file did not pass its own check and was removed.
    CheckFailed(String),
    /// The caller asked to stop.
    Cancelled,
    /// Something already exists at the place of the output.
    OutputExists(PathBuf),
    /// The input or reference could not be read.
    Read(ajian_io::Error),
    /// The output could not be written.
    Write(io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NothingToRepair => f.write_str("the recording is whole; nothing to repair"),
            Self::ReferenceNeeded => f.write_str(
                "the recording has no index; a healthy recording from the same camera \
                 and settings is needed as a reference",
            ),
            Self::UnusableReference(why) => write!(f, "the reference cannot be used: {why}"),
            Self::ReferenceMismatch(why) => write!(f, "the reference does not match: {why}"),
            Self::NoVideo => f.write_str("no video was found in the broken file"),
            Self::Unsupported(why) => write!(f, "this file cannot be repaired yet: {why}"),
            Self::CheckFailed(why) => write!(f, "the repaired file failed its check: {why}"),
            Self::Cancelled => f.write_str("the repair was stopped"),
            Self::OutputExists(path) => {
                write!(f, "{} already exists; nothing was written", path.display())
            }
            Self::Read(error) => error.fmt(f),
            Self::Write(error) => write!(f, "cannot write the repaired file: {error}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read(error) => Some(error),
            Self::Write(error) => Some(error),
            _ => None,
        }
    }
}

impl From<ajian_io::Error> for Error {
    fn from(error: ajian_io::Error) -> Self {
        Self::Read(error)
    }
}

/// Repairs the recording at `broken` into the new file `output`.
///
/// `reference` is a healthy recording from the same camera and settings. It
/// may be left out; when it turns out to be needed the answer is
/// [`Error::ReferenceNeeded`]. `output` must not exist. `progress` is called
/// often and can stop the repair. On any error there is no output file.
pub fn repair_file(
    broken: &Path,
    reference: Option<&Path>,
    output: &Path,
    limits: &Limits,
    progress: &mut dyn FnMut(Progress) -> ControlFlow<()>,
) -> Result<Report, Error> {
    let source = ImageFile::open(broken)?;
    let reference = reference.map(ImageFile::open).transpose()?;
    if output.symlink_metadata().is_ok() {
        return Err(Error::OutputExists(output.to_path_buf()));
    }
    let good = reference.as_ref().map(|file| -> &dyn ReadAt { file });
    let plan = Plan::new(&source, good, limits, progress)?;
    // `create_new` makes sure that neither the input nor the reference, nor
    // anything else, is opened here under another name.
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)
        .map_err(|error| match error.kind() {
            io::ErrorKind::AlreadyExists => Error::OutputExists(output.to_path_buf()),
            _ => Error::Write(error),
        })?;
    let outcome = plan
        .write(&source, &mut file, progress)
        .and_then(|()| file.flush().map_err(Error::Write))
        .and_then(|()| file.sync_all().map_err(Error::Write))
        .and_then(|()| plan.check(&source, &ImageFile::open(output)?, progress));
    drop(file);
    if let Err(error) = outcome {
        // Best effort: the error that matters is the one already in hand.
        let _ = fs::remove_file(output);
        return Err(error);
    }
    Ok(plan.report().clone())
}
