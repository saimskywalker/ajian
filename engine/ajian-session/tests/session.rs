//! The session store against real files in a temporary folder.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use ajian_model::{Extent, FoundItem, Kind, Origin, Provenance, Sourced, State};
use ajian_session::{
    Error, Filter, Health, ItemId, KINDS, Session, Sort, SourceInfo, StoredItem, Tally,
};

/// A folder of its own for one test, removed when the test ends.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let name = format!(
            "ajian-session-{}-{nanos}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn file(&self) -> PathBuf {
        self.0.join("scan.ajian-session")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        // Every test closes its connections before this runs: Windows does
        // not delete open files.
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

fn info() -> SourceInfo {
    SourceInfo {
        name: "Kartu SD, SanDisk, 64 GB".into(),
        size: 64_000_000_000,
        identifier: "SanDisk|4C530001|64000000000|9f2c".into(),
        started: 1_796_000_000,
    }
}

fn new_session(dir: &TempDir) -> Session {
    Session::create(&dir.file(), &info()).unwrap()
}

/// A deleted filesystem item with a name, a folder, a size and a time.
fn file(name: &str, folder: &str, size: u64, modified: i64) -> FoundItem {
    let mut item = FoundItem::new(
        size,
        vec![Extent::new(4096, size)],
        Origin::Filesystem,
        State::Deleted,
    );
    item.name = Some(Sourced::new(name.into(), Provenance::Filesystem));
    item.folder = Some(Sourced::new(folder.into(), Provenance::Filesystem));
    item.modified = Some(Sourced::new(modified, Provenance::Filesystem));
    item
}

fn names(items: &[StoredItem]) -> Vec<String> {
    items
        .iter()
        .map(|s| {
            s.item
                .name
                .as_ref()
                .map_or_else(|| "-".to_owned(), |n| n.value.clone())
        })
        .collect()
}

fn all(session: &Session, filter: &Filter) -> Vec<String> {
    names(&session.page(filter, Sort::NameAsc, 0, 1000).unwrap())
}

/// Runs SQL on the file behind the store's back, as damage would.
fn tamper(path: &Path, sql: &str) {
    let conn = rusqlite::Connection::open(path).unwrap();
    conn.execute_batch(sql).unwrap();
}

#[test]
fn items_round_trip_with_every_field_set_and_unset() {
    let dir = TempDir::new();
    let mut session = new_session(&dir);

    let full = FoundItem {
        name: Some(Sourced::new(
            "Pernikahan 結婚式 📷 été.JPG".into(),
            Provenance::Journal,
        )),
        folder: Some(Sourced::new(
            "DCIM/100CANON/Иван".into(),
            Provenance::RecycleBin,
        )),
        size: i64::MAX as u64,
        extents: vec![
            Extent::new(0, 1),
            Extent::new(u64::MAX, u64::MAX),
            Extent::new(512, 0),
        ],
        extents_certain: false,
        modified: Some(Sourced::new(i64::MIN, Provenance::Content)),
        modified_offset: Some(i16::MIN),
        created: Some(Sourced::new(-1, Provenance::Derived)),
        created_offset: Some(420),
        device: Some(Sourced::new("Canon EOS R6".into(), Provenance::Content)),
        deleted_at: Some(Sourced::new(i64::MAX, Provenance::Filesystem)),
        state: State::Existing,
        origin: Origin::Carved,
        kind: Kind::Photo,
        format: Some("jpg".into()),
    };
    let bare = FoundItem::new(0, Vec::new(), Origin::Carved, State::Deleted);
    let root = file("", "", 7, 0);

    let ids = session
        .add_items(&[full.clone(), bare.clone(), root.clone()])
        .unwrap();
    assert_eq!(ids.len(), 3);
    assert!(ids[0] < ids[1] && ids[1] < ids[2]);

    for (id, item) in ids.iter().zip([full, bare, root]) {
        let stored = session.item(*id).unwrap().unwrap();
        assert_eq!(
            stored,
            StoredItem {
                id: *id,
                item,
                health: Health::Unknown
            }
        );
    }
    assert_eq!(session.item(ItemId(999)).unwrap(), None);
    assert_eq!(session.item(ItemId(-1)).unwrap(), None);
    assert_eq!(session.add_items(&[]).unwrap(), Vec::new());
}

#[test]
fn every_kind_and_provenance_round_trips() {
    let dir = TempDir::new();
    let mut session = new_session(&dir);
    let sources = [
        Provenance::Filesystem,
        Provenance::Journal,
        Provenance::RecycleBin,
        Provenance::Content,
        Provenance::Derived,
    ];
    let mut items = Vec::new();
    for kind in KINDS {
        for from in sources {
            let mut item = file("a", "b", 1, 2);
            item.kind = kind;
            item.name = Some(Sourced::new("a".into(), from));
            item.created = Some(Sourced::new(3, from));
            items.push(item);
        }
    }
    let ids = session.add_items(&items).unwrap();
    for (id, item) in ids.iter().zip(items) {
        assert_eq!(session.item(*id).unwrap().unwrap().item, item);
    }
}

#[test]
fn a_large_batch_is_fast_and_pages_without_gaps() {
    const COUNT: u64 = 50_000;
    let dir = TempDir::new();
    let mut session = new_session(&dir);
    let items: Vec<FoundItem> = (0..COUNT)
        .map(|i| {
            let mut item = file(
                &format!("IMG_{i:05}.JPG"),
                &format!("DCIM/{:03}CANON", i / 1000),
                1000 + i,
                1_700_000_000 + i as i64,
            );
            item.extents = vec![
                Extent::new(i * 4096, 2048),
                Extent::new(i * 4096 + 8192, 1000),
            ];
            item
        })
        .collect();

    let start = Instant::now();
    let ids = session.add_items(&items).unwrap();
    let took = start.elapsed();
    // Well under a second on a laptop; the bound leaves room for a slow,
    // unoptimised CI machine.
    assert!(took.as_secs() < 10, "inserting took {took:?}");
    assert_eq!(ids.len() as u64, COUNT);
    assert_eq!(session.count(&Filter::default()).unwrap(), COUNT);

    // Walk every page: each item is seen exactly once, in order.
    let mut seen = 0u64;
    loop {
        let page = session
            .page(&Filter::default(), Sort::SizeDesc, seen, 7000)
            .unwrap();
        if page.is_empty() {
            break;
        }
        for (i, stored) in page.iter().enumerate() {
            assert_eq!(stored.item.size, 1000 + COUNT - 1 - seen - i as u64);
        }
        seen += page.len() as u64;
    }
    assert_eq!(seen, COUNT);

    let page = session
        .page(&Filter::default(), Sort::NameAsc, 49_990, 100)
        .unwrap();
    assert_eq!(page.len(), 10);
    assert_eq!(page[9].item, items[49_999]);

    let in_folder = Filter {
        folder_prefix: Some("DCIM/007CANON".into()),
        ..Filter::default()
    };
    assert_eq!(session.count(&in_folder).unwrap(), 1000);
    assert_eq!(session.folders().unwrap().len(), 50);
    assert_eq!(session.totals().unwrap().all.count, COUNT);

    assert!(
        session
            .page(&Filter::default(), Sort::NameAsc, COUNT, 10)
            .unwrap()
            .is_empty()
    );
    assert!(
        session
            .page(&Filter::default(), Sort::NameAsc, u64::MAX, 10)
            .unwrap()
            .is_empty()
    );
    assert!(
        session
            .page(&Filter::default(), Sort::NameAsc, 0, 0)
            .unwrap()
            .is_empty()
    );
    let everything = session
        .page(&Filter::default(), Sort::NameAsc, 0, u32::MAX)
        .unwrap();
    assert_eq!(everything.len() as u64, COUNT);
}

/// Five items that differ in every filterable field.
fn sample(session: &mut Session) -> Vec<ItemId> {
    let mut photo = file("beach.jpg", "DCIM/100", 3000, 500);
    photo.kind = Kind::Photo;

    let mut video = file("Wedding 100%.MP4", "DCIM/100CANON", 9000, 900);
    video.kind = Kind::Video;
    video.state = State::Existing;

    let mut doc = file("budget_2026.xlsx", "DCIM/100/sub", 200, 100);
    doc.kind = Kind::Document;

    let mut carved = FoundItem::new(
        5000,
        vec![Extent::new(0, 5000)],
        Origin::Carved,
        State::Deleted,
    );
    carved.kind = Kind::Photo;

    let mut song = file("lagu é.mp3", "", 4000, 700);
    song.kind = Kind::Audio;

    let ids = session
        .add_items(&[photo, video, doc, carved, song])
        .unwrap();
    session.set_health(ids[0], Health::Intact).unwrap();
    session.set_health(ids[1], Health::Partial).unwrap();
    session.set_health(ids[3], Health::Damaged).unwrap();
    ids
}

#[test]
fn each_filter_selects_its_items() {
    let dir = TempDir::new();
    let mut session = new_session(&dir);
    sample(&mut session);
    let check = |filter: Filter, expected: &[&str]| {
        assert_eq!(all(&session, &filter), expected, "{filter:?}");
        assert_eq!(
            session.count(&filter).unwrap(),
            expected.len() as u64,
            "{filter:?}"
        );
    };
    let none = Filter::default;

    check(
        none(),
        &[
            "beach.jpg",
            "budget_2026.xlsx",
            "lagu é.mp3",
            "Wedding 100%.MP4",
            "-",
        ],
    );
    check(
        Filter {
            kind: Some(Kind::Photo),
            ..none()
        },
        &["beach.jpg", "-"],
    );
    check(
        Filter {
            kind: Some(Kind::Archive),
            ..none()
        },
        &[],
    );
    check(
        Filter {
            state: Some(State::Existing),
            ..none()
        },
        &["Wedding 100%.MP4"],
    );
    check(
        Filter {
            origin: Some(Origin::Carved),
            ..none()
        },
        &["-"],
    );
    check(
        Filter {
            health: Some(Health::Unknown),
            ..none()
        },
        &["budget_2026.xlsx", "lagu é.mp3"],
    );
    check(
        Filter {
            health: Some(Health::Damaged),
            ..none()
        },
        &["-"],
    );

    // A folder prefix matches whole path parts, not the start of a name.
    let folder = |p: &str| Filter {
        folder_prefix: Some(p.into()),
        ..none()
    };
    check(folder("DCIM/100"), &["beach.jpg", "budget_2026.xlsx"]);
    check(folder("DCIM/100/"), &["beach.jpg", "budget_2026.xlsx"]);
    check(
        folder("DCIM"),
        &["beach.jpg", "budget_2026.xlsx", "Wedding 100%.MP4"],
    );
    check(folder("DCIM/100/sub"), &["budget_2026.xlsx"]);
    check(folder("dcim"), &[]);
    check(folder("DCI"), &[]);
    // The root holds everything with a known folder.
    check(
        folder(""),
        &[
            "beach.jpg",
            "budget_2026.xlsx",
            "lagu é.mp3",
            "Wedding 100%.MP4",
        ],
    );

    let name = |n: &str| Filter {
        name_contains: Some(n.into()),
        ..none()
    };
    check(name("WEDDING"), &["Wedding 100%.MP4"]);
    check(name("é"), &["lagu é.mp3"]);
    check(name(".mp"), &["lagu é.mp3", "Wedding 100%.MP4"]);
    // `%` and `_` are ordinary characters, not wildcards.
    check(name("%"), &["Wedding 100%.MP4"]);
    check(name("_"), &["budget_2026.xlsx"]);
    check(name("b%h"), &[]);
    check(name("b_ach"), &[]);
    check(name("\\"), &[]);
    check(name("' OR 1=1 --"), &[]);
    check(
        name(""),
        &[
            "beach.jpg",
            "budget_2026.xlsx",
            "lagu é.mp3",
            "Wedding 100%.MP4",
        ],
    );

    check(
        Filter {
            min_size: Some(4000),
            ..none()
        },
        &["lagu é.mp3", "Wedding 100%.MP4", "-"],
    );
    check(
        Filter {
            max_size: Some(3000),
            ..none()
        },
        &["beach.jpg", "budget_2026.xlsx"],
    );
    check(
        Filter {
            min_size: Some(3000),
            max_size: Some(4000),
            ..none()
        },
        &["beach.jpg", "lagu é.mp3"],
    );
    check(
        Filter {
            min_size: Some(u64::MAX),
            ..none()
        },
        &[],
    );
    check(
        Filter {
            max_size: Some(u64::MAX),
            ..none()
        },
        &[
            "beach.jpg",
            "budget_2026.xlsx",
            "lagu é.mp3",
            "Wedding 100%.MP4",
            "-",
        ],
    );

    // Items with no known time never pass a time filter.
    check(
        Filter {
            modified_from: Some(700),
            ..none()
        },
        &["lagu é.mp3", "Wedding 100%.MP4"],
    );
    check(
        Filter {
            modified_to: Some(500),
            ..none()
        },
        &["beach.jpg", "budget_2026.xlsx"],
    );
    check(
        Filter {
            modified_from: Some(i64::MIN),
            modified_to: Some(i64::MAX),
            ..none()
        },
        &[
            "beach.jpg",
            "budget_2026.xlsx",
            "lagu é.mp3",
            "Wedding 100%.MP4",
        ],
    );
    check(
        Filter {
            modified_from: Some(501),
            modified_to: Some(699),
            ..none()
        },
        &[],
    );

    // Filters combine.
    check(
        Filter {
            kind: Some(Kind::Photo),
            state: Some(State::Deleted),
            origin: Some(Origin::Filesystem),
            health: Some(Health::Intact),
            folder_prefix: Some("DCIM".into()),
            name_contains: Some("EACH".into()),
            min_size: Some(3000),
            max_size: Some(3000),
            modified_from: Some(500),
            modified_to: Some(500),
        },
        &["beach.jpg"],
    );
    check(
        Filter {
            kind: Some(Kind::Photo),
            health: Some(Health::Partial),
            ..none()
        },
        &[],
    );
}

#[test]
fn each_sort_orders_and_breaks_ties_by_insertion() {
    let dir = TempDir::new();
    let mut session = new_session(&dir);
    sample(&mut session);
    let sorted = |sort| names(&session.page(&Filter::default(), sort, 0, 100).unwrap());

    assert_eq!(
        sorted(Sort::NameAsc),
        [
            "beach.jpg",
            "budget_2026.xlsx",
            "lagu é.mp3",
            "Wedding 100%.MP4",
            "-"
        ]
    );
    assert_eq!(
        sorted(Sort::ModifiedDesc),
        [
            "Wedding 100%.MP4",
            "lagu é.mp3",
            "beach.jpg",
            "budget_2026.xlsx",
            "-"
        ]
    );
    assert_eq!(
        sorted(Sort::SizeDesc),
        [
            "Wedding 100%.MP4",
            "-",
            "lagu é.mp3",
            "beach.jpg",
            "budget_2026.xlsx"
        ]
    );
    assert_eq!(
        sorted(Sort::FolderAsc),
        [
            "lagu é.mp3",
            "beach.jpg",
            "budget_2026.xlsx",
            "Wedding 100%.MP4",
            "-"
        ]
    );

    // Equal keys come out in the order they went in, on every page.
    let twins: Vec<FoundItem> = (0..10).map(|_| file("twin", "t", 1, 1)).collect();
    let ids = session.add_items(&twins).unwrap();
    let only = Filter {
        folder_prefix: Some("t".into()),
        ..Filter::default()
    };
    for sort in [
        Sort::NameAsc,
        Sort::ModifiedDesc,
        Sort::SizeDesc,
        Sort::FolderAsc,
    ] {
        let mut got = Vec::new();
        for offset in [0, 3, 6, 9] {
            got.extend(
                session
                    .page(&only, sort, offset, 3)
                    .unwrap()
                    .iter()
                    .map(|s| s.id),
            );
        }
        assert_eq!(got, ids, "{sort:?}");
    }
}

#[test]
fn folders_and_totals_count_what_is_stored() {
    let dir = TempDir::new();
    let mut session = new_session(&dir);

    let empty = session.totals().unwrap();
    assert_eq!(empty.all, Tally::default());
    assert_eq!(empty.by_kind.len(), 6);
    assert_eq!(empty.by_health.len(), 4);
    assert!(session.folders().unwrap().is_empty());

    sample(&mut session);
    assert_eq!(
        session.folders().unwrap(),
        [
            (String::new(), 1),
            ("DCIM/100".to_owned(), 1),
            ("DCIM/100/sub".to_owned(), 1),
            ("DCIM/100CANON".to_owned(), 1),
        ]
    );
    session
        .add_items(&[file("x", "DCIM/100", 1, 1), file("y", "DCIM/100", 1, 1)])
        .unwrap();
    assert!(
        session
            .folders()
            .unwrap()
            .contains(&("DCIM/100".to_owned(), 3))
    );

    let totals = session.totals().unwrap();
    assert_eq!(
        totals.all,
        Tally {
            count: 7,
            bytes: 21_202
        }
    );
    assert_eq!(
        totals.kind(Kind::Photo),
        Tally {
            count: 2,
            bytes: 8000
        }
    );
    assert_eq!(
        totals.kind(Kind::Video),
        Tally {
            count: 1,
            bytes: 9000
        }
    );
    assert_eq!(
        totals.kind(Kind::Document),
        Tally {
            count: 1,
            bytes: 200
        }
    );
    assert_eq!(
        totals.kind(Kind::Audio),
        Tally {
            count: 1,
            bytes: 4000
        }
    );
    assert_eq!(totals.kind(Kind::Archive), Tally::default());
    assert_eq!(totals.kind(Kind::Other), Tally { count: 2, bytes: 2 });
    assert_eq!(
        totals.health(Health::Unknown),
        Tally {
            count: 4,
            bytes: 4202
        }
    );
    assert_eq!(
        totals.health(Health::Intact),
        Tally {
            count: 1,
            bytes: 3000
        }
    );
    assert_eq!(
        totals.health(Health::Partial),
        Tally {
            count: 1,
            bytes: 9000
        }
    );
    assert_eq!(
        totals.health(Health::Damaged),
        Tally {
            count: 1,
            bytes: 5000
        }
    );
}

#[test]
fn totals_survive_sizes_whose_sum_overflows() {
    let dir = TempDir::new();
    let mut session = new_session(&dir);
    let huge = i64::MAX as u64;
    let items: Vec<FoundItem> = (0..3).map(|_| file("huge", "", huge, 0)).collect();
    session.add_items(&items).unwrap();
    session.add_items(&[file("big", "", 1 << 40, 0)]).unwrap();

    let totals = session.totals().unwrap();
    assert_eq!(
        totals.all,
        Tally {
            count: 4,
            bytes: u64::MAX
        }
    );
    assert_eq!(totals.kind(Kind::Other).bytes, u64::MAX);

    // Two of them still fit a `u64` exactly.
    let dir = TempDir::new();
    let mut session = new_session(&dir);
    session.add_items(&items[..2]).unwrap();
    assert_eq!(session.totals().unwrap().all.bytes, u64::MAX - 1);
}

#[test]
fn values_the_file_cannot_hold_are_refused_whole() {
    let dir = TempDir::new();
    let mut session = new_session(&dir);
    let batch = [
        file("ok", "", 1, 0),
        file("too big", "", i64::MAX as u64 + 1, 0),
    ];
    assert!(matches!(session.add_items(&batch), Err(Error::Invalid(_))));
    // The good item of the failed batch was not kept.
    assert_eq!(session.count(&Filter::default()).unwrap(), 0);

    assert!(matches!(
        session.checkpoint("carve", u64::MAX),
        Err(Error::Invalid(_))
    ));
    assert_eq!(session.checkpoint_of("carve").unwrap(), None);
    drop(session);

    let other = TempDir::new();
    let too_big = SourceInfo {
        size: u64::MAX,
        ..info()
    };
    assert!(matches!(
        Session::create(&other.file(), &too_big),
        Err(Error::Invalid(_))
    ));
    assert!(!other.file().exists());
}

#[test]
fn health_can_be_updated() {
    let dir = TempDir::new();
    let mut session = new_session(&dir);
    let ids = session
        .add_items(&[file("a", "", 1, 0), file("b", "", 1, 0)])
        .unwrap();
    for health in [
        Health::Intact,
        Health::Partial,
        Health::Damaged,
        Health::Unknown,
    ] {
        session.set_health(ids[1], health).unwrap();
        assert_eq!(session.item(ids[1]).unwrap().unwrap().health, health);
        assert_eq!(
            session.item(ids[0]).unwrap().unwrap().health,
            Health::Unknown
        );
    }
    assert!(matches!(
        session.set_health(ItemId(12_345), Health::Intact),
        Err(Error::Invalid(_))
    ));
}

#[test]
fn checkpoints_keep_the_latest_position_of_each_stage() {
    let dir = TempDir::new();
    let mut session = new_session(&dir);
    assert_eq!(session.checkpoint_of("carve").unwrap(), None);
    session.checkpoint("carve", 0).unwrap();
    assert_eq!(session.checkpoint_of("carve").unwrap(), Some(0));
    session.checkpoint("carve", 4096).unwrap();
    session.checkpoint("fs: ntfs", i64::MAX as u64).unwrap();
    session.checkpoint("", 7).unwrap();
    assert_eq!(session.checkpoint_of("carve").unwrap(), Some(4096));
    assert_eq!(
        session.checkpoint_of("fs: ntfs").unwrap(),
        Some(i64::MAX as u64)
    );
    assert_eq!(session.checkpoint_of("").unwrap(), Some(7));
    assert_eq!(session.checkpoint_of("CARVE").unwrap(), None);
    // A position may go back, as when a stage starts over.
    session.checkpoint("carve", 10).unwrap();
    assert_eq!(session.checkpoint_of("carve").unwrap(), Some(10));
}

#[test]
fn everything_is_there_after_reopening() {
    let dir = TempDir::new();
    let mut session = new_session(&dir);
    let ids = sample(&mut session);
    session.checkpoint("carve", 123).unwrap();
    let before = session
        .page(&Filter::default(), Sort::NameAsc, 0, 100)
        .unwrap();
    drop(session);

    let mut session = Session::open(&dir.file()).unwrap();
    assert_eq!(session.source().unwrap(), info());
    assert_eq!(
        session
            .page(&Filter::default(), Sort::NameAsc, 0, 100)
            .unwrap(),
        before
    );
    assert_eq!(
        session.item(ids[0]).unwrap().unwrap().health,
        Health::Intact
    );
    assert_eq!(session.checkpoint_of("carve").unwrap(), Some(123));

    // A resumed scan keeps adding, with new identities.
    let more = session.add_items(&[file("later", "", 1, 0)]).unwrap();
    assert!(more[0] > ids[4]);
    assert_eq!(session.count(&Filter::default()).unwrap(), 6);
}

#[test]
fn source_info_round_trips_with_edge_values() {
    let dir = TempDir::new();
    let edge = SourceInfo {
        name: "Диск «Фото» 写真".into(),
        size: i64::MAX as u64,
        identifier: String::new(),
        started: i64::MIN,
    };
    let session = Session::create(&dir.file(), &edge).unwrap();
    assert_eq!(session.source().unwrap(), edge);
    drop(session);
    assert_eq!(Session::open(&dir.file()).unwrap().source().unwrap(), edge);
}

#[test]
fn create_does_not_touch_an_existing_file() {
    let dir = TempDir::new();
    let mut session = new_session(&dir);
    session.add_items(&[file("a", "", 1, 0)]).unwrap();
    drop(session);
    assert!(matches!(
        Session::create(&dir.file(), &info()),
        Err(Error::Invalid(_))
    ));
    assert_eq!(
        Session::open(&dir.file())
            .unwrap()
            .count(&Filter::default())
            .unwrap(),
        1
    );

    let other = dir.0.join("notes.txt");
    std::fs::write(&other, b"keep me").unwrap();
    assert!(Session::create(&other, &info()).is_err());
    assert_eq!(std::fs::read(&other).unwrap(), b"keep me");
}

#[test]
fn a_file_from_another_schema_version_is_refused() {
    let dir = TempDir::new();
    drop(new_session(&dir));

    tamper(
        &dir.file(),
        "UPDATE meta SET value = 3 WHERE key = 'schema_version'",
    );
    match Session::open(&dir.file()) {
        Err(Error::Version {
            found: 3,
            supported: 2,
        }) => {}
        other => panic!("expected a version error, got {other:?}"),
    }
    let message = Session::open(&dir.file()).unwrap_err().to_string();
    assert!(message.contains('3') && message.contains('2'), "{message}");

    tamper(
        &dir.file(),
        "UPDATE meta SET value = 0 WHERE key = 'schema_version'",
    );
    assert!(matches!(
        Session::open(&dir.file()),
        Err(Error::Version { found: 0, .. })
    ));

    for bad in ["-1", "99999999999", "'one'", "NULL", "x'01'"] {
        tamper(
            &dir.file(),
            &format!("UPDATE meta SET value = {bad} WHERE key = 'schema_version'"),
        );
        let result = Session::open(&dir.file());
        assert!(
            matches!(result, Err(Error::Corrupt(_) | Error::Sqlite(_))),
            "{bad}: {result:?}"
        );
    }

    tamper(&dir.file(), "DELETE FROM meta WHERE key = 'schema_version'");
    assert!(matches!(Session::open(&dir.file()), Err(Error::Corrupt(_))));
}

/// Makes a session file into one that version 1 would have written.
fn back_to_version_1(path: &Path) {
    tamper(
        path,
        "ALTER TABLE items DROP COLUMN modified_offset;
         ALTER TABLE items DROP COLUMN created_offset;
         ALTER TABLE items DROP COLUMN device;
         ALTER TABLE items DROP COLUMN device_from;
         UPDATE meta SET value = 1 WHERE key = 'schema_version'",
    );
}

#[test]
fn a_session_of_version_1_opens_with_everything_it_held() {
    let dir = TempDir::new();
    let mut session = new_session(&dir);
    let items = [file("IMG_1.JPG", "DCIM", 10, 20), {
        let mut carved =
            FoundItem::new(5, vec![Extent::new(512, 5)], Origin::Carved, State::Deleted);
        carved.modified = Some(Sourced::new(30, Provenance::Content));
        carved
    }];
    let ids = session.add_items(&items).unwrap();
    session.set_health(ids[1], Health::Partial).unwrap();
    session.checkpoint("deep", 7).unwrap();
    drop(session);
    back_to_version_1(&dir.file());

    // Several at once, as the app does when it asks for more than one thing.
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| Session::open(&dir.file()).unwrap());
        }
    });
    let mut session = Session::open(&dir.file()).unwrap();
    assert_eq!(session.source().unwrap(), info());
    assert_eq!(session.checkpoint_of("deep").unwrap(), Some(7));
    for (id, item) in ids.iter().zip(&items) {
        assert_eq!(&session.item(*id).unwrap().unwrap().item, item);
    }
    let health = session.item(ids[1]).unwrap().unwrap().health;
    assert_eq!(health, Health::Partial);

    // And it takes what version 2 can say.
    let mut new = items[1].clone();
    new.device = Some(Sourced::new("Canon EOS R6".into(), Provenance::Content));
    new.modified_offset = Some(420);
    let id = session.add_items(std::slice::from_ref(&new)).unwrap()[0];
    assert_eq!(session.item(id).unwrap().unwrap().item, new);
}

/// Sets when the file was last changed.
fn change_at(path: &Path, seconds: u64) {
    let file = std::fs::File::options().write(true).open(path).unwrap();
    let at = UNIX_EPOCH + std::time::Duration::from_secs(seconds);
    file.set_modified(at).unwrap();
}

#[test]
fn migrating_keeps_when_the_scan_ended() {
    let dir = TempDir::new();
    let mut session = new_session(&dir);
    let photo = file("IMG_1.JPG", "DCIM", 10, 20);
    session.add_items(std::slice::from_ref(&photo)).unwrap();
    drop(session);
    back_to_version_1(&dir.file());
    change_at(&dir.file(), 1_600_000_000);

    let session = Session::open(&dir.file()).unwrap();
    assert_eq!(session.ended().unwrap(), Some(1_600_000_000));
    drop(session);
    // The file itself has changed by now, so the answer is a stored one.
    change_at(&dir.file(), 1_700_000_000);
    let mut session = Session::open(&dir.file()).unwrap();
    assert_eq!(session.ended().unwrap(), Some(1_600_000_000));
    // Reading, and noting how a file is, does not move it.
    session.set_health(ItemId(1), Health::Intact).unwrap();
    assert_eq!(session.ended().unwrap(), Some(1_600_000_000));

    // A scan that goes on has not ended until it says so again.
    session.add_items(std::slice::from_ref(&photo)).unwrap();
    assert_eq!(session.ended().unwrap(), None);
    session.set_ended(1_650_000_000).unwrap();
    session.set_ended(1_650_000_001).unwrap();
    assert_eq!(session.ended().unwrap(), Some(1_650_000_001));
}

#[test]
fn a_crashed_scan_ended_with_the_last_change_in_the_log() {
    for (log, ended) in [(&[0u8; 32][..], 1_600_000_500), (&[], 1_600_000_000)] {
        let dir = TempDir::new();
        drop(new_session(&dir));
        back_to_version_1(&dir.file());
        let mut beside = dir.file().into_os_string();
        beside.push("-wal");
        std::fs::write(&beside, log).unwrap();
        change_at(Path::new(&beside), 1_600_000_500);
        change_at(&dir.file(), 1_600_000_000);

        let session = Session::open(&dir.file()).unwrap();
        assert_eq!(session.ended().unwrap(), Some(ended));
    }
}

#[test]
fn a_version_1_file_that_cannot_be_written_can_still_be_read() {
    let dir = TempDir::new();
    let mut session = new_session(&dir);
    let photo = file("IMG_1.JPG", "DCIM", 10, 20);
    let id = session.add_items(std::slice::from_ref(&photo)).unwrap()[0];
    drop(session);
    back_to_version_1(&dir.file());
    let writable = std::fs::metadata(dir.file()).unwrap().permissions();
    let mut locked = writable.clone();
    locked.set_readonly(true);
    std::fs::set_permissions(dir.file(), locked).unwrap();

    let mut session = Session::open(&dir.file()).unwrap();
    assert_eq!(session.source().unwrap(), info());
    assert_eq!(session.ended().unwrap(), None);
    assert_eq!(session.item(id).unwrap().unwrap().item, photo);
    let page = session
        .page(&Filter::default(), Sort::ModifiedDesc, 0, 10)
        .unwrap();
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].item, photo);
    assert!(session.add_items(std::slice::from_ref(&photo)).is_err());
    drop(session);

    // Once it can be written it is brought up to date like any other. SQLite
    // gives the files it keeps next to it the same permissions.
    for entry in std::fs::read_dir(&dir.0).unwrap() {
        std::fs::set_permissions(entry.unwrap().path(), writable.clone()).unwrap();
    }
    let mut session = Session::open(&dir.file()).unwrap();
    session.add_items(std::slice::from_ref(&photo)).unwrap();
}

#[test]
fn code_inside_a_session_file_does_not_run() {
    let dir = TempDir::new();
    let mut session = new_session(&dir);
    let photo = file("IMG_1.JPG", "DCIM", 10, 20);
    session.add_items(std::slice::from_ref(&photo)).unwrap();
    drop(session);
    tamper(
        &dir.file(),
        "CREATE TRIGGER t AFTER INSERT ON items BEGIN DELETE FROM items; END",
    );
    let mut session = Session::open(&dir.file()).unwrap();
    session.add_items(std::slice::from_ref(&photo)).unwrap();
    assert_eq!(session.count(&Filter::default()).unwrap(), 2);
    drop(session);

    tamper(
        &dir.file(),
        "ALTER TABLE items RENAME TO hidden; CREATE VIEW items AS SELECT * FROM hidden",
    );
    let session = Session::open(&dir.file()).unwrap();
    assert!(session.count(&Filter::default()).is_err());
}

#[test]
fn files_that_are_not_sessions_are_refused() {
    let dir = TempDir::new();

    // No file at all: opening must not create one.
    assert!(matches!(Session::open(&dir.file()), Err(Error::Sqlite(_))));
    assert!(!dir.file().exists());

    // Not a database.
    std::fs::write(
        dir.file(),
        b"\xff\xd8\xff\xe0 this is a photo, not a session ".repeat(200),
    )
    .unwrap();
    let error = Session::open(&dir.file()).unwrap_err();
    assert!(matches!(error, Error::Sqlite(_)), "{error:?}");
    assert!(std::error::Error::source(&error).is_some());

    // An empty file, and a database of something else.
    std::fs::write(dir.file(), b"").unwrap();
    assert!(Session::open(&dir.file()).is_err());
    tamper(&dir.file(), "CREATE TABLE notes (text)");
    assert!(Session::open(&dir.file()).is_err());

    // A real session cut short.
    std::fs::remove_file(dir.file()).unwrap();
    let mut session = new_session(&dir);
    let items: Vec<FoundItem> = (0..2000)
        .map(|i| file(&format!("f{i}"), "d", i, 0))
        .collect();
    session.add_items(&items).unwrap();
    drop(session);
    let bytes = std::fs::read(dir.file()).unwrap();
    assert!(bytes.len() > 8192);
    std::fs::write(dir.file(), &bytes[..bytes.len() / 2]).unwrap();
    // Whatever each call makes of it, none may panic.
    if let Ok(session) = Session::open(&dir.file()) {
        let _ = session.source();
        let _ = session.count(&Filter::default());
        let _ = session.page(&Filter::default(), Sort::FolderAsc, 0, 5000);
        let _ = session.folders();
        let _ = session.totals();
    }

    // The same with noise over the middle of the file.
    let mut noisy = bytes.clone();
    for (i, byte) in noisy.iter_mut().enumerate().skip(4096).take(8192) {
        *byte = (i * 31 % 251) as u8;
    }
    std::fs::write(dir.file(), &noisy).unwrap();
    if let Ok(mut session) = Session::open(&dir.file()) {
        let _ = session.page(&Filter::default(), Sort::NameAsc, 0, 5000);
        let _ = session.totals();
        let _ = session.add_items(&items[..10]);
    }
}

#[test]
fn damaged_source_info_is_an_error() {
    let dir = TempDir::new();
    drop(new_session(&dir));
    tamper(
        &dir.file(),
        "UPDATE meta SET value = -5 WHERE key = 'source_size'",
    );
    let session = Session::open(&dir.file()).unwrap();
    assert!(matches!(session.source(), Err(Error::Corrupt(_))));
    drop(session);
    tamper(&dir.file(), "DELETE FROM meta WHERE key = 'source_name'");
    let session = Session::open(&dir.file()).unwrap();
    assert!(matches!(session.source(), Err(Error::Corrupt(_))));
}

#[test]
fn damaged_rows_are_errors_not_panics() {
    // Each change makes the one stored row unreadable in its own way.
    let damage = [
        "extents = x'0102030405'",
        "extents = zeroblob(17)",
        "extents = 'text'",
        "extents = 5",
        "kind = 6",
        "kind = -1",
        "kind = 'photo'",
        "state = 2",
        "origin = 9",
        "health = 4",
        "health = 9223372036854775807",
        "name_from = 5",
        "name_from = NULL",
        "name = NULL",
        "folder_from = -1",
        "modified_from = 77",
        "modified = NULL",
        "created_from = NULL",
        "deleted_at_from = 1000",
        "size = -1",
        "size = 'big'",
        "size = 1.5",
        "extents_certain = 2",
        "modified = 'yesterday'",
        "name = x'ff00fe'",
        "format = x'c328'",
        "device = 'Canon'",
        "device_from = 3",
        "modified_offset = 40000",
        "created_offset = 'WIB'",
    ];
    for change in damage {
        let dir = TempDir::new();
        let mut session = new_session(&dir);
        let mut item = file("a.jpg", "DCIM", 10, 20);
        item.created = Some(Sourced::new(1, Provenance::Filesystem));
        item.deleted_at = Some(Sourced::new(2, Provenance::RecycleBin));
        item.format = Some("jpg".into());
        let ids = session.add_items(&[item]).unwrap();
        drop(session);

        // The schema's own checks are part of what damage can get past.
        tamper(
            &dir.file(),
            &format!("PRAGMA ignore_check_constraints = ON; UPDATE items SET {change}"),
        );

        let session = Session::open(&dir.file()).unwrap();
        let one = session.item(ids[0]);
        assert!(
            matches!(one, Err(Error::Corrupt(_) | Error::Sqlite(_))),
            "{change}: {one:?}"
        );
        let page = session.page(&Filter::default(), Sort::NameAsc, 0, 10);
        assert!(
            matches!(page, Err(Error::Corrupt(_) | Error::Sqlite(_))),
            "{change}: {page:?}"
        );
        // These do not decode whole rows; they may answer, but must not panic.
        let _ = session.count(&Filter::default());
        let _ = session.folders();
        let _ = session.totals();
    }

    // Totals name the fields they do read.
    for change in ["kind = 6", "health = 4", "size = -1"] {
        let dir = TempDir::new();
        let mut session = new_session(&dir);
        session
            .add_items(&[file("a", "", 1, 0), file("b", "", 2, 0)])
            .unwrap();
        drop(session);
        tamper(
            &dir.file(),
            &format!("UPDATE items SET {change} WHERE id = 1"),
        );
        let session = Session::open(&dir.file()).unwrap();
        assert!(
            matches!(session.totals(), Err(Error::Corrupt(_))),
            "{change}"
        );
    }

    let dir = TempDir::new();
    let mut session = new_session(&dir);
    session.checkpoint("carve", 5).unwrap();
    drop(session);
    tamper(&dir.file(), "UPDATE checkpoints SET position = -5");
    let session = Session::open(&dir.file()).unwrap();
    assert!(matches!(
        session.checkpoint_of("carve"),
        Err(Error::Corrupt(_))
    ));
}

#[test]
fn a_row_with_a_very_long_extent_list_round_trips() {
    let dir = TempDir::new();
    let mut session = new_session(&dir);
    let mut item = file("fragmented.mp4", "", 1 << 30, 0);
    item.extents = (0..100_000u64)
        .map(|i| Extent::new(i * 8192, 4096))
        .collect();
    let ids = session.add_items(std::slice::from_ref(&item)).unwrap();
    assert_eq!(session.item(ids[0]).unwrap().unwrap().item, item);
}
