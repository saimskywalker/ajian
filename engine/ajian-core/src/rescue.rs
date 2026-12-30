//! Save what can be read of a file that lies partly on bad places.
//!
//! What cannot be read is filled with zeros at its right place, so the size
//! and everything behind it stay right. A file with such a gap gets a mark in
//! its name and is never said to be whole or verified.
//!
//! A drive that is pulled out, swapped or asleep fails its reads too, and
//! zeros in their place would be a lie. So the caller judges every failed
//! read ([`Guard::is_bad_place`]), and anything but a bad place ends the file
//! with nothing left behind.
//!
//! A failing drive gets worse with every read that fails, and each can take
//! many seconds. The file is read once from start to end in large pieces;
//! only the ones that failed are halved and read again, down to
//! [`SMALLEST`], and [`Effort`] bounds how often and how long.

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::hash::{DefaultHasher, Hasher};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ajian_io::ReadAt;
use ajian_model::FoundItem;

use crate::restore::{CHUNK, MAX_NAMES, Volume, check_extents, is_held, make_parent, set_modified};
use crate::{Error, Namer, Result};

/// The smallest piece a bad place is narrowed down to: a sector of most
/// drives, also of those that say theirs are 512 bytes.
const SMALLEST: u64 = 4096;

/// How many pieces of [`CHUNK`] bytes may fail before a file is given up:
/// this much in one file is no bad place any more.
const MAX_FAILED_PIECES: usize = 256;

/// The failed reads, and the time spent in them, that one file may take: so
/// that the first damaged file does not use up what the others need. More
/// than twice [`MAX_FAILED_PIECES`], so every piece can be tried again.
const FILE_EFFORT: Effort = Effort {
    reads: 1280,
    time: Duration::from_secs(15 * 60),
};

/// How many more reads may fail, and how long that may take. Reads that work
/// cost nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Effort {
    reads: u32,
    time: Duration,
}

impl Effort {
    /// What one restore may take, for all of its damaged files together.
    pub const RESTORE: Self = Self {
        reads: 8192,
        time: Duration::from_secs(60 * 60),
    };

    fn for_one_file(self) -> Self {
        Self {
            reads: self.reads.min(FILE_EFFORT.reads),
            time: self.time.min(FILE_EFFORT.time),
        }
    }

    const fn spend(&mut self, time: Duration) {
        self.reads = self.reads.saturating_sub(1);
        self.time = self.time.saturating_sub(time);
    }

    const fn is_spent(self) -> bool {
        self.reads == 0 || self.time.is_zero()
    }
}

/// What the caller knows of the source while a damaged file is read.
pub trait Guard {
    /// Whether `error` means that this place on the source is bad, while the
    /// source is still there and still the same one. When in doubt it is not:
    /// then nothing is written in its place. `good` is a place that was read
    /// a moment ago.
    fn is_bad_place(&mut self, error: &ajian_io::Error, good: Option<u64>) -> bool;

    /// Whether to go on. Asked before every piece.
    fn go_on(&mut self) -> bool;
}

/// A file to be saved as far as it can be read.
#[derive(Debug, Clone, Copy)]
pub struct Damaged<'a> {
    /// The file.
    pub item: &'a FoundItem,
    /// The folder of the restore.
    pub folder: &'a Path,
    /// The volume it has to be on, as in [`crate::restore::restore_on`].
    pub volume: Option<&'a Volume>,
    /// The path in `folder` that [`Namer::path_for`] gave to the whole file.
    /// It is used when everything can be read after all.
    pub whole: &'a Path,
    /// What stands in the name of a file with gaps.
    pub mark: &'a str,
}

/// What was saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rescued {
    /// Where it is.
    pub path: PathBuf,
    /// How many of its bytes are missing, and zero in the file. With none
    /// the file is whole.
    pub missing: u64,
    /// Whether the start is among them. Most formats say there what they
    /// are, so such a file rarely opens.
    pub start_missing: bool,
}

/// Saves what `source` gives of a file. `effort` is what is left for all
/// damaged files, and is less afterwards.
///
/// The file is written under a name of its own and gets its final one, never
/// that of an existing file, only when it is complete and read back.
///
/// # Errors
///
/// [`Error::TooDamaged`] when it is not worth keeping, [`Error::Stopped`]
/// when the guard says so, [`Error::Io`] when a read failed for another
/// reason than a bad place, and what the destination says. No file is left
/// behind then.
pub fn restore_in_part(
    source: &dyn ReadAt,
    file: Damaged<'_>,
    namer: &mut Namer,
    effort: &mut Effort,
    guard: &mut dyn Guard,
) -> Result<Rescued> {
    check_extents(source, file.item)?;
    if effort.is_spent() {
        return Err(Error::TooDamaged);
    }
    let whole = file.folder.join(file.whole);
    make_parent(file.volume, &whole)?;
    let (temporary, mut out) = create_temporary(&whole)?;
    let outcome = is_held(file.volume, &out, &temporary).and_then(|()| {
        let gaps = copy(source, file.item, &temporary, &mut out, effort, guard)?;
        set_modified(file.item, &out);
        Ok(gaps)
    });
    // Closed, or Windows may not let it be renamed.
    drop(out);
    let outcome = outcome.and_then(|gaps| {
        Ok(Rescued {
            path: give_name(&temporary, &file, gaps.bytes > 0, namer)?,
            missing: gaps.bytes,
            start_missing: gaps.start,
        })
    });
    if outcome.is_err() {
        // Best effort: the error that matters is the one already in hand.
        let _ = fs::remove_file(&temporary);
    }
    outcome
}

fn create(path: &Path) -> Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| Error::Write {
            path: path.to_path_buf(),
            error,
        })
}

fn is_taken<T>(result: &Result<T>) -> bool {
    matches!(result, Err(Error::Write { error, .. }) if error.kind() == ErrorKind::AlreadyExists)
}

/// A new file beside `whole`, under a name that nobody takes for a finished
/// one should the app end before it is done.
fn create_temporary(whole: &Path) -> Result<(PathBuf, File)> {
    let mut number = 1u32;
    loop {
        let path = whole.with_file_name(format!("~ajian-{number}.tmp"));
        let file = create(&path);
        if !is_taken(&file) || number >= MAX_NAMES {
            return Ok((path, file?));
        }
        number = number.saturating_add(1);
    }
}

/// Moves the finished file to its final name. That name is taken first with
/// an empty file: a move alone would replace a file that is there.
fn give_name(
    temporary: &Path,
    file: &Damaged<'_>,
    partial: bool,
    namer: &mut Namer,
) -> Result<PathBuf> {
    let mut tries = 1u32;
    loop {
        let relative = if partial {
            namer.marked_path_for(file.item, file.mark)
        } else if tries == 1 {
            file.whole.to_path_buf()
        } else {
            namer.path_for(file.item)
        };
        let path = file.folder.join(relative);
        let placeholder = create(&path);
        if is_taken(&placeholder) && tries < MAX_NAMES {
            tries = tries.saturating_add(1);
            continue;
        }
        let moved = is_held(file.volume, &placeholder?, &path).and_then(|()| {
            fs::rename(temporary, &path).map_err(|error| Error::Write {
                path: path.clone(),
                error,
            })
        });
        if let Err(error) = moved {
            let _ = fs::remove_file(&path);
            return Err(error);
        }
        return Ok(path);
    }
}

/// A part of a file: where it is in the file and on the source.
#[derive(Debug, Clone, Copy)]
struct Piece {
    at: u64,
    offset: u64,
    len: u64,
}

impl Piece {
    /// The two halves, which meet between two sectors; `None` for what is
    /// not worth splitting.
    fn halves(self) -> Option<(Self, Self)> {
        let end = self.offset.checked_add(self.len)?;
        let middle = self.offset.checked_add(self.len.checked_div(2)?)?;
        let inside = |cut: &u64| *cut > self.offset && *cut < end;
        let before = middle.checked_sub(middle.checked_rem(SMALLEST)?)?;
        let cut = Some(before)
            .filter(inside)
            .or_else(|| before.checked_add(SMALLEST).filter(inside))?;
        let first = cut.checked_sub(self.offset)?;
        Some((
            Self { len: first, ..self },
            Self {
                at: self.at.checked_add(first)?,
                offset: cut,
                len: self.len.checked_sub(first)?,
            },
        ))
    }
}

/// What is missing in a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Gaps {
    bytes: u64,
    start: bool,
}

impl Gaps {
    /// Whether a file of `size` bytes with these gaps is worth keeping: a
    /// tenth of it must be there. Without its start most programs cannot
    /// open it, and only its pieces are of use: then half of it must be.
    const fn leave_enough_of(self, size: u64) -> bool {
        let there = size.saturating_sub(self.bytes);
        let needed = size.div_ceil(if self.start { 2 } else { 10 });
        there > 0 && there >= needed
    }
}

/// What was written to one part of the file, to compare it later.
struct Written {
    at: u64,
    len: u64,
    sum: u64,
}

impl Written {
    fn new(piece: Piece, data: &[u8]) -> Self {
        Self {
            at: piece.at,
            len: piece.len,
            sum: sum(data),
        }
    }
}

fn sum(data: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    hasher.write(data);
    hasher.finish()
}

/// Reads from the source, and keeps the account of what fails.
struct Reader<'a> {
    source: &'a dyn ReadAt,
    guard: &'a mut dyn Guard,
    effort: &'a mut Effort,
    mine: Effort,
    /// The last place that was read.
    good: Option<u64>,
}

impl Reader<'_> {
    /// Fills `data` from `offset`; `false` when that place is bad.
    fn read(&mut self, offset: u64, data: &mut [u8]) -> Result<bool> {
        if !self.guard.go_on() {
            return Err(Error::Stopped);
        }
        let started = Instant::now();
        let Err(error) = self.source.read_exact_at(offset, data) else {
            self.good = Some(offset);
            return Ok(true);
        };
        let took = started.elapsed();
        self.effort.spend(took);
        self.mine.spend(took);
        if self.guard.is_bad_place(&error, self.good) {
            Ok(false)
        } else {
            Err(error.into())
        }
    }
}

/// The file that is written; tests put a full disk in its place.
trait Target: Read + Write + Seek {
    fn sync(&mut self) -> std::io::Result<()>;
}

impl Target for File {
    fn sync(&mut self) -> std::io::Result<()> {
        self.sync_all()
    }
}

/// Copies what can be read of `item` to the empty file `out`, which is at
/// `dest`, and checks what is there against what was read.
fn copy<F: Target>(
    source: &dyn ReadAt,
    item: &FoundItem,
    dest: &Path,
    out: &mut F,
    effort: &mut Effort,
    guard: &mut dyn Guard,
) -> Result<Gaps> {
    let write_error = |error| Error::Write {
        path: dest.to_path_buf(),
        error,
    };
    let mine = effort.for_one_file();
    let mut reader = Reader {
        source,
        guard,
        effort,
        mine,
        good: None,
    };
    let mut buffer = vec![0u8; CHUNK];
    let zeros = vec![0u8; CHUNK];
    let part = |len: u64| ..usize::try_from(len).unwrap_or(usize::MAX);
    let mut written = Vec::new();
    let mut failed = VecDeque::new();

    // All of the file once, so that what is readable is safe first.
    let chunk = u64::try_from(CHUNK).map_err(|_| Error::BadExtents)?;
    let mut at = 0u64;
    for extent in &item.extents {
        let mut offset = extent.offset;
        let mut left = extent.len.min(item.size.saturating_sub(at));
        while left > 0 {
            let len = left.min(chunk);
            let piece = Piece { at, offset, len };
            let data = buffer.get_mut(part(len)).ok_or(Error::BadExtents)?;
            if reader.read(offset, data)? {
                out.write_all(data).map_err(write_error)?;
                written.push(Written::new(piece, data));
            } else {
                if failed.len() >= MAX_FAILED_PIECES || reader.mine.is_spent() {
                    return Err(Error::TooDamaged);
                }
                failed.push_back(piece);
                let gap = zeros.get(part(len)).ok_or(Error::BadExtents)?;
                out.write_all(gap).map_err(write_error)?;
            }
            at = at.checked_add(len).ok_or(Error::BadExtents)?;
            offset = offset.checked_add(len).ok_or(Error::BadExtents)?;
            left = left.saturating_sub(len);
        }
    }

    // Then only around the bad places. The largest pieces come first: they
    // promise the most for a read, should the effort not last.
    let mut gaps = Gaps {
        bytes: 0,
        start: false,
    };
    while let Some(piece) = failed.pop_front() {
        let halves = piece.halves().filter(|_| !reader.mine.is_spent());
        let Some((first, second)) = halves else {
            gaps.bytes = gaps.bytes.saturating_add(piece.len);
            gaps.start |= piece.at == 0;
            let gap = zeros.get(part(piece.len)).ok_or(Error::BadExtents)?;
            written.push(Written::new(piece, gap));
            continue;
        };
        for half in [first, second] {
            let data = buffer.get_mut(part(half.len)).ok_or(Error::BadExtents)?;
            if reader.read(half.offset, data)? {
                out.seek(SeekFrom::Start(half.at)).map_err(write_error)?;
                out.write_all(data).map_err(write_error)?;
                written.push(Written::new(half, data));
            } else {
                failed.push_back(half);
            }
        }
    }
    if !gaps.leave_enough_of(item.size) {
        return Err(Error::TooDamaged);
    }

    // The source is not read a second time: that could cost what is left of
    // it. What was read is compared with what the destination holds.
    out.sync().map_err(write_error)?;
    out.rewind().map_err(write_error)?;
    written.sort_unstable_by_key(|part| part.at);
    let mut at = 0u64;
    let mut same = true;
    for expected in &written {
        if !reader.guard.go_on() {
            return Err(Error::Stopped);
        }
        let data = buffer
            .get_mut(part(expected.len))
            .ok_or(Error::BadExtents)?;
        match out.read_exact(data) {
            Ok(()) => same &= expected.at == at && sum(data) == expected.sum,
            Err(error) if error.kind() == ErrorKind::UnexpectedEof => same = false,
            Err(error) => return Err(write_error(error)),
        }
        at = at.saturating_add(expected.len);
    }
    let at_end = out.read(&mut [0u8; 1]).map_err(write_error)? == 0;
    if !same || !at_end || at != item.size {
        return Err(Error::VerifyFailed {
            path: dest.to_path_buf(),
        });
    }
    Ok(gaps)
}

#[cfg(test)]
#[allow(clippy::arithmetic_side_effects)]
mod tests {
    use std::io;

    use ajian_io::MemSource;
    use ajian_model::{Extent, Origin, State};

    use super::*;

    /// A file on a disk that takes no more than `room` bytes.
    struct Full {
        file: io::Cursor<Vec<u8>>,
        room: usize,
    }

    impl Read for Full {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.file.read(buf)
        }
    }

    impl Seek for Full {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.file.seek(to)
        }
    }

    impl Write for Full {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            if self.file.get_ref().len() + data.len() > self.room {
                return Err(ErrorKind::StorageFull.into());
            }
            self.file.write(data)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Target for Full {
        fn sync(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    struct Anything;

    impl Guard for Anything {
        fn is_bad_place(&mut self, _: &ajian_io::Error, _: Option<u64>) -> bool {
            true
        }
        fn go_on(&mut self) -> bool {
            true
        }
    }

    #[test]
    fn a_full_destination_is_said_to_be_the_reason() {
        let size = 3 << 20;
        let item = FoundItem::new(
            size,
            vec![Extent::new(0, size)],
            Origin::Filesystem,
            State::Deleted,
        );
        for (room, fits) in [(2 << 20, false), (3 << 20, true)] {
            let mut out = Full {
                file: io::Cursor::default(),
                room,
            };
            let copied = copy(
                &MemSource::new(vec![1; 3 << 20]),
                &item,
                Path::new("x"),
                &mut out,
                &mut Effort::RESTORE.clone(),
                &mut Anything,
            );
            match copied {
                Ok(gaps) => assert!(fits && gaps.bytes == 0),
                Err(Error::Write { error, .. }) => {
                    assert!(!fits && error.kind() == ErrorKind::StorageFull);
                }
                Err(other) => panic!("{other}"),
            }
        }
    }

    #[test]
    fn pieces_are_halved_between_sectors() {
        let piece = |offset, len| Piece {
            at: 100,
            offset,
            len,
        };
        for (offset, len) in [
            (0, 1 << 20),
            (1000, 9000),
            (4095, 2),
            (512, 4097),
            (0, 4097),
        ] {
            let mut open = vec![piece(offset, len)];
            let mut covered = 0;
            while let Some(piece) = open.pop() {
                assert_eq!(piece.at - 100, piece.offset - offset);
                let end = piece.offset + piece.len;
                if let Some((one, two)) = piece.halves() {
                    assert_eq!(two.offset % SMALLEST, 0);
                    assert_eq!(one.len + two.len, piece.len);
                    open.extend([one, two]);
                } else {
                    // Within one sector.
                    assert_eq!(piece.offset / SMALLEST, (end - 1) / SMALLEST);
                    covered += piece.len;
                }
            }
            assert_eq!(covered, len);
        }
        assert!(piece(u64::MAX - 1, 100).halves().is_none());
    }

    #[test]
    fn a_file_is_kept_when_enough_of_it_is_there() {
        let kept = |size, bytes, start| Gaps { bytes, start }.leave_enough_of(size);
        assert!(kept(1000, 900, false) && !kept(1000, 901, false));
        assert!(kept(1000, 500, true) && !kept(1000, 501, true));
        assert!(!kept(1, 1, false) && !kept(1, 1, true));
    }

    #[test]
    fn one_file_does_not_use_up_the_effort_of_all() {
        let mut effort = Effort::RESTORE;
        assert_eq!(effort.for_one_file(), FILE_EFFORT);
        effort.spend(Duration::from_secs(50 * 60));
        assert_eq!(effort.for_one_file().time, Duration::from_secs(10 * 60));
        assert!(!effort.is_spent());
        effort.spend(Duration::from_secs(50 * 60));
        assert!(effort.is_spent());
    }
}
