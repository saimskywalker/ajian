//! Saving what can be read of files on bad places.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use ajian_core::rescue::{Damaged, Effort, Guard, Rescued, restore_in_part};
use ajian_core::{Error, Namer};
use ajian_io::ReadAt;
use ajian_model::{Extent, FoundItem, Origin, Provenance, Sourced, State};

const KIB: u64 = 1024;
const MIB: u64 = 1024 * KIB;

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("ajian-rescue-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    /// The names of all files, wherever they are.
    fn files(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A drive with bad places. Each gives an error the first `times` that
/// something in it is asked for.
struct Failing {
    data: Vec<u8>,
    bad: Mutex<Vec<(Range<u64>, u32)>>,
    failed: Mutex<Vec<(u64, u64)>>,
}

impl Failing {
    fn new(size: u64, bad: &[Range<u64>]) -> Self {
        Self::for_a_while(size, bad, u32::MAX)
    }

    fn for_a_while(size: u64, bad: &[Range<u64>], times: u32) -> Self {
        Self {
            // No zero in it, so a gap cannot pass for data.
            data: (0..size).map(|i| (i * 31 % 251) as u8 + 1).collect(),
            bad: Mutex::new(bad.iter().map(|range| (range.clone(), times)).collect()),
            failed: Mutex::default(),
        }
    }
}

impl ReadAt for Failing {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> ajian_io::Result<usize> {
        let end = offset + buf.len() as u64;
        for (range, times) in self.bad.lock().unwrap().iter_mut() {
            if offset < range.end && range.start < end && *times > 0 {
                *times -= 1;
                self.failed.lock().unwrap().push((offset, end));
                return Err(ajian_io::Error::Read {
                    offset,
                    source: std::io::Error::other("bad sector"),
                });
            }
        }
        buf.copy_from_slice(&self.data[offset as usize..end as usize]);
        Ok(buf.len())
    }

    fn size(&self) -> u64 {
        self.data.len() as u64
    }
}

/// Takes every error for a bad place, up to the `limit`th; and stops at the
/// `stop`th question.
struct Judge {
    limit: usize,
    stop: usize,
    asked: usize,
}

const TRUSTING: Judge = Judge {
    limit: usize::MAX,
    stop: usize::MAX,
    asked: 0,
};

impl Guard for Judge {
    fn is_bad_place(&mut self, _: &ajian_io::Error, _: Option<u64>) -> bool {
        let left = self.limit > 0;
        self.limit = self.limit.saturating_sub(1);
        left
    }

    fn go_on(&mut self) -> bool {
        self.asked += 1;
        self.asked < self.stop
    }
}

fn item(size: u64, extents: Vec<Extent>) -> FoundItem {
    let mut item = FoundItem::new(size, extents, Origin::Filesystem, State::Deleted);
    item.name = Some(Sourced::new("a.jpg".to_owned(), Provenance::Filesystem));
    item.modified = Some(Sourced::new(1_700_000_000, Provenance::Filesystem));
    item
}

fn rescue(
    source: &Failing,
    item: &FoundItem,
    folder: &Path,
    mut guard: Judge,
) -> Result<Rescued, Error> {
    let mut namer = Namer::new();
    let whole = namer.path_for(item);
    let file = Damaged {
        item,
        folder,
        volume: None,
        whole: &whole,
        mark: "sebagian",
    };
    let mut effort = Effort::RESTORE;
    restore_in_part(source, file, &mut namer, &mut effort, &mut guard)
}

/// What the file holds when the bytes of the source in `gaps` are missing.
fn expected(source: &Failing, item: &FoundItem, gaps: &[Range<u64>]) -> Vec<u8> {
    let mut out = Vec::new();
    for extent in &item.extents {
        for at in extent.offset..extent.offset + extent.len {
            let missing = gaps.iter().any(|gap| gap.contains(&at));
            out.push(if missing { 0 } else { source.data[at as usize] });
        }
    }
    out.truncate(item.size as usize);
    out
}

#[test]
fn only_what_cannot_be_read_is_missing() {
    let size = 5 * MIB + 1000;
    let base = 12 * KIB;
    let end = base + size;
    // The bad bytes, and what is lost with them: whole sectors of 4 KiB.
    let cases: [(&str, Range<u64>, Range<u64>); 5] = [
        ("start", base..base + 1, base..base + 4 * KIB),
        ("middle", 2 * MIB + 5000..2 * MIB + 5001, {
            2 * MIB + 4 * KIB..2 * MIB + 8 * KIB
        }),
        ("end", end - 1..end, 5 * MIB + 12 * KIB..end),
        ("long", MIB..3 * MIB + 1, MIB..3 * MIB + 4 * KIB),
        ("across", 2 * MIB - 1..2 * MIB + 1, {
            2 * MIB - 4 * KIB..2 * MIB + 4 * KIB
        }),
    ];
    for (name, bad, gap) in cases {
        let dir = TempDir::new(name);
        let source = Failing::new(6 * MIB, std::slice::from_ref(&bad));
        let item = item(size, vec![Extent::new(base, size)]);
        let saved = rescue(&source, &item, &dir.0, TRUSTING).unwrap();
        assert_eq!(saved.missing, gap.end - gap.start, "{name}");
        assert_eq!(saved.start_missing, name == "start", "{name}");
        assert_eq!(dir.files(), ["a (sebagian).jpg"], "{name}");
        assert_eq!(saved.path, dir.0.join("a (sebagian).jpg"));
        let data = fs::read(&saved.path).unwrap();
        assert!(data == expected(&source, &item, &[gap]), "{name}");
        let modified = fs::metadata(&saved.path).unwrap().modified().unwrap();
        let wanted = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        assert_eq!(modified, wanted);
    }
}

#[test]
fn a_file_in_pieces_has_its_gaps_at_the_right_places() {
    let dir = TempDir::new("pieces");
    let bad = [70 * KIB..70 * KIB + 1, 4 * KIB..4 * KIB + 1];
    let source = Failing::new(MIB, &bad);
    // Out of order on the drive, and the last one longer than needed.
    let extents = vec![
        Extent::new(200 * KIB, 20 * KIB),
        Extent::new(64 * KIB, 16 * KIB),
        Extent::new(0, 16 * KIB),
    ];
    let item = item(50 * KIB, extents);
    let saved = rescue(&source, &item, &dir.0, TRUSTING).unwrap();
    assert_eq!((saved.missing, saved.start_missing), (8 * KIB, false));
    let gaps = [68 * KIB..72 * KIB, 4 * KIB..8 * KIB];
    assert!(fs::read(&saved.path).unwrap() == expected(&source, &item, &gaps));
}

#[test]
fn a_place_that_reads_at_the_second_try_leaves_a_whole_file() {
    let dir = TempDir::new("second");
    let source = Failing::for_a_while(3 * MIB, &[MIB + 5..MIB + 6, 0..1], 2);
    let item = item(3 * MIB, vec![Extent::new(0, 3 * MIB)]);
    let saved = rescue(&source, &item, &dir.0, TRUSTING).unwrap();
    assert_eq!((saved.missing, saved.start_missing), (0, false));
    // Without a mark, and without a number.
    assert_eq!(dir.files(), ["a.jpg"]);
    assert!(fs::read(&saved.path).unwrap() == source.data);
}

#[test]
fn a_name_that_is_taken_is_never_replaced() {
    let dir = TempDir::new("taken");
    for name in ["a.jpg", "a (sebagian).jpg", "~ajian-1.tmp"] {
        fs::write(dir.0.join(name), b"mine").unwrap();
    }
    let item = item(MIB, vec![Extent::new(0, MIB)]);
    let bad = [5000..5001, 9000..9001];
    let partial = Failing::new(MIB, &bad);
    let saved = rescue(&partial, &item, &dir.0, TRUSTING).unwrap();
    assert_eq!(saved.path, dir.0.join("a (sebagian) (2).jpg"));
    let whole = Failing::for_a_while(MIB, &bad, 1);
    let saved = rescue(&whole, &item, &dir.0, TRUSTING).unwrap();
    assert_eq!(saved.path, dir.0.join("a (2).jpg"));
    for name in ["a.jpg", "a (sebagian).jpg", "~ajian-1.tmp"] {
        assert_eq!(fs::read(dir.0.join(name)).unwrap(), b"mine");
    }
    assert_eq!(dir.files().len(), 5);
}

#[test]
fn a_file_with_too_little_left_stays_failed() {
    let size = 10 * MIB;
    let whole = item(size, vec![Extent::new(0, size)]);
    for (bad, kept) in [
        (0..size, false),
        (0..5 * MIB, true),
        (0..5 * MIB + 1, false),
        (MIB..size, true),
        (MIB - 1..size, false),
    ] {
        let dir = TempDir::new("little");
        let source = Failing::new(size, std::slice::from_ref(&bad));
        let saved = rescue(&source, &whole, &dir.0, TRUSTING);
        assert_eq!(saved.is_ok(), kept, "{bad:?}");
        if let Err(error) = saved {
            assert!(matches!(error, Error::TooDamaged), "{error}");
        }
        assert_eq!(dir.files().len(), usize::from(kept), "{bad:?}");
    }
}

/// Whatever is not a bad place ends the file, at whichever read it comes,
/// with nothing left: neither a file of zeros nor a half one.
#[test]
fn a_drive_that_leaves_leaves_no_file() {
    let bad = [MIB + 5..MIB + 6, 3 * MIB..3 * MIB + 9000];
    let item = item(4 * MIB, vec![Extent::new(0, 4 * MIB)]);
    let dir = TempDir::new("leaves");
    let complete = Failing::new(4 * MIB, &bad);
    rescue(&complete, &item, &dir.0, TRUSTING).unwrap();
    let failures = complete.failed.lock().unwrap().len();
    assert!(failures > 10);
    for limit in 0..failures {
        let dir = TempDir::new("leaves-at");
        let source = Failing::new(4 * MIB, &bad);
        let guard = Judge { limit, ..TRUSTING };
        let ended = rescue(&source, &item, &dir.0, guard).unwrap_err();
        assert!(matches!(ended, Error::Io(_)), "{ended}");
        assert_eq!(dir.files(), Vec::<String>::new());
        // Nothing is asked of it after that.
        assert_eq!(source.failed.lock().unwrap().len(), limit + 1);
    }
}

#[test]
fn stopping_leaves_no_file() {
    let item = item(4 * MIB, vec![Extent::new(0, 4 * MIB)]);
    for stop in [1, 3, 6, 20, 28, usize::MAX] {
        let dir = TempDir::new("stop");
        let source = Failing::new(4 * MIB, std::slice::from_ref(&(MIB..MIB + 1)));
        let guard = Judge { stop, ..TRUSTING };
        let saved = rescue(&source, &item, &dir.0, guard);
        if stop == usize::MAX {
            assert!(saved.is_ok());
        } else {
            assert!(matches!(saved, Err(Error::Stopped)), "{stop}");
            assert_eq!(dir.files(), Vec::<String>::new());
        }
    }
}

#[test]
fn a_drive_that_is_bad_all_over_is_not_worn_out() {
    // Every tenth sector over 200 MiB, far more than can be tried.
    let size = 200 * MIB;
    let bad: Vec<_> = (0..size / (40 * KIB))
        .map(|n| n * 40 * KIB + 4 * KIB..n * 40 * KIB + 4 * KIB + 1)
        .collect();
    let dir = TempDir::new("all-over");
    let source = Failing::new(size, &bad);
    let whole = item(size, vec![Extent::new(0, size)]);
    let saved = rescue(&source, &whole, &dir.0, TRUSTING);
    assert!(source.failed.lock().unwrap().len() <= 1281);
    // Nothing is said to be there that was not read.
    if let Ok(saved) = saved {
        let zeros = fs::read(&saved.path)
            .unwrap()
            .iter()
            .filter(|b| **b == 0)
            .count();
        assert_eq!(zeros as u64, saved.missing);
    }

    // One long bad place is given up before every piece of it was tried.
    let size = 300 * MIB;
    let source = Failing::new(size, std::slice::from_ref(&(MIB..size)));
    let whole = item(size, vec![Extent::new(0, size)]);
    let saved = rescue(&source, &whole, &dir.0, TRUSTING);
    assert!(matches!(saved, Err(Error::TooDamaged)));
    assert_eq!(source.failed.lock().unwrap().len(), 257);
}
