//! File formats: recognise, measure and read metadata.
//!
//! A [`Format`] knows how its files start, can follow a file's own structure
//! to say where it ends and whether it is whole, and can read what the file
//! records about itself. Nothing here decodes pictures or video; that is the
//! health check's job, in a sandboxed worker.
//!
//! All data read here is untrusted. Lengths and offsets found in a file must
//! be checked before use, and no allocation may be sized by them without a
//! limit.

use ajian_io::ReadAt;
use ajian_model::Kind;

mod jpeg;
mod mp4;
mod pdf;
mod png;
mod time;
mod util;
mod zip;

pub use time::Stamp;

/// Bytes that a format's files have at a fixed place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Signature {
    /// Where the bytes are, counted from the start of the file.
    pub offset: u64,
    /// The bytes.
    pub bytes: &'static [u8],
}

/// What following a file's structure found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Measure {
    /// The structure is whole and ends after `len` bytes.
    Complete {
        /// The length of the file.
        len: u64,
    },
    /// The structure is valid for `valid` bytes and then breaks off or turns
    /// into something else: the file is cut short or fragmented there.
    Truncated {
        /// How many bytes are structurally sound.
        valid: u64,
    },
    /// The data at this place is not a file of this format after all.
    NoMatch,
}

/// What a file records about itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Metadata {
    /// When the photo was taken or the recording started.
    pub taken: Option<Stamp>,
    /// When a document was made.
    pub created: Option<Stamp>,
    /// When a document was last changed.
    pub modified: Option<Stamp>,
    /// The camera or phone, as "make model".
    pub device: Option<String>,
    /// How to turn a photo to show it upright: 1 to 8, as EXIF counts.
    pub orientation: Option<u16>,
    /// A document's title.
    pub title: Option<String>,
    /// A document's author.
    pub author: Option<String>,
    /// Length of a recording in milliseconds.
    pub duration_ms: Option<u64>,
    /// Width in pixels.
    pub width: Option<u32>,
    /// Height in pixels.
    pub height: Option<u32>,
}

/// One file format.
pub trait Format: Sync {
    /// The usual extension, lower case, without a dot.
    fn extension(&self) -> &'static str;

    /// What kind of file it is.
    fn kind(&self) -> Kind;

    /// How files of this format can start. Any one of them is enough to try
    /// [`Format::measure`].
    fn signatures(&self) -> &'static [Signature];

    /// Follows the structure of a file that starts at `start` and has at most
    /// `limit` bytes available. A read error counts as the end of the data.
    fn measure(&self, source: &dyn ReadAt, start: u64, limit: u64) -> Measure;

    /// The extension and kind of the file at `start` with length `len`, for
    /// formats that hold several: an Office document is a ZIP archive, and a
    /// HEIC picture or an M4A recording shares its container with video.
    /// Cheap: it reads only what it needs to tell them apart.
    fn identify(&self, _source: &dyn ReadAt, _start: u64, _len: u64) -> (&'static str, Kind) {
        (self.extension(), self.kind())
    }

    /// Reads what the file at `start` with length `len` records about itself.
    fn metadata(&self, _source: &dyn ReadAt, _start: u64, _len: u64) -> Metadata {
        Metadata::default()
    }
}

/// Every format the engine knows.
#[must_use]
pub fn all() -> &'static [&'static dyn Format] {
    &[&jpeg::Jpeg, &png::Png, &pdf::Pdf, &zip::Zip, &mp4::Mp4]
}
