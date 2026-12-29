//! The whole way through the library: scan an image file into a session,
//! page through it, show a picture, restore.

#![allow(
    unsafe_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const SECTOR: usize = 512;
const CLUSTERS: usize = 4096;
const RESERVED: usize = 1;
const FAT_SECTORS: usize = ((CLUSTERS + 2) * 2).div_ceil(SECTOR);
const ROOT_ENTRIES: usize = 512;
const ROOT_START: usize = (RESERVED + 2 * FAT_SECTORS) * SECTOR;
const DATA_START: usize = ROOT_START + ROOT_ENTRIES * 32;
const END_OF_CHAIN: u16 = 0xFFFF;

/// A folder of its own for one test, removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("ajian-ffi-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A FAT16 volume with one sector per cluster, under construction.
struct Fat16 {
    img: Vec<u8>,
    fat: Vec<u16>,
    next: usize,
}

/// Where a directory's entries are.
#[derive(Clone, Copy)]
enum Dir {
    Root,
    Cluster(usize),
}

impl Fat16 {
    fn new() -> Self {
        let total = DATA_START / SECTOR + CLUSTERS;
        let mut img = vec![0u8; total * SECTOR];
        img[..3].copy_from_slice(&[0xEB, 0x3C, 0x90]);
        img[3..11].copy_from_slice(b"MSDOS5.0");
        img[11..13].copy_from_slice(&(SECTOR as u16).to_le_bytes());
        img[13] = 1;
        img[14..16].copy_from_slice(&(RESERVED as u16).to_le_bytes());
        img[16] = 2;
        img[17..19].copy_from_slice(&(ROOT_ENTRIES as u16).to_le_bytes());
        img[19..21].copy_from_slice(&(total as u16).to_le_bytes());
        img[21] = 0xF8;
        img[22..24].copy_from_slice(&(FAT_SECTORS as u16).to_le_bytes());
        img[38] = 0x29;
        img[43..54].copy_from_slice(b"NO NAME    ");
        img[54..62].copy_from_slice(b"FAT16   ");
        img[510] = 0x55;
        img[511] = 0xAA;
        let mut fat = vec![0u16; CLUSTERS + 2];
        fat[0] = 0xFFF8;
        fat[1] = END_OF_CHAIN;
        Self { img, fat, next: 2 }
    }

    fn offset(cluster: usize) -> usize {
        DATA_START + (cluster - 2) * SECTOR
    }

    /// Writes `data` into the next free clusters, as one chain when
    /// `linked`, and returns the first cluster.
    fn store(&mut self, data: &[u8], linked: bool) -> usize {
        let first = self.next;
        let count = data.len().div_ceil(SECTOR).max(1);
        let at = Self::offset(first);
        self.img[at..at + data.len()].copy_from_slice(data);
        if linked {
            for cluster in first..first + count {
                self.fat[cluster] = if cluster + 1 == first + count {
                    END_OF_CHAIN
                } else {
                    (cluster + 1) as u16
                };
            }
        }
        self.next += count;
        first
    }

    /// Adds a directory entry with the 8.3 name `name` and returns where
    /// it was written.
    fn entry(&mut self, dir: Dir, name: &str, attr: u8, start: usize, size: usize) -> usize {
        let (base, slots) = match dir {
            Dir::Root => (ROOT_START, ROOT_ENTRIES),
            Dir::Cluster(cluster) => (Self::offset(cluster), SECTOR / 32),
        };
        let at = (0..slots)
            .map(|i| base + i * 32)
            .find(|at| self.img[*at] == 0)
            .unwrap();
        let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
        let e = &mut self.img[at..at + 32];
        e[..11].fill(b' ');
        e[..stem.len()].copy_from_slice(stem.as_bytes());
        e[8..8 + ext.len()].copy_from_slice(ext.as_bytes());
        e[11] = attr;
        // 2024-02-29 12:34:56
        e[22..24].copy_from_slice(&(12u16 << 11 | 34 << 5 | 28).to_le_bytes());
        e[24..26].copy_from_slice(&(44u16 << 9 | 2 << 5 | 29).to_le_bytes());
        e[26..28].copy_from_slice(&(start as u16).to_le_bytes());
        e[28..32].copy_from_slice(&(size as u32).to_le_bytes());
        at
    }

    fn file(&mut self, dir: Dir, name: &str, data: &[u8]) -> usize {
        let start = self.store(data, true);
        self.entry(dir, name, 0x20, start, data.len())
    }

    /// A file deleted the way an operating system does it: the entry is
    /// marked and the chain is cleared, the data stays.
    fn deleted_file(&mut self, dir: Dir, name: &str, data: &[u8]) {
        let start = self.store(data, false);
        let at = self.entry(dir, name, 0x20, start, data.len());
        self.img[at] = 0xE5;
    }

    fn mkdir(&mut self, name: &str) -> Dir {
        let cluster = self.store(&[0u8; SECTOR], true);
        let at = Self::offset(cluster);
        for (i, (dots, target)) in [(".", cluster), ("..", 0)].iter().enumerate() {
            let e = &mut self.img[at + i * 32..at + (i + 1) * 32];
            e[..11].fill(b' ');
            e[..dots.len()].copy_from_slice(dots.as_bytes());
            e[11] = 0x10;
            e[26..28].copy_from_slice(&(*target as u16).to_le_bytes());
        }
        self.entry(Dir::Root, name, 0x10, cluster, 0);
        Dir::Cluster(cluster)
    }

    fn finish(mut self) -> Vec<u8> {
        for copy in 0..2 {
            let at = (RESERVED + copy * FAT_SECTORS) * SECTOR;
            for (i, value) in self.fat.iter().enumerate() {
                self.img[at + i * 2..at + i * 2 + 2].copy_from_slice(&value.to_le_bytes());
            }
        }
        self.img
    }
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut chunk = (data.len() as u32).to_be_bytes().to_vec();
    chunk.extend_from_slice(kind);
    chunk.extend_from_slice(data);
    let mut checked = kind.to_vec();
    checked.extend_from_slice(data);
    chunk.extend_from_slice(&crc32(&checked).to_be_bytes());
    chunk
}

/// A real PNG of `side` by `side` grey pixels, not compressed.
fn png(side: u32) -> Vec<u8> {
    let mut raw = Vec::new();
    for row in 0..side {
        raw.push(0);
        raw.extend((0..side).map(|x| (x * 7 + row * 13) as u8));
    }
    let (mut a, mut b) = (1u32, 0u32);
    for byte in &raw {
        a = (a + u32::from(*byte)) % 65521;
        b = (b + a) % 65521;
    }
    let mut zlib = vec![0x78, 0x01, 0x01];
    zlib.extend_from_slice(&(raw.len() as u16).to_le_bytes());
    zlib.extend_from_slice(&(!(raw.len() as u16)).to_le_bytes());
    zlib.extend_from_slice(&raw);
    zlib.extend_from_slice(&(b << 16 | a).to_be_bytes());

    let mut header = side.to_be_bytes().to_vec();
    header.extend_from_slice(&side.to_be_bytes());
    header.extend_from_slice(&[8, 0, 0, 0, 0]);
    let mut file = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    file.extend(png_chunk(b"IHDR", &header));
    file.extend(png_chunk(b"IDAT", &zlib));
    file.extend(png_chunk(b"IEND", &[]));
    file
}

fn pattern(len: usize, seed: usize) -> Vec<u8> {
    (0..len).map(|i| ((i + seed) * 31 % 251) as u8).collect()
}

/// What the test image holds.
struct Fixture {
    image: Vec<u8>,
    /// `PIC.JPG` in the root: starts like a JPEG.
    jpeg: Vec<u8>,
    /// `DCIM/SHOT.PNG`: a real PNG.
    shot: Vec<u8>,
    /// `NOTES.TXT` in the root, deleted.
    notes: Vec<u8>,
    /// A real PNG in free space that no directory mentions.
    lost: Vec<u8>,
}

fn fixture() -> Fixture {
    let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0];
    jpeg.extend(pattern(3000, 1));
    let shot = png(24);
    let notes = pattern(1300, 2);
    let lost = png(40);

    let mut vol = Fat16::new();
    vol.file(Dir::Root, "PIC.JPG", &jpeg);
    let dcim = vol.mkdir("DCIM");
    vol.file(dcim, "SHOT.PNG", &shot);
    vol.file(dcim, "CLIP.MP4", &pattern(700, 3));
    vol.deleted_file(Dir::Root, "NOTES.TXT", &notes);
    vol.next += 10;
    vol.store(&lost, false);
    Fixture {
        image: vol.finish(),
        jpeg,
        shot,
        notes,
        lost,
    }
}

/// Sends a request and returns what is under `ok`.
fn ok(request: Value) -> Value {
    let answer: Value = serde_json::from_str(&ajian_ffi::call(&request.to_string())).unwrap();
    assert!(answer.get("error").is_none(), "{request}: {answer}");
    answer["ok"].clone()
}

/// Sends a request that must fail and returns the message.
fn error(request: &str) -> String {
    let answer: Value = serde_json::from_str(&ajian_ffi::call(request)).unwrap();
    assert!(answer.get("ok").is_none(), "{request}: {answer}");
    answer["error"].as_str().unwrap().to_owned()
}

/// Polls a job until `over` says its state is final.
fn wait(method: &str, job: &Value, over: impl Fn(&Value) -> bool) -> Value {
    let started = Instant::now();
    loop {
        let state = ok(json!({"method": method, "job": job}));
        if over(&state) {
            return state;
        }
        assert!(started.elapsed() < Duration::from_secs(60), "{state}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn scan_over(state: &Value) -> bool {
    !matches!(state["status"].as_str(), Some("running" | "paused"))
}

/// Scans `image` into `session` and waits for the end.
fn scan(image: &Path, session: &Path, extra: Value) -> Value {
    let mut request = json!({"method": "scan_start", "image": image, "session": session});
    request
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    let job = ok(request)["job"].clone();
    let state = wait("scan_poll", &job, scan_over);
    ok(json!({"method": "job_close", "job": job}));
    state
}

fn page(session: &Path, query: Value) -> Vec<Value> {
    let page = ok(json!({
        "method": "page", "session": session, "query": query, "offset": 0, "limit": 100,
    }));
    let items = page["items"].as_array().unwrap().clone();
    assert_eq!(page["total"], items.len());
    items
}

fn names(items: &[Value]) -> Vec<String> {
    items
        .iter()
        .map(|item| item["name"]["value"].as_str().unwrap_or("-").to_owned())
        .collect()
}

fn preview(image: &Path, session: &Path, id: &Value, max_bytes: u64) -> Option<Vec<u8>> {
    let request = json!({"image": image, "session": session, "id": id, "max_bytes": max_bytes});
    ajian_ffi::preview(&request.to_string())
}

#[test]
fn scans_pages_previews_and_restores_an_image_file() {
    let dir = TempDir::new("flow");
    let fixture = fixture();
    let image = dir.path("card.img");
    fs::write(&image, &fixture.image).unwrap();
    let session = dir.path("card.ajian");

    let opened = ok(json!({"method": "open_image", "path": image}));
    assert_eq!(opened["name"], "card.img");
    assert_eq!(opened["size"], fixture.image.len());

    let state = scan(&image, &session, json!({}));
    assert_eq!(state["status"], "finished", "{state}");
    assert_eq!(state["stage"], "done");
    assert_eq!(
        state["found"],
        json!({"photo": 3, "video": 1, "document": 1, "audio": 0, "archive": 0, "other": 0})
    );

    let info = ok(json!({"method": "session_info", "session": session}));
    assert_eq!(info["finished"], true);
    assert_eq!(info["items"], 5);
    assert_eq!(info["name"], "card.img");
    assert_eq!(info["size"], fixture.image.len());
    assert_eq!(info["image"], image.to_str().unwrap());
    // The session says itself when the scan ended.
    let (started, ended) = (info["started"].as_i64(), info["ended"].as_i64());
    assert!(started.unwrap() <= ended.unwrap(), "{info}");

    // Every item, by folder and name: the root first, the carved one, which
    // has neither, last.
    let all = page(&session, json!({}));
    assert_eq!(all.len(), 5);
    let carved = all.last().unwrap();
    assert_eq!(carved["origin"], "carved");
    assert_eq!(carved["name"], Value::Null);
    assert_eq!(carved["folder"], Value::Null);
    assert_eq!(carved["format"], "png");
    assert_eq!(carved["size"], fixture.lost.len());
    // Health comes from following each file's structure. The carved PNG is
    // a real one and whole; the fixture's JPEGs only start like JPEGs, so
    // they count as cut; a format the engine does not know stays unknown.
    assert_eq!(carved["health"], "intact");
    let pic = all
        .iter()
        .find(|i| i["name"]["value"] == "PIC.JPG")
        .unwrap();
    assert_eq!(pic["health"], "partial");
    assert!(all.iter().all(|i| i["health"] != "damaged"));

    let jpeg = all
        .iter()
        .find(|i| i["name"]["value"] == "PIC.JPG")
        .unwrap();
    assert_eq!(jpeg["kind"], "photo");
    assert_eq!(jpeg["state"], "existing");
    assert_eq!(jpeg["folder"]["value"], "");
    assert_eq!(jpeg["modified"]["value"], 1_709_210_096);
    assert_eq!(jpeg["modified"]["from"], "filesystem");
    let deleted = page(&session, json!({"state": "deleted"}));
    // The carved file counts as deleted too.
    assert_eq!(deleted.len(), 2);
    let notes = deleted.iter().find(|i| i["kind"] == "document").unwrap();
    assert_eq!(notes["kind"], "document");
    assert_eq!(notes["size"], fixture.notes.len());
    assert_eq!(notes["extents_certain"], false);

    // Filters the session store has, and the ones done on top of it.
    assert_eq!(
        names(&page(&session, json!({"folder": "DCIM", "sort": "name"}))),
        ["CLIP.MP4", "SHOT.PNG"]
    );
    assert_eq!(
        names(&page(&session, json!({"kinds": ["video"]}))),
        ["CLIP.MP4"]
    );
    let two_kinds = page(
        &session,
        json!({"kinds": ["video", "document"], "sort": "size", "descending": true}),
    );
    assert_eq!(two_kinds.len(), 2);
    assert_eq!(two_kinds[0]["id"], notes["id"]);
    assert_eq!(names(&two_kinds)[1], "CLIP.MP4");
    let without = page(&session, json!({"without_folder": true}));
    assert_eq!(without.len(), 1);
    assert_eq!(without[0]["id"], carved["id"]);
    assert!(page(&session, json!({"without_folder": true, "folder": "DCIM"})).is_empty());
    assert_eq!(
        names(&page(&session, json!({"text": "shot"}))),
        ["SHOT.PNG"]
    );
    assert_eq!(page(&session, json!({"day": 1_709_164_800})).len(), 4);
    assert!(page(&session, json!({"day": 1_709_078_400})).is_empty());

    // Each order, both ways round.
    let by_size: Vec<u64> = page(&session, json!({"sort": "size"}))
        .iter()
        .map(|item| item["size"].as_u64().unwrap())
        .collect();
    assert!(by_size.is_sorted(), "{by_size:?}");
    let up = page(&session, json!({"sort": "name"}));
    let mut down = page(&session, json!({"sort": "name", "descending": true}));
    down.reverse();
    assert_eq!(up, down);
    // Pages of a turned-around order do not overlap and miss nothing.
    let mut paged = Vec::new();
    for offset in [0, 2, 4, 6] {
        let part = ok(json!({
            "method": "page", "session": session, "offset": offset, "limit": 2,
            "query": {"sort": "name", "descending": true},
        }));
        paged.extend(part["items"].as_array().unwrap().clone());
    }
    down.reverse();
    assert_eq!(paged, down);
    let second = ok(json!({
        "method": "page", "session": session, "offset": 1, "limit": 1,
        "query": {"kinds": ["photo", "video"], "sort": "name"},
    }));
    assert_eq!(second["total"], 4);
    assert_eq!(names(second["items"].as_array().unwrap()), ["PIC.JPG"]);

    let counts = ok(json!({"method": "count", "session": session, "query": {}}));
    assert_eq!(counts["total"], 5);
    let bytes: usize = [
        fixture.jpeg.len(),
        fixture.shot.len(),
        700,
        fixture.notes.len(),
        fixture.lost.len(),
    ]
    .iter()
    .sum();
    assert_eq!(counts["bytes"], bytes);
    let counts = ok(json!({
        "method": "count", "session": session, "query": {"kinds": ["photo"], "folder": "DCIM"},
    }));
    assert_eq!(counts["total"], 1);
    assert_eq!(counts["bytes"], fixture.shot.len());
    assert_eq!(counts["by_kind"]["video"], 1);
    let counts = ok(json!({
        "method": "count", "session": session, "query": {"without_folder": true},
    }));
    assert_eq!(counts["total"], 1);
    assert_eq!(counts["by_kind"]["photo"], 1);

    let folders = ok(json!({"method": "folders", "session": session}));
    assert_eq!(folders["total"], 5);
    assert_eq!(
        folders["folders"],
        json!([{"path": "", "count": 2}, {"path": "DCIM", "count": 2}])
    );
    let totals = ok(json!({"method": "totals", "session": session}));
    assert_eq!(totals["all"]["count"], 5);
    let by_health = totals["by_health"].as_array().unwrap();
    let counted: u64 = by_health.iter().map(|h| h["count"].as_u64().unwrap()).sum();
    let summed: u64 = by_health.iter().map(|h| h["bytes"].as_u64().unwrap()).sum();
    assert_eq!(counted, 5);
    assert_eq!(json!(summed), json!(bytes));
    assert!(
        by_health
            .iter()
            .any(|h| h["name"] == "intact" && h["count"].as_u64() > Some(0))
    );
    let days = ok(json!({"method": "days", "session": session}));
    assert_eq!(days, json!([{"day": 1_709_164_800, "count": 4}]));
    let one = ok(json!({"method": "item", "session": session, "id": jpeg["id"]}));
    assert_eq!(&one, jpeg);
    assert_eq!(
        ok(json!({"method": "item", "session": session, "id": 999})),
        Value::Null
    );

    // Pictures come back as they are on the image; nothing else does.
    assert_eq!(
        preview(&image, &session, &jpeg["id"], 1 << 20),
        Some(fixture.jpeg.clone())
    );
    assert_eq!(
        preview(&image, &session, &carved["id"], 1 << 20),
        Some(fixture.lost.clone())
    );
    assert_eq!(preview(&image, &session, &jpeg["id"], 100), None);
    assert_eq!(preview(&image, &session, &notes["id"], 1 << 20), None);
    assert_eq!(preview(&image, &session, &json!(999), 1 << 20), None);
    assert_eq!(ajian_ffi::preview("not json"), None);

    // Restore three files and one that does not exist.
    let dest = dir.path("out");
    fs::create_dir_all(&dest).unwrap();
    let ids = json!([notes["id"], carved["id"], jpeg["id"], 999]);
    let restore = |folder: &str| {
        let started = ok(json!({
            "method": "restore_start", "image": image, "session": session,
            "ids": ids, "dest": dest, "folder": folder,
        }));
        let state = wait("restore_poll", &started["job"], |state| {
            state["done"] == true
        });
        ok(json!({"method": "job_close", "job": started["job"]}));
        (PathBuf::from(started["folder"].as_str().unwrap()), state)
    };
    let (folder, state) = restore("Ajian card");
    assert_eq!(folder, dest.join("Ajian card"));
    assert_eq!(state["files_done"], 4);
    assert_eq!(state["files_total"], 4);
    assert_eq!(state["saved"], 3);
    assert_eq!(state["failed"], 1);
    assert_eq!(state["cancelled"], false);
    assert_eq!(state["error"], Value::Null);
    let written = fixture.notes.len() + fixture.lost.len() + fixture.jpeg.len();
    assert_eq!(state["saved_bytes"], written);
    assert_eq!(state["bytes_done"], state["bytes_total"]);
    let results = state["results"].as_array().unwrap();
    assert_eq!(results.len(), 4);
    let expected = [&fixture.notes, &fixture.lost, &fixture.jpeg];
    for (result, bytes) in results.iter().zip(expected) {
        let path = PathBuf::from(result["path"].as_str().unwrap());
        assert!(path.starts_with(&folder), "{}", path.display());
        assert_eq!(&fs::read(&path).unwrap(), bytes);
    }
    assert_eq!(results[2]["path"], folder.join("PIC.JPG").to_str().unwrap());
    assert_eq!(results[3]["path"], Value::Null);
    assert!(
        results[3]["error"]
            .as_str()
            .unwrap()
            .contains("no such item")
    );

    // A second restore gets a folder of its own; nothing is overwritten.
    let (again, state) = restore("Ajian card");
    assert_eq!(again, dest.join("Ajian card (2)"));
    assert_eq!(state["saved"], 3);

    // The image is never written to.
    assert_eq!(fs::read(&image).unwrap(), fixture.image);
}

#[test]
fn a_scan_keeps_only_the_kinds_asked_for_and_can_skip_the_deep_scan() {
    let dir = TempDir::new("kinds");
    let image = dir.path("card.img");
    fs::write(&image, fixture().image).unwrap();

    let session = dir.path("photos.ajian");
    let state = scan(&image, &session, json!({"kinds": ["photo"]}));
    assert_eq!(state["found"]["photo"], 3);
    assert_eq!(state["found"]["video"], 0);
    assert_eq!(page(&session, json!({})).len(), 3);

    let session = dir.path("quick.ajian");
    let state = scan(&image, &session, json!({"deep": false}));
    assert_eq!(state["status"], "finished");
    let items = page(&session, json!({}));
    assert_eq!(items.len(), 4);
    assert!(items.iter().all(|item| item["origin"] == "filesystem"));
}

#[test]
fn a_partition_nobody_looked_at_is_counted_until_a_deep_scan() {
    let dir = TempDir::new("parts");
    let fixture = fixture();
    // An MBR disk: a partition of zeros, then the FAT volume.
    let (empty, volume) = (100u32, (fixture.image.len() / SECTOR) as u32);
    let mut disk = vec![0u8; (1 + empty as usize) * SECTOR];
    for (slot, start, sectors) in [(0, 1, empty), (1, 1 + empty, volume)] {
        let entry = &mut disk[446 + slot * 16..462 + slot * 16];
        entry[4] = 6;
        entry[8..12].copy_from_slice(&start.to_le_bytes());
        entry[12..16].copy_from_slice(&sectors.to_le_bytes());
    }
    disk[510..512].copy_from_slice(&[0x55, 0xAA]);
    disk.extend_from_slice(&fixture.image);
    let image = dir.path("disk.img");
    fs::write(&image, &disk).unwrap();

    let unsearched = empty as usize * SECTOR;
    let session = dir.path("quick.ajian");
    let state = scan(&image, &session, json!({"deep": false}));
    assert_eq!(state["unsearched"], unsearched);
    let info = ok(json!({"method": "session_info", "session": session}));
    assert_eq!(info["unsearched"], unsearched);
    assert_eq!(info["deep"], false);
    let items = page(&session, json!({"folder": "Volume 2"}));
    assert_eq!(items.len(), 4);

    let session = dir.path("deep.ajian");
    let state = scan(&image, &session, json!({}));
    assert_eq!(state["unsearched"], 0);
    let info = ok(json!({"method": "session_info", "session": session}));
    assert_eq!(info["unsearched"], 0);
    assert_eq!(info["deep"], true);
}

#[test]
fn a_destination_that_holds_the_image_is_refused() {
    let dir = TempDir::new("holds");
    let images = dir.path("images");
    fs::create_dir_all(&images).unwrap();
    let image = images.join("card.img");
    fs::write(&image, fixture().image).unwrap();
    let session = dir.path("card.ajian");
    scan(&image, &session, json!({}));

    for dest in [&images, &dir.0] {
        let request = json!({
            "method": "restore_start", "image": image, "session": session,
            "ids": [1], "dest": dest, "folder": "Ajian",
        });
        assert!(error(&request.to_string()).contains("holds the image"));
        assert!(!dest.join("Ajian").exists());
    }
    // A folder name cannot lead out of the destination.
    let out = dir.path("out");
    fs::create_dir_all(&out).unwrap();
    for folder in ["..", "../escape", "a/b", "a\\b", "", "C:"] {
        let request = json!({
            "method": "restore_start", "image": image, "session": session,
            "ids": [1], "dest": out, "folder": folder,
        });
        assert!(
            error(&request.to_string()).contains("not valid"),
            "{folder}"
        );
    }
    assert!(!dir.path("escape").exists());
}

#[test]
fn a_stopped_scan_leaves_a_session_that_opens() {
    let dir = TempDir::new("stop");
    // No filesystem: the whole file is searched as raw data.
    let image = dir.path("blank.img");
    fs::File::create(&image)
        .unwrap()
        .set_len(256 << 20)
        .unwrap();
    let session = dir.path("blank.ajian");
    let job =
        ok(json!({"method": "scan_start", "image": image, "session": session}))["job"].clone();
    ok(json!({"method": "scan_pause", "job": job}));
    let state = ok(json!({"method": "scan_poll", "job": job}));
    assert!(
        matches!(state["status"].as_str(), Some("paused" | "finished")),
        "{state}"
    );
    ok(json!({"method": "scan_resume", "job": job}));
    ok(json!({"method": "scan_stop", "job": job}));
    let state = wait("scan_poll", &job, scan_over);
    let status = state["status"].as_str().unwrap();
    assert!(matches!(status, "stopped" | "finished"), "{state}");
    ok(json!({"method": "job_close", "job": job}));

    let info = ok(json!({"method": "session_info", "session": session}));
    assert_eq!(info["finished"], status == "finished");
    assert_eq!(info["items"], 0);
    // A closed job is gone.
    assert!(error(&json!({"method": "scan_poll", "job": job}).to_string()).contains("no scan"));
}

#[test]
fn bad_requests_and_damaged_files_come_back_as_errors() {
    let dir = TempDir::new("bad");
    let image = dir.path("card.img");
    fs::write(&image, fixture().image).unwrap();

    assert!(error("").contains("bad request"));
    assert!(error("{").contains("bad request"));
    assert!(error("[1, 2]").contains("bad request"));
    assert!(error(r#"{"method": "format_disk"}"#).contains("bad request"));
    assert!(error(r#"{"method": "page", "session": 7}"#).contains("bad request"));
    assert!(error(r#"{"method": "scan_poll", "job": -1}"#).contains("bad request"));
    assert!(error(r#"{"method": "scan_poll", "job": 123456789}"#).contains("no scan"));
    assert!(error(r#"{"method": "restore_poll", "job": 123456789}"#).contains("no restore"));
    ok(json!({"method": "job_close", "job": 123_456_789}));

    let missing = dir.path("missing.img");
    error(&json!({"method": "open_image", "path": missing}).to_string());
    error(&json!({"method": "scan_start", "image": missing, "session": dir.path("s")}).to_string());
    assert!(!dir.path("s").exists());

    // A session never replaces a file that is already there.
    let taken = dir.path("taken.ajian");
    fs::write(&taken, b"mine").unwrap();
    error(&json!({"method": "scan_start", "image": image, "session": taken}).to_string());
    assert_eq!(fs::read(&taken).unwrap(), b"mine");

    // Not a session file at all, and a session file cut short.
    for method in ["session_info", "folders", "totals", "days"] {
        error(&json!({"method": method, "session": taken}).to_string());
        error(&json!({"method": method, "session": dir.path("none.ajian")}).to_string());
    }
    let session = dir.path("card.ajian");
    scan(&image, &session, json!({}));
    let whole = fs::read(&session).unwrap();
    let cut = dir.path("cut.ajian");
    fs::write(&cut, &whole[..whole.len() / 2]).unwrap();
    let request = json!({"method": "page", "session": cut, "offset": 0, "limit": 10});
    let answer: Value = serde_json::from_str(&ajian_ffi::call(&request.to_string())).unwrap();
    assert!(answer.get("ok").is_some() || answer.get("error").is_some());
    assert_eq!(preview(&image, &taken, &json!(1), 1 << 20), None);
    assert_eq!(preview(&missing, &session, &json!(1), 1 << 20), None);

    // A huge page is cut down, and an offset past the end is empty.
    let request = json!({
        "method": "page", "session": session, "offset": u64::MAX, "limit": u32::MAX,
        "query": {"kinds": ["photo", "video"], "descending": true},
    });
    assert_eq!(ok(request)["items"], json!([]));
}

#[test]
fn the_c_functions_pass_buffers_both_ways() {
    use ajian_ffi::{ajian_call, ajian_free, ajian_preview};

    let call = |request: &[u8]| -> Value {
        let mut len = 0usize;
        // SAFETY: the request is a live slice and `len` a live `usize`; the
        // answer is read and released once, with the length it came with.
        unsafe {
            let answer = ajian_call(request.as_ptr(), request.len(), &raw mut len);
            assert!(!answer.is_null());
            let value = serde_json::from_slice(std::slice::from_raw_parts(answer, len)).unwrap();
            ajian_free(answer, len);
            value
        }
    };
    assert!(call(br#"{"method": "scan_poll", "job": 0}"#)["error"].is_string());
    assert!(call(b"")["error"].is_string());
    assert!(call(&[0xFF, 0xFE])["error"].is_string());

    let mut len = 7usize;
    // SAFETY: null pointers are allowed and answered without being read;
    // `len` is a live `usize`.
    unsafe {
        let request = b"{}";
        let answer = ajian_call(std::ptr::null(), 5, &raw mut len);
        assert!(!answer.is_null());
        ajian_free(answer, len);
        assert!(ajian_call(request.as_ptr(), 2, std::ptr::null_mut()).is_null());
        assert!(ajian_preview(request.as_ptr(), 2, &raw mut len).is_null());
        assert_eq!(len, 0);
        assert!(ajian_preview(request.as_ptr(), 2, std::ptr::null_mut()).is_null());
        ajian_free(std::ptr::null_mut(), 0);
    }
}

/// Scans the drive at `device` into `session` and waits for the end.
/// `direct` opens it as this user, without the system's prompt.
fn scan_device(device: &Path, session: &Path, direct: bool) -> Value {
    let job = ok(json!({
        "method": "scan_device", "device": device, "name": "Kartu uji",
        "session": session, "direct": direct, "kinds": [],
        "kind": "sd_card",
    }))["job"]
        .clone();
    let state = wait("scan_poll", &job, scan_over);
    ok(json!({"method": "job_close", "job": job}));
    state
}

/// Restores `ids` of `session` into `dest` and returns the last state.
fn restore_all(session: &Path, ids: &[i64], dest: &Path) -> Value {
    let started = ok(json!({
        "method": "restore_start", "session": session, "ids": ids, "dest": dest,
        "folder": "Ajian",
    }));
    let job = started["job"].clone();
    let state = wait("restore_poll", &job, |state| state["done"] == true);
    ok(json!({"method": "job_close", "job": job}));
    state
}

fn id_of(items: &[Value], name: &str) -> i64 {
    items
        .iter()
        .find(|item| item["name"]["value"] == name)
        .unwrap_or_else(|| panic!("no {name} in {items:?}"))["id"]
        .as_i64()
        .unwrap()
}

#[test]
fn scans_previews_and_restores_a_drive_read_directly() {
    let dir = TempDir::new("device");
    let fixture = fixture();
    // An ordinary file stands in for the device node.
    let device = dir.path("rdisk-stand-in");
    fs::write(&device, &fixture.image).unwrap();
    let session = dir.path("drive.ajian");

    let state = scan_device(&device, &session, true);
    assert_eq!(state["status"], "finished", "{state}");
    assert!(state["access"].is_null(), "{state}");

    let info = ok(json!({"method": "session_info", "session": session}));
    assert_eq!(info["name"], "Kartu uji");
    assert_eq!(info["size"], fixture.image.len());
    assert_eq!(info["device"], device.to_str().unwrap());
    assert_eq!(info["device_open"], true);
    assert_eq!(info["drive_kind"], "sd_card");
    assert_eq!(info["unreadable"], 0);
    let status = ok(json!({"method": "device_status", "sessions": [session]}));
    assert_eq!(status["open"], json!([true]));

    // Previews and restores read the drive the session keeps open: no
    // image is named.
    let items = page(&session, json!({}));
    let shot = id_of(&items, "SHOT.PNG");
    let request = json!({"session": session, "id": shot, "max_bytes": 1 << 20});
    assert_eq!(
        ajian_ffi::preview(&request.to_string()),
        Some(fixture.shot.clone())
    );
    let out = dir.path("out");
    fs::create_dir_all(&out).unwrap();
    let pic = id_of(&items, "PIC.JPG");
    let state = restore_all(&session, &[pic, shot], &out);
    assert_eq!(state["saved"], 2, "{state}");
    let written: Vec<Vec<u8>> = state["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|result| fs::read(result["path"].as_str().unwrap()).unwrap())
        .collect();
    assert_eq!(written, vec![fixture.jpeg.clone(), fixture.shot.clone()]);
    // A folder that holds the drive is no place to restore to.
    let request = json!({
        "method": "restore_start", "session": session, "ids": [pic], "dest": dir.0,
        "folder": "Ajian",
    });
    assert!(error(&request.to_string()).contains("on the drive being recovered"));
    assert!(!dir.path("Ajian").exists());
    // Files never go into the destination itself, only into a new folder.
    let request = json!({
        "method": "restore_start", "session": session, "ids": [pic], "dest": out,
    });
    assert!(error(&request.to_string()).contains("folder"));
    // The drive was only read.
    assert_eq!(fs::read(&device).unwrap(), fixture.image);

    // The same session file elsewhere has no open drive, as after a
    // restart: it still pages, and previews and restores say why not.
    let moved = dir.path("moved.ajian");
    fs::copy(&session, &moved).unwrap();
    let info = ok(json!({"method": "session_info", "session": moved}));
    assert_eq!(info["device_open"], false);
    assert_eq!(page(&moved, json!({})).len(), items.len());
    let request = json!({"session": moved, "id": shot, "max_bytes": 1 << 20});
    assert_eq!(ajian_ffi::preview(&request.to_string()), None);
    let request = json!({
        "method": "restore_start", "session": moved, "ids": [pic], "dest": out,
        "folder": "Ajian",
    });
    assert!(error(&request.to_string()).contains("not open"));
    // Naming an image does not make a session of a drive read a file.
    let request = json!({
        "method": "restore_start", "session": moved, "ids": [pic], "dest": out,
        "image": device, "folder": "Ajian",
    });
    assert!(error(&request.to_string()).contains("not open"));
    let status = ok(json!({"method": "device_status", "sessions": [moved]}));
    assert_eq!(status["open"], json!([false]));

    // Given up right after its end, a scan leaves nothing either, and the
    // other session keeps the drive.
    let late = dir.path("late.ajian");
    scan_device(&device, &late, true);
    ok(json!({"method": "session_discard", "session": late}));
    assert!(!late.exists());
    let status = ok(json!({"method": "device_status", "sessions": [late, session]}));
    assert_eq!(status["open"], json!([false, true]));
    // Only session files are ever removed.
    error(&json!({"method": "session_discard", "session": device}).to_string());
    assert_eq!(fs::read(&device).unwrap(), fixture.image);

    // Once let go of, the drive is not read again for that session.
    ok(json!({"method": "device_close", "session": session}));
    let status = ok(json!({"method": "device_status", "sessions": [session]}));
    assert_eq!(status["open"], json!([false]));
    let request = json!({"session": session, "id": shot, "max_bytes": 1 << 20});
    assert_eq!(ajian_ffi::preview(&request.to_string()), None);
}

#[test]
fn a_drive_that_does_not_open_ends_the_job_with_the_reason() {
    let dir = TempDir::new("no-device");
    let session = dir.path("none.ajian");

    let state = scan_device(&dir.path("missing"), &session, true);
    assert_eq!(state["status"], "failed", "{state}");
    assert_eq!(state["access"], "failed");
    assert!(state["error"].as_str().unwrap().contains("missing"));
    assert!(!session.exists(), "no session without a drive");

    // Only a whole disk is ever handed to the system's prompt.
    let state = scan_device(Path::new("/etc/hosts"), &session, false);
    assert_eq!(state["status"], "failed", "{state}");
    assert_eq!(state["access"], "failed");
    assert!(
        state["error"]
            .as_str()
            .unwrap()
            .contains("not a whole disk")
    );
    assert!(!session.exists());

    // An empty "drive" is a card reader without a card.
    let empty = dir.path("empty");
    fs::write(&empty, b"").unwrap();
    let state = scan_device(&empty, &session, true);
    assert_eq!(state["access"], "no_card", "{state}");

    // Another drive took the place of the one the user chose.
    let other = dir.path("other");
    fs::write(&other, vec![0u8; 4096]).unwrap();
    let job = ok(json!({
        "method": "scan_device", "device": other, "name": "x", "size": 8192,
        "session": session, "direct": true,
    }))["job"]
        .clone();
    let state = wait("scan_poll", &job, scan_over);
    assert_eq!(state["access"], "replaced", "{state}");
    assert!(!session.exists());

    // Of the right size, but not the one that was chosen.
    #[cfg(unix)]
    {
        let job = ok(json!({
            "method": "scan_device", "device": other, "name": "x", "size": 4096,
            "registry_id": 1, "session": session, "direct": true,
        }))["job"]
            .clone();
        let state = wait("scan_poll", &job, scan_over);
        assert_eq!(state["access"], "replaced", "{state}");
        assert!(!session.exists());
    }

    // A session file is never overwritten.
    fs::write(&session, b"keep").unwrap();
    let request = json!({
        "method": "scan_device", "device": empty, "name": "x", "session": session,
        "direct": true,
    });
    assert!(error(&request.to_string()).contains("already exists"));
    assert_eq!(fs::read(&session).unwrap(), b"keep");
}

/// A real device node, read directly: a disk image attached without
/// mounting (`hdiutil attach -nomount card.img` gives `/dev/disk4`; its
/// owner may read `/dev/rdisk4`). Runs only where it is named:
///
/// - `AJIAN_TEST_DEVICE`: the raw node, such as `/dev/rdisk4`
/// - `AJIAN_TEST_FILES` (optional): a folder with the files that were on
///   the volume; every one of them must come back byte for byte
/// - `AJIAN_TEST_DEVICE_VOLUME` (optional): a folder on a mounted volume of
///   the same disk, which a restore must refuse
#[test]
fn a_device_node_scans_and_restores_byte_for_byte() {
    let Ok(device) = std::env::var("AJIAN_TEST_DEVICE") else {
        eprintln!("skipped: needs AJIAN_TEST_DEVICE");
        return;
    };
    let dir = TempDir::new("real-device");
    let session = dir.path("device.ajian");
    let state = scan_device(Path::new(&device), &session, true);
    assert_eq!(state["status"], "finished", "{state}");
    let info = ok(json!({"method": "session_info", "session": session}));
    assert_eq!(info["device"], device.as_str());
    eprintln!(
        "{device}: {} bytes, {} items, {} bytes unreadable",
        info["size"], info["items"], state["unreadable"]
    );

    let mut ids = Vec::new();
    let mut offset = 0;
    loop {
        let page = ok(json!({
            "method": "page", "session": session, "offset": offset, "limit": 500,
        }));
        let items = page["items"].as_array().unwrap();
        ids.extend(items.iter().map(|item| item["id"].as_i64().unwrap()));
        offset += items.len();
        if items.len() < 500 {
            break;
        }
    }

    if let Ok(volume) = std::env::var("AJIAN_TEST_DEVICE_VOLUME") {
        let request = json!({
            "method": "restore_start", "session": session, "ids": ids, "dest": volume,
            "folder": "Ajian",
        });
        assert!(error(&request.to_string()).contains("on the drive being recovered"));
        assert!(!Path::new(&volume).join("Ajian").exists());
        eprintln!("a restore onto {volume} was refused");
    }

    let Ok(originals) = std::env::var("AJIAN_TEST_FILES") else {
        return;
    };
    let out = dir.path("out");
    fs::create_dir_all(&out).unwrap();
    let state = restore_all(&session, &ids, &out);
    let restored: Vec<Vec<u8>> = state["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|result| result["path"].as_str())
        .map(|path| fs::read(path).unwrap())
        .collect();
    eprintln!("restored {} of {} items", restored.len(), ids.len());
    let mut found = 0;
    for entry in fs::read_dir(&originals).unwrap() {
        let path = entry.unwrap().path();
        let original = fs::read(&path).unwrap();
        assert!(
            restored.contains(&original),
            "{} did not come back byte for byte",
            path.display()
        );
        found += 1;
    }
    assert!(found > 0, "no originals in {originals}");
    eprintln!("all {found} originals came back byte for byte");
}

#[test]
fn a_name_and_a_date_from_inside_the_file_say_so() {
    use ajian_model::{FoundItem, Origin, Provenance, Sourced, State};
    let dir = TempDir::new("from-content");
    let path = dir.path("card.ajian");
    let info = ajian_session::SourceInfo {
        name: "card.img".into(),
        size: 1,
        identifier: String::new(),
        started: 0,
    };
    let mut session = ajian_session::Session::create(&path, &info).unwrap();
    let mut item = FoundItem::new(1, vec![], Origin::Carved, State::Deleted);
    item.name = Some(Sourced::new("a.jpg".into(), Provenance::Derived));
    item.modified = Some(Sourced::new(60, Provenance::Content));
    item.modified_offset = Some(420);
    item.created = Some(Sourced::new(30, Provenance::Content));
    item.device = Some(Sourced::new("Canon EOS R6".into(), Provenance::Content));
    session.add_items(&[item]).unwrap();
    drop(session);

    let item = ok(json!({"method": "item", "session": path, "id": 1}));
    assert_eq!(item["name"], json!({"value": "a.jpg", "from": "derived"}));
    assert_eq!(
        item["modified"],
        json!({"value": 60, "from": "content", "offset": 420})
    );
    assert_eq!(item["created"], json!({"value": 30, "from": "content"}));
    assert_eq!(
        item["device"],
        json!({"value": "Canon EOS R6", "from": "content"})
    );
}
