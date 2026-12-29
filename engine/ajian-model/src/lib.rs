//! The shared vocabulary of the engine.
//!
//! Every stage that finds a file (a filesystem parser, the carver) describes
//! it as a [`FoundItem`]: where its bytes are, and what is known about its
//! name, folder and dates, each with where that knowledge came from.

/// A run of bytes in a source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Extent {
    /// Where the run starts, in bytes from the start of the source.
    pub offset: u64,
    /// How many bytes it holds.
    pub len: u64,
}

impl Extent {
    /// A run of `len` bytes at `offset`.
    #[must_use]
    pub const fn new(offset: u64, len: u64) -> Self {
        Self { offset, len }
    }

    /// The first byte after the run, or `None` when that overflows.
    #[must_use]
    pub const fn end(&self) -> Option<u64> {
        self.offset.checked_add(self.len)
    }
}

/// Where a piece of knowledge about a file came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Provenance {
    /// A directory entry or file record of the filesystem.
    Filesystem,
    /// A journal of the filesystem, such as the NTFS change journal.
    Journal,
    /// The Recycle Bin or Trash.
    RecycleBin,
    /// The file's own contents, such as EXIF or a video header.
    Content,
    /// Worked out by Ajian, such as a name built from the date taken.
    Derived,
}

/// A value together with where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sourced<T> {
    /// The value.
    pub value: T,
    /// Where it came from.
    pub from: Provenance,
}

impl<T> Sourced<T> {
    /// `value`, known from `from`.
    pub const fn new(value: T, from: Provenance) -> Self {
        Self { value, from }
    }
}

/// What kind of file something is, as a person would say it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// A picture.
    Photo,
    /// A video recording.
    Video,
    /// A text document, spreadsheet, presentation or PDF.
    Document,
    /// A sound recording.
    Audio,
    /// A container of other files.
    Archive,
    /// Anything else.
    Other,
}

/// How a file was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Origin {
    /// The filesystem still describes it.
    Filesystem,
    /// Found in raw data by its structure.
    Carved,
}

/// Whether the filesystem still lists the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum State {
    /// Deleted, or lost with its filesystem.
    Deleted,
    /// Still a normal file on the volume.
    Existing,
}

/// One file that a scan found.
///
/// Times are seconds since 1970-01-01 UTC. Filesystems that store local time
/// without a zone (FAT) are read as if that time were UTC, and so are the
/// dates inside files: they are what the camera's clock showed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundItem {
    /// The file's name without its folder.
    pub name: Option<Sourced<String>>,
    /// The folder it was in, with `/` between parts and no leading slash.
    /// The root folder is the empty string.
    pub folder: Option<Sourced<String>>,
    /// The size in bytes.
    pub size: u64,
    /// Where the bytes are, in file order. Together they cover at least
    /// `size` bytes; the last one may run past the end of the file.
    pub extents: Vec<Extent>,
    /// `false` when the extents are a best guess, as for a deleted FAT file
    /// whose cluster chain was cleared.
    pub extents_certain: bool,
    /// Last modification time.
    pub modified: Option<Sourced<i64>>,
    /// How many minutes the clock of `modified` was ahead of UTC, when the
    /// file itself records that.
    pub modified_offset: Option<i16>,
    /// Creation time.
    pub created: Option<Sourced<i64>>,
    /// The same as `modified_offset`, for `created`.
    pub created_offset: Option<i16>,
    /// When it was deleted, where the filesystem records that.
    pub deleted_at: Option<Sourced<i64>>,
    /// The camera or phone that made it.
    pub device: Option<Sourced<String>>,
    /// Whether the filesystem still lists it.
    pub state: State,
    /// How it was found.
    pub origin: Origin,
    /// What kind of file it is.
    pub kind: Kind,
    /// The extension of its real format in lower case, when recognised.
    pub format: Option<String>,
}

impl FoundItem {
    /// An item with nothing known but its bytes.
    #[must_use]
    pub const fn new(size: u64, extents: Vec<Extent>, origin: Origin, state: State) -> Self {
        Self {
            name: None,
            folder: None,
            size,
            extents,
            extents_certain: true,
            modified: None,
            modified_offset: None,
            created: None,
            created_offset: None,
            deleted_at: None,
            device: None,
            state,
            origin,
            kind: Kind::Other,
            format: None,
        }
    }
}

/// The kind a file name's extension suggests.
#[must_use]
pub fn kind_of_extension(extension: &str) -> Kind {
    match extension.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" | "png" | "heic" | "heif" | "gif" | "bmp" | "tif" | "tiff" | "webp"
        | "cr2" | "cr3" | "nef" | "arw" | "dng" | "raf" => Kind::Photo,
        "mp4" | "mov" | "m4v" | "avi" | "mkv" | "mts" | "3gp" => Kind::Video,
        "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "pdf" | "txt" | "rtf" | "odt" => {
            Kind::Document
        }
        "mp3" | "wav" | "m4a" | "aac" | "flac" | "ogg" => Kind::Audio,
        "zip" | "rar" | "7z" | "tar" | "gz" => Kind::Archive,
        _ => Kind::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extent_end_checks_overflow() {
        assert_eq!(Extent::new(10, 5).end(), Some(15));
        assert_eq!(Extent::new(u64::MAX, 1).end(), None);
    }

    #[test]
    fn extensions_map_to_kinds_whatever_their_case() {
        assert_eq!(kind_of_extension("JPG"), Kind::Photo);
        assert_eq!(kind_of_extension("Mp4"), Kind::Video);
        assert_eq!(kind_of_extension("docx"), Kind::Document);
        assert_eq!(kind_of_extension("bin"), Kind::Other);
    }
}
