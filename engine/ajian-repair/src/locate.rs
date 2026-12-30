//! Where the parts of a broken recording are.

use crate::Error;
use crate::boxes::{be32, be64};
use crate::index::{Movie, Unread};
use crate::reader::{Reader, to_u64};

/// How many boxes are walked at the top level.
const MAX_TOP_BOXES: u32 = 1 << 16;
/// The sizes of an `ftyp` box that is copied. A smaller one cannot be whole.
const FTYP: std::ops::RangeInclusive<u64> = 16..=4096;
/// How far from the end of the file a lost index is looked for.
const TAIL: u64 = 64 << 20;
/// How much of it is searched at a time.
const STEP: usize = 64 << 10;
/// How many places that look like a lost index are tried.
const MAX_TRIES: u32 = 16;

/// The top-level boxes a recording may have.
const KNOWN: [&[u8; 4]; 13] = [
    b"ftyp", b"moov", b"mdat", b"free", b"skip", b"wide", b"uuid", b"meta", b"pnot", b"udta",
    b"mfra", b"sidx", b"styp",
];

/// The parts of a recording.
#[derive(Default)]
pub(crate) struct Parts {
    /// The whole `ftyp` box.
    pub(crate) ftyp: Vec<u8>,
    /// Where media is.
    pub(crate) media: Vec<(u64, u64)>,
    pub(crate) movie: Option<Movie>,
}

/// The header of a box at `pos`: its type, where its body starts, and its
/// size as written.
fn header(reader: &mut Reader<'_>, pos: u64) -> Option<([u8; 4], u64, u64)> {
    let head = reader.peek(pos, 16);
    let kind = head.get(4..8)?.try_into().ok()?;
    match be32(head, 0)? {
        1 => Some((kind, 16, be64(head, 8)?)),
        size => Some((kind, 8, u64::from(size))),
    }
}

/// Finds the parts of the recording in `reader`. An index of more than
/// `max_index` bytes or `max_samples` samples counts as unreadable.
pub(crate) fn locate(
    reader: &mut Reader<'_>,
    max_index: u64,
    max_samples: u64,
) -> Result<Parts, Error> {
    let size = reader.size();
    let mut parts = Parts::default();
    let mut pos = 0u64;
    for _ in 0..MAX_TOP_BOXES {
        if pos >= size {
            break;
        }
        let found = header(reader, pos);
        let Some((kind, head, len)) = found.filter(|(kind, _, _)| known(kind)) else {
            // Neither a box nor media that was announced: treat what is left
            // as media, in case only the header of `mdat` was never written.
            if parts.media.is_empty() {
                parts.media.push((pos, size));
            }
            break;
        };
        if &kind == b"moof" {
            return Err(fragmented());
        }
        let end = pos
            .checked_add(len)
            .filter(|&end| len >= head && end <= size);
        if &kind == b"mdat" {
            // Cameras write the size last, so it may be anything. It is
            // believed when another box follows.
            let believed = end.filter(|&end| {
                end == size || header(reader, end).is_some_and(|(kind, _, _)| known(&kind))
            });
            let body = pos.saturating_add(head);
            let end = believed.unwrap_or(size);
            if body < end {
                parts.media.push((body, end));
            }
            pos = end;
            continue;
        }
        let Some(end) = end else {
            if parts.media.is_empty() && &kind != b"moov" {
                parts.media.push((pos, size));
            }
            break;
        };
        if &kind == b"ftyp" && FTYP.contains(&len) && parts.ftyp.is_empty() {
            parts.ftyp = read(reader, pos, len);
        } else if &kind == b"moov" && parts.movie.is_none() {
            parts.movie = index(
                reader,
                pos.saturating_add(head),
                end,
                max_index,
                max_samples,
            )?;
        }
        pos = end;
    }
    if parts.movie.is_none()
        && let Some((movie, from, to)) = search(reader, max_index, max_samples)?
    {
        parts.movie = Some(movie);
        // Media of unknown size seems to go on over the index.
        let media = std::mem::take(&mut parts.media).into_iter();
        parts.media = media
            .flat_map(|(start, end)| [(start, end.min(from)), (start.max(to), end)])
            .filter(|(start, end)| start < end)
            .collect();
    }
    Ok(parts)
}

fn known(kind: &[u8; 4]) -> bool {
    KNOWN.contains(&kind) || kind == b"moof"
}

fn fragmented() -> Error {
    Error::Unsupported("it is recorded in fragments, each with its own index".to_owned())
}

/// The index whose body is `from..to`, when it is sound.
fn index(
    reader: &mut Reader<'_>,
    from: u64,
    to: u64,
    max_index: u64,
    max_samples: u64,
) -> Result<Option<Movie>, Error> {
    let len = to.saturating_sub(from);
    if len > max_index {
        return Ok(None);
    }
    match Movie::read(read(reader, from, len), max_samples) {
        Ok(movie) => Ok(Some(movie)),
        Err(Unread::Damaged) => Ok(None),
        Err(Unread::Fragmented) => Err(fragmented()),
    }
}

/// Up to `len` bytes at `pos`.
pub(crate) fn read(reader: &mut Reader<'_>, pos: u64, len: u64) -> Vec<u8> {
    let mut out = Vec::new();
    let end = pos.saturating_add(len);
    let mut at = pos;
    while at < end {
        let left = usize::try_from(end.saturating_sub(at)).unwrap_or(usize::MAX);
        let piece = reader.peek(at, left);
        if piece.is_empty() {
            break;
        }
        out.extend_from_slice(piece);
        at = at.saturating_add(to_u64(piece.len()));
    }
    out
}

/// Looks for an index near the end of the file that no box leads to,
/// because the size of `mdat` was never filled in. Also returns where it
/// starts and ends.
fn search(
    reader: &mut Reader<'_>,
    max_index: u64,
    max_samples: u64,
) -> Result<Option<(Movie, u64, u64)>, Error> {
    let size = reader.size();
    let mut pos = size.saturating_sub(TAIL);
    let mut tries = 0u32;
    while pos < size {
        let window = reader.peek(pos, STEP);
        let len = window.len();
        let place = window.windows(4).position(|bytes| bytes == b"moov");
        reader.spend(to_u64(len));
        let Some(place) = place else {
            if len < 4 {
                break;
            }
            pos = pos.saturating_add(to_u64(len.saturating_sub(3)));
            continue;
        };
        let at = pos.saturating_add(to_u64(place));
        pos = at.saturating_add(4);
        let Some(start) = at.checked_sub(4) else {
            continue;
        };
        let Some((_, head, len)) = header(reader, start) else {
            continue;
        };
        let end = start
            .checked_add(len)
            .filter(|&end| len > head && end <= size);
        // The first box inside is nearly always the movie header.
        let inside = header(reader, at.saturating_add(4));
        if let Some(end) = end
            && head == 8
            && inside.is_some_and(|(kind, _, _)| &kind == b"mvhd")
        {
            let movie = index(
                reader,
                start.saturating_add(head),
                end,
                max_index,
                max_samples,
            )?;
            if let Some(movie) = movie {
                return Ok(Some((movie, start, end)));
            }
            tries = tries.saturating_add(1);
            if tries >= MAX_TRIES {
                break;
            }
        }
    }
    Ok(None)
}
