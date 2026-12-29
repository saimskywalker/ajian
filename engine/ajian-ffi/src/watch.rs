//! Whether a drive still holds the card it was opened with.
//!
//! A Windows handle to a card reader or USB stick goes on reading when the
//! card is swapped, now from the other card. The system counts how often the
//! card changed, but the count is probably also raised when nothing was
//! swapped: a failing stick that starts anew after a bad sector, or a
//! computer that slept. So a new count is a suspicion, and the content
//! decides:
//!
//! - When the drive is opened, the size and some sectors are remembered: the
//!   start of the disk and of its volumes, and places spread over all of it.
//! - A count that is the same before and after a read proves that no card was
//!   changed meanwhile. Otherwise what was read is thrown away, the size and
//!   the remembered sectors are read again, and only then the read is
//!   repeated.
//!
//! **Which way it errs.** Never mixing two cards comes first:
//!
//! - One sector that reads differently makes it another card, even when the
//!   rest agrees. A program that writes to the card during the scan can
//!   cause that together with a restart; the scan then ends too early. The
//!   marks that Windows itself sets in a boot sector are left out.
//! - Sectors that agree only count when at least one is unlikely to be the
//!   same on another card: a serial number, or data as varied as a photo.
//!   A card without any, such as an empty one, counts as changed at once.
//! - Sectors that cannot be read say nothing. When too little is left to
//!   decide, that read fails and the next one asks again with other places;
//!   nothing unproven is given out. After [`MAX_TOO_LITTLE`] times in a row
//!   the drive counts as gone: it does not answer in any useful way.
//!
//! What stays possible is a card that is equal in every sector compared: one
//! written from the same image, or two nearly empty cards that also have the
//! same serial number. For the second case the start of the root folder is
//! compared too, where names and dates of the first files are.
//!
//! All reads here go below the cache of the app. That Windows and the reader
//! do not answer them from a memory of their own is assumed, not tested.

use std::io;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use ajian_io::{Aligned, ReadAt};

use crate::jobs::lock;

/// What the system says about the card in the drive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Count {
    /// There is one, and this is how often it was changed.
    Is(u32),
    /// Not now. An empty reader says so, and one that is starting.
    NotReady,
    /// "The media has changed", without a count. The drive may only have
    /// started anew.
    Changed,
    /// The drive or its card has gone.
    Gone,
    /// No answer that says anything.
    Failed(String),
}

/// The drive, as far as it can be asked about its card.
pub(crate) trait Reader: Send + Sync {
    fn count(&self) -> Count;

    /// The size of the disk now, in bytes.
    fn size(&self) -> Option<u64>;

    /// What `error`, from a read, says about the card.
    fn count_of_error(&self, error: &io::Error) -> Count;

    /// Waits a moment before the same question is asked again;
    /// [`READY_TRIES`] of these are a few seconds.
    fn pause(&self);
}

/// How often a drive is asked before "not ready" means that it is empty.
pub(crate) const READY_TRIES: u32 = 16;

/// How often in one question it may say that the media has changed.
pub(crate) const CHANGED_TRIES: u32 = 4;

/// Why a read gave nothing.
#[derive(Debug)]
pub(crate) enum Stop {
    /// The card is another one, or there is none.
    Gone,
    /// Only this read failed; which card it is could not be said.
    Unsure(String),
    /// Only this read failed, as the drive says.
    Read(ajian_io::Error),
}

/// How many places spread over the disk are remembered.
const SPREAD: u64 = 12;

/// How many remembered places may turn out to be unreadable before one
/// comparison tries no more: each can take a failing drive several seconds.
const MAX_UNREADABLE: usize = 4;

/// How many comparisons in a row may find too little to decide.
const MAX_TOO_LITTLE: u32 = 5;

/// How often the comparison starts again because the count rose meanwhile.
const ROUNDS: usize = 8;

/// How often a read is tried while the drive keeps starting anew, and how
/// often one that fails by itself.
const TRIES: u32 = 4;
const TRIES_FAILING: u32 = 2;

const STARTS_ANEW: &str = "the drive keeps starting anew";

/// A block remembered from the opening.
#[derive(Debug)]
struct Sample {
    offset: u64,
    kind: Kind,
    data: Vec<u8>,
    /// Whether another card is unlikely to have the same here.
    telling: bool,
}

/// What a block holds, as far as something in it changes in use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Plain,
    /// The root folder of a FAT volume, and of an exFAT one.
    FatFolder,
    ExfatFolder,
}

/// What is known of the card that was opened.
#[derive(Debug, Default)]
struct Known {
    /// The count that belongs to it,
    count: u32,
    /// and how many of the [`Watch::doubts`] have been cleared.
    cleared: u32,
    /// Remembered places that could not be read any more.
    unreadable: Vec<u64>,
    /// How many comparisons in a row found too little.
    too_little: u32,
}

impl Known {
    const fn seen(&self) -> Seen {
        (self.count, self.cleared)
    }
}

/// A count, and how many doubts there were by then.
type Seen = (u32, u32);

/// Watches the card of one drive.
pub(crate) struct Watch {
    reader: Box<dyn Reader>,
    size: u64,
    block: usize,
    known: Mutex<Known>,
    /// How often the drive said that the media has changed. Counted here
    /// because one that says so need not raise its own count.
    doubts: AtomicU32,
    samples: Vec<Sample>,
}

impl Watch {
    /// Remembers what the card in `drive` looks like. `count` is the one the
    /// card had when it was chosen, and `block` the size of its sectors.
    pub(crate) fn new(
        reader: Box<dyn Reader>,
        drive: &dyn ReadAt,
        block: usize,
        count: u32,
    ) -> Result<Self, Stop> {
        let mut watch = Self {
            reader,
            size: drive.size(),
            block,
            known: Mutex::new(Known {
                count,
                ..Known::default()
            }),
            doubts: AtomicU32::new(0),
            samples: Vec::new(),
        };
        // The spread ones first: on a stick whose first sector is the bad
        // one, they are what the rest is judged by.
        let spread: Vec<u64> = (1..=SPREAD).filter_map(|n| watch.spread(n)).collect();
        for offset in spread {
            watch.remember(drive, offset, Kind::Plain, |_| true)?;
        }
        let first = watch.remember(drive, 0, Kind::Plain, |_| true)?;
        if let Some((at, kind)) = first.as_deref().and_then(|data| watch.root(data, 0)) {
            watch.remember(drive, at, kind, |_| true)?;
        }
        for offset in watch.starts(first.as_deref()) {
            // What else may lie there, such as a list of free space, changes
            // while the card is in use.
            let start = watch.remember(drive, offset, Kind::Plain, has_serial)?;
            let root = start.as_deref().and_then(|data| watch.root(data, offset));
            if let Some((at, kind)) = root {
                watch.remember(drive, at, kind, |_| true)?;
            }
        }
        Ok(watch)
    }

    /// The `n`th of the places spread over the disk.
    fn spread(&self, n: u64) -> Option<u64> {
        let block = u64::try_from(self.block).ok()?;
        let part = self.size.checked_div(SPREAD.checked_add(1)?)?;
        let at = part.checked_mul(n)?;
        at.checked_sub(at.checked_rem(block)?)
    }

    /// Where the table of a GPT disk and the volumes of `first`, the first
    /// sector, start; and where they usually do, in case it is unreadable.
    fn starts(&self, first: Option<&[u8]>) -> Vec<u64> {
        let block = u64::try_from(self.block).unwrap_or(0);
        let table = first.filter(|data| is_boot(data));
        let listed = (0..4usize).filter_map(|n| {
            let at = n.checked_mul(16)?.checked_add(446 + 8)?;
            let start = table?.get(at..)?.first_chunk::<4>()?;
            u64::from(u32::from_le_bytes(*start)).checked_mul(block)
        });
        let usual = [1u64 << 20, 4 << 20, 16 << 20, 32 << 20];
        let mut out: Vec<u64> = std::iter::once(block).chain(listed).chain(usual).collect();
        out.sort_unstable();
        out.dedup();
        out.retain(|at| *at > 0 && *at < self.size && at.checked_rem(block) == Some(0));
        out
    }

    /// Where the root folder starts of the FAT or exFAT volume with the boot
    /// sector `boot`, which lies at `start`.
    fn root(&self, boot: &[u8], start: u64) -> Option<(u64, Kind)> {
        let short = |at: usize| {
            let bytes = boot.get(at..)?.first_chunk::<2>()?;
            Some(u64::from(u16::from_le_bytes(*bytes)))
        };
        let long = |at: usize| {
            let bytes = boot.get(at..)?.first_chunk::<4>()?;
            Some(u64::from(u32::from_le_bytes(*bytes)))
        };
        let byte = |at: usize| boot.get(at).copied();
        if !is_boot(boot) {
            return None;
        }
        let (offset, kind) = if has(boot, 3, b"EXFAT   ") {
            let cluster = 1u64.checked_shl(u32::from(byte(109)?))?;
            let sectors = long(96)?.checked_sub(2)?.checked_mul(cluster)?;
            let sectors = long(88)?.checked_add(sectors)?;
            let sector = 1u64.checked_shl(u32::from(byte(108)?))?;
            (sectors.checked_mul(sector)?, Kind::ExfatFolder)
        } else if has(boot, 82, b"FAT32") || has(boot, 54, b"FAT") {
            let wide = has(boot, 82, b"FAT32");
            let table = if wide { long(36)? } else { short(22)? };
            let tables = u64::from(byte(16)?).checked_mul(table)?;
            let mut sectors = short(14)?.checked_add(tables)?;
            if wide {
                let clusters = long(44)?.checked_sub(2)?;
                sectors = sectors.checked_add(clusters.checked_mul(u64::from(byte(13)?))?)?;
            }
            (sectors.checked_mul(short(11)?)?, Kind::FatFolder)
        } else {
            return None;
        };
        let at = start.checked_add(offset)?;
        let whole = at.checked_rem(u64::try_from(self.block).ok()?) == Some(0);
        (whole && at > start && at < self.size).then_some((at, kind))
    }

    /// Reads the block at `offset` and keeps it when `wanted`. A block that
    /// cannot be read is left out.
    fn remember(
        &mut self,
        drive: &dyn ReadAt,
        offset: u64,
        kind: Kind,
        wanted: fn(&[u8]) -> bool,
    ) -> Result<Option<Vec<u8>>, Stop> {
        for _ in 0..TRIES_FAILING {
            let before = lock(&self.known).seen();
            let data = self.block_at(drive, offset, kind);
            if self.look()? != before {
                if !self.samples.iter().any(|sample| sample.telling) {
                    // Maybe a restart, maybe another card than was chosen.
                    return Err(Stop::Unsure(
                        "the drive started anew while it was being opened".to_owned(),
                    ));
                }
                self.settle(drive)?;
                continue;
            }
            let data = match data {
                Block::Data(data) => Some(data),
                Block::Unreadable => None,
                Block::Restarted => continue,
            };
            if let Some(data) = data.as_ref().filter(|data| wanted(data))
                && !self.samples.iter().any(|sample| sample.offset == offset)
            {
                self.samples.push(Sample {
                    offset,
                    kind,
                    telling: is_telling(data),
                    data: data.clone(),
                });
            }
            return Ok(data);
        }
        Ok(None)
    }

    /// The block at `offset` now, without what changes in use.
    fn block_at(&self, drive: &dyn ReadAt, offset: u64, kind: Kind) -> Block {
        let mut data = vec![0u8; self.block];
        // Like every other read, through a buffer that starts where the
        // drive wants it to.
        match Aligned::new(drive, self.block).read_at(offset, &mut data) {
            Ok(read) if read == data.len() => {
                blank_marks(&mut data);
                blank_dates(&mut data, kind);
                Block::Data(data)
            }
            Err(error) if self.is_restart(&error) => Block::Restarted,
            _ => Block::Unreadable,
        }
    }

    /// Whether `error` says something about the drive or its card and not
    /// about the place that was read.
    fn is_restart(&self, error: &ajian_io::Error) -> bool {
        let ajian_io::Error::Read { source, .. } = error else {
            return false;
        };
        match self.reader.count_of_error(source) {
            Count::Changed => {
                self.doubt();
                true
            }
            Count::NotReady => true,
            _ => false,
        }
    }

    fn doubt(&self) {
        self.doubts.fetch_add(1, Ordering::AcqRel);
    }

    /// The count now, and the doubts until then. Waits a little for a drive
    /// that is not ready or gives no count.
    fn look(&self) -> Result<Seen, Stop> {
        let mut changed = 0u32;
        for number in 0..READY_TRIES {
            if number > 0 {
                self.reader.pause();
            }
            match self.reader.count() {
                Count::Is(count) => return Ok((count, self.doubts.load(Ordering::Acquire))),
                Count::NotReady => {}
                Count::Changed => {
                    self.doubt();
                    changed = changed.saturating_add(1);
                    if changed >= CHANGED_TRIES {
                        return Err(Stop::Unsure(STARTS_ANEW.to_owned()));
                    }
                }
                Count::Gone => return Err(Stop::Gone),
                Count::Failed(why) => return Err(Stop::Unsure(why)),
            }
        }
        Err(Stop::Gone)
    }

    /// Reads from `drive`, but only from the card it was opened with.
    pub(crate) fn read_at(
        &self,
        drive: &dyn ReadAt,
        offset: u64,
        buf: &mut [u8],
    ) -> Result<usize, Stop> {
        for number in 1..=TRIES {
            let before = lock(&self.known).seen();
            let result = drive.read_at(offset, buf);
            let restart = result.as_ref().is_err_and(|error| self.is_restart(error));
            let now = match (self.look(), result) {
                (Ok(now), result) => {
                    // No card was changed between the two counts.
                    if now == before && !restart {
                        return result.map_err(Stop::Read);
                    }
                    if now != before {
                        self.settle(drive)?;
                    }
                    result
                }
                // The drive itself said more.
                (Err(Stop::Unsure(_)), Err(error)) if !restart => return Err(Stop::Read(error)),
                (Err(stop), _) => return Err(stop),
            };
            // The card is the right one, so the error is about this place.
            if let Err(error) = now
                && !restart
                && number >= TRIES_FAILING
            {
                return Err(Stop::Read(error));
            }
        }
        Err(Stop::Unsure(STARTS_ANEW.to_owned()))
    }

    /// Makes certain that the card is the one that was opened, whatever the
    /// count says by now.
    pub(crate) fn settle(&self, drive: &dyn ReadAt) -> Result<(), Stop> {
        let mut known = lock(&self.known);
        let mut now = self.look()?;
        if now == known.seen() {
            return Ok(());
        }
        if !self.samples.iter().any(|sample| sample.telling) {
            return Err(Stop::Gone);
        }
        let mut failed = 0usize;
        for _ in 0..ROUNDS {
            match self.compare(drive, now, &mut known.unreadable, &mut failed)? {
                Compared::Same => {
                    (known.count, known.cleared) = now;
                    known.too_little = 0;
                    return Ok(());
                }
                Compared::TooLittle => return Err(self.too_little(&mut known, failed)),
                Compared::Changed(seen) => now = seen,
            }
        }
        Err(Stop::Unsure(STARTS_ANEW.to_owned()))
    }

    /// Notes that a comparison in which `failed` places turned out to be
    /// unreadable decided nothing.
    fn too_little(&self, known: &mut Known, failed: usize) -> Stop {
        known.too_little = known.too_little.saturating_add(1);
        if known.too_little >= MAX_TOO_LITTLE {
            return Stop::Gone;
        }
        let left = self
            .samples
            .iter()
            .any(|sample| sample.telling && !known.unreadable.contains(&sample.offset));
        // Nothing else to try: maybe the first ones can be read again.
        if !left || failed == 0 {
            known.unreadable.clear();
        }
        Stop::Unsure("too little of the drive can be read to know its card".to_owned())
    }

    /// Compares size and samples while the count stays `now`. Leaves out the
    /// places in `unreadable`; adds to them, and counts in `failed` how many.
    fn compare(
        &self,
        drive: &dyn ReadAt,
        now: Seen,
        unreadable: &mut Vec<u64>,
        failed: &mut usize,
    ) -> Result<Compared, Stop> {
        match self.reader.size() {
            Some(size) if size == self.size => {}
            Some(_) => return Err(Stop::Gone),
            None => return Ok(Compared::TooLittle),
        }
        let mut telling = 0u32;
        for sample in &self.samples {
            if unreadable.contains(&sample.offset) {
                continue;
            }
            if *failed > MAX_UNREADABLE {
                break;
            }
            let data = self.block_at(drive, sample.offset, sample.kind);
            if matches!(data, Block::Unreadable) {
                unreadable.push(sample.offset);
                *failed = failed.saturating_add(1);
            }
            let seen = self.look()?;
            if seen != now || matches!(data, Block::Restarted) {
                return Ok(Compared::Changed(seen));
            }
            match data {
                Block::Data(data) if data != sample.data => return Err(Stop::Gone),
                Block::Data(_) if sample.telling => telling = telling.saturating_add(1),
                _ => {}
            }
        }
        // With places left out, one that agrees is not enough.
        let needed = if unreadable.len() > MAX_UNREADABLE {
            2
        } else {
            1
        };
        Ok(if telling >= needed {
            Compared::Same
        } else {
            Compared::TooLittle
        })
    }
}

enum Compared {
    Same,
    TooLittle,
    /// The drive started anew meanwhile; this is what it says now.
    Changed(Seen),
}

/// A block of the drive.
enum Block {
    Data(Vec<u8>),
    Unreadable,
    /// The drive started anew, which says nothing about the block.
    Restarted,
}

/// Whether `data` ends as a partition table or a boot sector does.
fn is_boot(data: &[u8]) -> bool {
    data.get(510..512) == Some(&[0x55, 0xAA])
}

fn has(data: &[u8], at: usize, text: &[u8]) -> bool {
    data.get(at..).is_some_and(|rest| rest.starts_with(text))
}

/// Blanks what Windows changes in a boot sector while a card is in use: the
/// marks for "not closed properly", and how full it is.
fn blank_marks(data: &mut [u8]) {
    if !is_boot(data) {
        return;
    }
    let marks: &[usize] = if has(data, 3, b"EXFAT   ") {
        &[106, 107, 112]
    } else if has(data, 82, b"FAT32") {
        &[0x41]
    } else if has(data, 54, b"FAT") {
        &[0x25]
    } else {
        &[]
    };
    for at in marks {
        if let Some(byte) = data.get_mut(*at) {
            *byte = 0;
        }
    }
}

/// Blanks the dates of the last access in a folder: looking at a file is
/// enough to change them. In exFAT a checksum covers them.
fn blank_dates(data: &mut [u8], kind: Kind) {
    let places: &[usize] = match kind {
        Kind::Plain => return,
        Kind::FatFolder => &[18, 19],
        Kind::ExfatFolder => &[2, 3, 16, 17, 18, 19, 24],
    };
    for entry in data.chunks_exact_mut(32) {
        let dated = match kind {
            // Not a part of a long name.
            Kind::FatFolder => entry.get(11) != Some(&0x0F),
            _ => entry.first() == Some(&0x85),
        };
        for at in places.iter().filter(|_| dated) {
            if let Some(byte) = entry.get_mut(*at) {
                *byte = 0;
            }
        }
    }
}

/// Whether `data` holds a serial number that is not zero: of a GPT disk, of
/// a volume, or the one Windows gives a disk with a partition table.
fn has_serial(data: &[u8]) -> bool {
    let place = if has(data, 0, b"EFI PART") {
        56..72
    } else if !is_boot(data) {
        return false;
    } else if has(data, 3, b"EXFAT   ") {
        100..104
    } else if has(data, 3, b"NTFS    ") {
        72..80
    } else if has(data, 82, b"FAT32") {
        67..71
    } else if has(data, 54, b"FAT") {
        39..43
    } else {
        440..444
    };
    data.get(place)
        .is_some_and(|serial| serial.iter().any(|byte| *byte != 0))
}

/// Whether another card is unlikely to have `data` in the same place.
fn is_telling(data: &[u8]) -> bool {
    /// Compressed data has over 200 different bytes in a sector; text,
    /// tables and filling have far fewer.
    const VARIED: usize = 128;

    let mut seen = [false; 256];
    for byte in data {
        if let Some(seen) = seen.get_mut(usize::from(*byte)) {
            *seen = true;
        }
    }
    has_serial(data) || seen.iter().filter(|seen| **seen).count() >= VARIED
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::VecDeque;
    use std::sync::Arc;

    use super::*;

    const BLOCK: usize = 512;
    const SIZE: usize = 64 * 1024;

    /// A card reader that does what it is told.
    #[derive(Default)]
    pub(crate) struct Fake {
        pub(crate) card: Vec<u8>,
        pub(crate) count: u32,
        /// Sectors that cannot be read.
        pub(crate) bad: Vec<usize>,
        /// Whether a bad sector makes it start anew, which raises the count.
        pub(crate) restarts: bool,
        /// Answers to give before the true count.
        pub(crate) answers: VecDeque<Count>,
        /// A card to put in during the next read, before its data comes.
        pub(crate) next: Option<Vec<u8>>,
        /// Reads that fail with [`RESTARTED`].
        restarted: u32,
        pauses: u32,
        reads: usize,
    }

    /// Stands for the error of a drive that was started anew.
    const RESTARTED: i32 = 1110;

    #[derive(Clone)]
    pub(crate) struct Slot(pub(crate) Arc<Mutex<Fake>>);

    impl Slot {
        pub(crate) fn new(card: Vec<u8>) -> Self {
            Self(Arc::new(Mutex::new(Fake {
                card,
                ..Fake::default()
            })))
        }

        pub(crate) fn set(&self, change: impl FnOnce(&mut Fake)) {
            change(&mut lock(&self.0));
        }
    }

    impl ReadAt for Slot {
        fn read_at(&self, offset: u64, buf: &mut [u8]) -> ajian_io::Result<usize> {
            let mut fake = lock(&self.0);
            fake.reads += 1;
            if let Some(card) = fake.next.take() {
                fake.card = card;
                fake.count += 1;
            }
            let failed = |code| {
                Err(ajian_io::Error::Read {
                    offset,
                    source: io::Error::from_raw_os_error(code),
                })
            };
            if fake.restarted > 0 {
                fake.restarted -= 1;
                return failed(RESTARTED);
            }
            let start = usize::try_from(offset).unwrap();
            let end = (start + buf.len()).min(fake.card.len());
            if fake.bad.iter().any(|at| (start..end).contains(at)) {
                fake.count += u32::from(fake.restarts);
                return failed(23);
            }
            buf[..end - start].copy_from_slice(&fake.card[start..end]);
            Ok(end - start)
        }

        fn size(&self) -> u64 {
            u64::try_from(lock(&self.0).card.len()).unwrap()
        }
    }

    impl Reader for Slot {
        fn count(&self) -> Count {
            let mut fake = lock(&self.0);
            let count = fake.count;
            fake.answers.pop_front().unwrap_or(Count::Is(count))
        }

        fn size(&self) -> Option<u64> {
            Some(ReadAt::size(self))
        }

        fn count_of_error(&self, error: &io::Error) -> Count {
            match error.raw_os_error() {
                Some(RESTARTED) => Count::Changed,
                _ => Count::Failed(error.to_string()),
            }
        }

        fn pause(&self) {
            lock(&self.0).pauses += 1;
        }
    }

    /// Data as varied as a photo, another one for every `seed`.
    fn photo(seed: u32, len: usize) -> Vec<u8> {
        let mut state = seed.wrapping_mul(0x9E37_79B9) | 1;
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state.to_le_bytes()[1]
            })
            .collect()
    }

    /// A FAT32 card without a partition table, with `serial` and nothing
    /// else on it.
    pub(crate) fn empty_card(serial: u8) -> Vec<u8> {
        let mut card = vec![0u8; SIZE];
        card[82..87].copy_from_slice(b"FAT32");
        card[67..71].fill(serial);
        card[510..512].copy_from_slice(&[0x55, 0xAA]);
        card
    }

    fn card(seed: u32) -> Vec<u8> {
        let mut card = photo(seed, SIZE);
        card[..4096].copy_from_slice(&empty_card(9)[..4096]);
        card
    }

    fn watch(slot: &Slot) -> Watch {
        let count = lock(&slot.0).count;
        Watch::new(Box::new(slot.clone()), slot, BLOCK, count).unwrap()
    }

    /// One sector in the middle.
    fn read(watch: &Watch, slot: &Slot) -> Result<Vec<u8>, Stop> {
        let mut buf = vec![0u8; BLOCK];
        watch.read_at(slot, 8192, &mut buf).map(|_| buf)
    }

    #[test]
    fn the_same_card_goes_on_after_a_restart() {
        let slot = Slot::new(card(1));
        let watch = watch(&slot);
        slot.set(|fake| fake.count += 1);
        assert_eq!(read(&watch, &slot).unwrap(), card(1)[8192..8192 + BLOCK]);
        assert_eq!(lock(&watch.known).count, 1);
        // Settled: from now on a read is one read again.
        let before = lock(&slot.0).reads;
        read(&watch, &slot).unwrap();
        assert_eq!(lock(&slot.0).reads, before + 1);
        // The read itself may say so, and the count not have moved.
        slot.set(|fake| fake.restarted = 1);
        assert_eq!(read(&watch, &slot).unwrap(), card(1)[8192..8192 + BLOCK]);
    }

    #[test]
    fn nothing_of_another_card_is_given_out() {
        for other in [
            card(2),
            // The same but for its size, and but for its serial number.
            [card(1), vec![0u8; BLOCK]].concat(),
            [&empty_card(8)[..4096], &card(1)[4096..]].concat(),
            vec![0u8; SIZE],
        ] {
            let slot = Slot::new(card(1));
            let watch = watch(&slot);
            slot.set(|fake| {
                fake.card = other;
                fake.count += 1;
            });
            assert!(matches!(read(&watch, &slot), Err(Stop::Gone)));
            // And it stays that way.
            assert!(matches!(watch.settle(&slot), Err(Stop::Gone)));
        }
        // Swapped while a read is under way.
        let slot = Slot::new(card(1));
        let watch = watch(&slot);
        slot.set(|fake| fake.next = Some(card(2)));
        assert!(matches!(read(&watch, &slot), Err(Stop::Gone)));
    }

    #[test]
    fn an_empty_card_is_known_by_its_serial_number_only() {
        let slot = Slot::new(empty_card(5));
        let watched = watch(&slot);
        slot.set(|fake| fake.count += 1);
        assert!(read(&watched, &slot).is_ok());
        slot.set(|fake| {
            fake.card = empty_card(6);
            fake.count += 1;
        });
        assert!(matches!(read(&watched, &slot), Err(Stop::Gone)));
        // Nothing but zeros, or a serial number of zero: another such card
        // would look the same, so a new count is enough.
        for blank in [vec![0u8; SIZE], vec![0xFF; SIZE], empty_card(0)] {
            let slot = Slot::new(blank);
            let watched = watch(&slot);
            assert!(read(&watched, &slot).is_ok());
            slot.set(|fake| fake.count += 1);
            assert!(matches!(read(&watched, &slot), Err(Stop::Gone)));
        }
    }

    #[test]
    fn marks_that_windows_sets_make_no_other_card() {
        let slot = Slot::new(card(1));
        let watch = watch(&slot);
        slot.set(|fake| {
            fake.card[0x41] = 1;
            fake.count += 1;
        });
        assert!(read(&watch, &slot).is_ok());
    }

    #[test]
    fn a_failing_stick_that_restarts_at_a_bad_sector_is_read_on() {
        let slot = Slot::new(card(1));
        // The first sector is bad from the start, and one in the middle.
        slot.set(|fake| {
            fake.bad = vec![0, 8192];
            fake.restarts = true;
        });
        let watch = watch(&slot);
        for _ in 0..3 {
            assert!(matches!(read(&watch, &slot), Err(Stop::Read(_))));
            let mut buf = vec![0u8; BLOCK];
            assert_eq!(watch.read_at(&slot, 16384, &mut buf).unwrap(), BLOCK);
            assert_eq!(buf, card(1)[16384..16384 + BLOCK]);
        }
        // Some of the remembered places fail as well, one after the other.
        let places: Vec<usize> = watch
            .samples
            .iter()
            .map(|sample| usize::try_from(sample.offset).unwrap())
            .collect();
        slot.set(|fake| {
            fake.bad.extend(&places[..3]);
            fake.count += 1;
        });
        assert!(watch.settle(&slot).is_ok());
    }

    #[test]
    fn unreadable_places_decide_nothing_alone() {
        let slot = Slot::new(card(1));
        let watch = watch(&slot);
        let places: Vec<usize> = watch
            .samples
            .iter()
            .map(|sample| usize::try_from(sample.offset).unwrap())
            .collect();
        slot.set(|fake| {
            fake.bad = places;
            fake.count += 1;
        });
        let before = lock(&slot.0).reads;
        assert!(matches!(read(&watch, &slot), Err(Stop::Unsure(_))));
        // Neither the same nor gone, and not after many slow reads.
        assert!(lock(&slot.0).reads - before <= MAX_UNREADABLE + 2);
        assert_eq!(lock(&watch.known).count, 0);
        slot.set(|fake| fake.bad.clear());
        assert!(read(&watch, &slot).is_ok());
    }

    #[test]
    fn a_drive_gets_a_few_seconds_to_be_ready() {
        let slot = Slot::new(card(1));
        let watch = watch(&slot);
        slot.set(|fake| fake.answers = vec![Count::NotReady; 5].into());
        assert!(read(&watch, &slot).is_ok());
        assert_eq!(lock(&slot.0).pauses, 5);
        slot.set(|fake| fake.answers = vec![Count::NotReady; 99].into());
        assert!(matches!(read(&watch, &slot), Err(Stop::Gone)));
    }

    #[test]
    fn an_answer_that_says_nothing_fails_the_read_only() {
        let slot = Slot::new(card(1));
        let watch = watch(&slot);
        slot.set(|fake| fake.answers = vec![Count::Failed("busy".to_owned())].into());
        assert!(matches!(read(&watch, &slot), Err(Stop::Unsure(_))));
        assert!(read(&watch, &slot).is_ok());
        slot.set(|fake| fake.answers = vec![Count::Gone].into());
        assert!(matches!(read(&watch, &slot), Err(Stop::Gone)));
    }

    #[test]
    fn a_drive_that_never_settles_gives_nothing_and_is_not_given_up() {
        let slot = Slot::new(card(1));
        let watch = watch(&slot);
        slot.set(|fake| fake.restarted = u32::MAX);
        assert!(matches!(read(&watch, &slot), Err(Stop::Unsure(_))));
        // The count rises with every question.
        slot.set(|fake| {
            fake.restarted = 0;
            fake.answers = (1..200).map(Count::Is).collect();
        });
        assert!(matches!(read(&watch, &slot), Err(Stop::Unsure(_))));
    }

    #[test]
    fn a_change_without_a_count_is_only_a_suspicion() {
        // Said once by the question or by a read, while the count stays.
        let by_question = |fake: &mut Fake| fake.answers = vec![Count::Changed].into();
        let by_read = |fake: &mut Fake| fake.restarted = 1;
        for say in [by_question as fn(&mut Fake), by_read] {
            let slot = Slot::new(card(1));
            let watched = watch(&slot);
            let before = lock(&slot.0).reads;
            slot.set(say);
            assert_eq!(read(&watched, &slot).unwrap(), card(1)[8192..8192 + BLOCK]);
            // It was looked into, and is settled.
            assert!(lock(&slot.0).reads - before > watched.samples.len());
            let before = lock(&slot.0).reads;
            read(&watched, &slot).unwrap();
            assert_eq!(lock(&slot.0).reads, before + 1);
            // Another card is found out although its count is the same.
            slot.set(|fake| fake.card = card(2));
            slot.set(say);
            assert!(matches!(read(&watched, &slot), Err(Stop::Gone)));
        }
        // One that never says anything else: no data, and not given up.
        let slot = Slot::new(card(1));
        let watched = watch(&slot);
        slot.set(|fake| fake.answers = vec![Count::Changed; 99].into());
        assert!(matches!(read(&watched, &slot), Err(Stop::Unsure(_))));
        assert_eq!(lock(&slot.0).answers.len(), 99 - 4);
        slot.set(|fake| fake.answers.clear());
        assert!(read(&watched, &slot).is_ok());
    }

    #[test]
    fn unreadable_places_are_not_tried_every_time() {
        let slot = Slot::new(card(1));
        let watched = watch(&slot);
        let places: Vec<usize> = watched
            .samples
            .iter()
            .map(|sample| usize::try_from(sample.offset).unwrap())
            .collect();
        slot.set(|fake| {
            fake.bad = places[..9].to_vec();
            fake.count += 1;
        });
        // Five slow places decide nothing; the next time others are tried,
        // and after that the bad ones not at all.
        for (reads, settled) in [
            (5, false),
            (places.len() - 5, true),
            (places.len() - 9, true),
        ] {
            let before = lock(&slot.0).reads;
            assert_eq!(watched.settle(&slot).is_ok(), settled);
            assert_eq!(lock(&slot.0).reads - before, reads);
            slot.set(|fake| fake.count += u32::from(settled));
        }
        // Nothing can be read any more: a few times, and then it is over.
        slot.set(|fake| {
            fake.bad = places;
            fake.count += 1;
        });
        for _ in 1..MAX_TOO_LITTLE {
            assert!(matches!(watched.settle(&slot), Err(Stop::Unsure(_))));
        }
        assert!(matches!(watched.settle(&slot), Err(Stop::Gone)));
    }

    /// An empty FAT32 card whose root folder starts at sector 40 and holds
    /// one entry, called `name`.
    fn card_with_root(name: u8) -> Vec<u8> {
        let mut card = empty_card(5);
        card[11..13].copy_from_slice(&512u16.to_le_bytes());
        card[13] = 1;
        card[14] = 32;
        card[16] = 2;
        card[36] = 4;
        card[44] = 2;
        card[40 * BLOCK] = name;
        card
    }

    #[test]
    fn the_root_folder_tells_nearly_empty_cards_apart() {
        let slot = Slot::new(card_with_root(b'A'));
        let watched = watch(&slot);
        // Only looked at: the date of the last access.
        slot.set(|fake| {
            fake.card[40 * BLOCK + 18] = 9;
            fake.count += 1;
        });
        assert!(read(&watched, &slot).is_ok());
        slot.set(|fake| {
            fake.card = card_with_root(b'B');
            fake.count += 1;
        });
        assert!(matches!(read(&watched, &slot), Err(Stop::Gone)));
    }

    #[test]
    fn root_folders_are_found_for_every_kind_and_never_outside() {
        let watched = watch(&Slot::new(card(1)));
        let mut exfat = vec![0u8; BLOCK];
        exfat[3..11].copy_from_slice(b"EXFAT   ");
        exfat[88] = 16;
        exfat[96] = 4;
        exfat[108] = 9;
        exfat[109] = 3;
        exfat[510..].copy_from_slice(&[0x55, 0xAA]);
        let at = u64::try_from((16 + 2 * 8) * BLOCK).unwrap();
        assert_eq!(watched.root(&exfat, 0), Some((at, Kind::ExfatFolder)));
        assert_eq!(
            watched.root(&exfat, 512),
            Some((at + 512, Kind::ExfatFolder))
        );
        let mut fat16 = vec![0u8; BLOCK];
        fat16[54..57].copy_from_slice(b"FAT");
        fat16[12] = 2;
        fat16[14] = 1;
        fat16[16] = 2;
        fat16[22] = 7;
        fat16[510..].copy_from_slice(&[0x55, 0xAA]);
        assert_eq!(watched.root(&fat16, 0), Some((15 * 512, Kind::FatFolder)));
        // Numbers that make no sense, in every field.
        for mut boot in [exfat, fat16, card_with_root(1)[..BLOCK].to_vec()] {
            for at in (0..BLOCK - 2).filter(|at| !(3..11).contains(at) && !(54..90).contains(at)) {
                boot[at] = 0xFF;
            }
            assert_eq!(watched.root(&boot, u64::MAX), None);
            assert_eq!(watched.root(&boot, 0), None);
        }
        // The last access in exFAT, and nothing else.
        let mut entry = vec![0x85u8; 32];
        blank_dates(&mut entry, Kind::ExfatFolder);
        assert_eq!(entry.iter().filter(|byte| **byte == 0).count(), 7);
    }

    #[test]
    fn a_restart_before_anything_is_known_fails_the_opening() {
        let slot = Slot::new(card(1));
        let opened = Watch::new(Box::new(slot.clone()), &slot, BLOCK, 7);
        assert!(matches!(opened, Err(Stop::Unsure(_))));
    }

    #[test]
    fn volumes_are_found_by_the_partition_table() {
        let mut disk = vec![0u8; SIZE];
        disk[446 + 8] = 64;
        disk[510..512].copy_from_slice(&[0x55, 0xAA]);
        let at = 64 * BLOCK;
        disk[at..at + BLOCK].copy_from_slice(&empty_card(3)[..BLOCK]);
        let watch = watch(&Slot::new(disk));
        let telling: Vec<u64> = watch
            .samples
            .iter()
            .filter(|sample| sample.telling)
            .map(|sample| sample.offset)
            .collect();
        assert_eq!(telling, [u64::try_from(at).unwrap()]);
    }
}
