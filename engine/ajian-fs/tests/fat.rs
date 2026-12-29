//! FAT12, FAT16 and FAT32 volumes built in memory, scanned, and read back.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use ajian_fs::{FsKind, VolumeInfo, scan};
use ajian_io::{MemSource, ReadAt};
use ajian_model::{Extent, FoundItem, Kind, Origin, Provenance, State};

const SECTOR: usize = 512;
const END_OF_CHAIN: u32 = 0x0FFF_FFFF;
const ATTR_DIRECTORY: u8 = 0x10;
const ATTR_VOLUME: u8 = 0x08;

/// 2024-02-29 12:34:56 and what it is in Unix seconds.
const MODIFIED: Stamp = Stamp::new(2024, 2, 29, 12, 34, 56, 0);
const MODIFIED_UNIX: i64 = 1_709_210_096;
/// 2023-12-31 23:59:58 plus 1.5 s.
const CREATED: Stamp = Stamp::new(2023, 12, 31, 23, 59, 58, 150);
const CREATED_UNIX: i64 = 1_704_067_199;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bits {
    B12,
    B16,
    B32,
}

/// A date and time as FAT stores them.
#[derive(Debug, Clone, Copy)]
struct Stamp {
    date: u16,
    time: u16,
    centis: u8,
}

impl Stamp {
    const fn new(y: u16, mo: u16, d: u16, h: u16, mi: u16, s: u16, centis: u8) -> Self {
        Self {
            date: (y - 1980) << 9 | mo << 5 | d,
            time: h << 11 | mi << 5 | (s / 2),
            centis,
        }
    }
}

/// A directory of the volume being built.
#[derive(Debug, Clone, Copy)]
enum DirRef {
    Root,
    At(u32),
}

/// A directory entry that was written: where its 32-byte slots are (long
/// name first, short entry last) and its first cluster.
#[derive(Debug, Clone)]
struct Entry {
    slots: Vec<usize>,
    start: u32,
}

impl Entry {
    fn short_slot(&self) -> usize {
        *self.slots.last().unwrap()
    }
}

/// A FAT volume under construction. The allocation table lives in `fat`
/// and is written into the image by `finish`.
struct Vol {
    img: Vec<u8>,
    bits: Bits,
    cluster_size: usize,
    fat: Vec<u32>,
    fat_start: usize,
    fat_len: usize,
    root_start: usize,
    root_entries: usize,
    data_start: usize,
    modified: Stamp,
    created: Stamp,
    aliases: u32,
}

impl Vol {
    fn format(bits: Bits, sectors_per_cluster: usize, clusters: usize) -> Self {
        let (reserved, root_entries, entry_bits) = match bits {
            Bits::B12 => (1, 224, 12),
            Bits::B16 => (1, 512, 16),
            Bits::B32 => (32, 0, 32),
        };
        let fat_sectors = ((clusters + 2) * entry_bits).div_ceil(8).div_ceil(SECTOR);
        let root_sectors = root_entries * 32 / SECTOR;
        let data_sector = reserved + 2 * fat_sectors + root_sectors;
        let total = data_sector + clusters * sectors_per_cluster;

        let mut img = vec![0u8; total * SECTOR];
        img[..3].copy_from_slice(&[0xEB, 0x3C, 0x90]);
        img[3..11].copy_from_slice(b"MSDOS5.0");
        put16(&mut img, 11, SECTOR as u16);
        img[13] = sectors_per_cluster as u8;
        put16(&mut img, 14, reserved as u16);
        img[16] = 2;
        put16(&mut img, 17, root_entries as u16);
        if total < 0x1_0000 {
            put16(&mut img, 19, total as u16);
        } else {
            put32(&mut img, 32, total as u32);
        }
        img[21] = 0xF8;
        if bits == Bits::B32 {
            put32(&mut img, 36, fat_sectors as u32);
            put32(&mut img, 44, 2);
            img[66] = 0x29;
            img[71..82].copy_from_slice(b"NO NAME    ");
            img[82..90].copy_from_slice(b"FAT32   ");
        } else {
            put16(&mut img, 22, fat_sectors as u16);
            img[38] = 0x29;
            img[43..54].copy_from_slice(b"NO NAME    ");
            img[54..62].copy_from_slice(b"FAT     ");
        }
        img[510] = 0x55;
        img[511] = 0xAA;

        let mut fat = vec![0u32; clusters + 2];
        fat[0] = 0x0FFF_FFF8;
        fat[1] = END_OF_CHAIN;
        if bits == Bits::B32 {
            fat[2] = END_OF_CHAIN;
        }
        Self {
            img,
            bits,
            cluster_size: sectors_per_cluster * SECTOR,
            fat,
            fat_start: reserved * SECTOR,
            fat_len: fat_sectors * SECTOR,
            root_start: (reserved + 2 * fat_sectors) * SECTOR,
            root_entries,
            data_start: data_sector * SECTOR,
            modified: MODIFIED,
            created: CREATED,
            aliases: 0,
        }
    }

    fn cluster_offset(&self, cluster: u32) -> usize {
        self.data_start + (cluster as usize - 2) * self.cluster_size
    }

    fn clusters_for(&self, len: usize) -> usize {
        len.div_ceil(self.cluster_size)
    }

    /// The first `count` free clusters, lowest first.
    fn free_clusters(&self, count: usize) -> Vec<u32> {
        let found: Vec<u32> = (2..self.fat.len() as u32)
            .filter(|c| self.fat[*c as usize] == 0)
            .take(count)
            .collect();
        assert_eq!(found.len(), count, "volume is full");
        found
    }

    /// Marks `clusters` as one chain in this order.
    fn link(&mut self, clusters: &[u32]) {
        for pair in clusters.windows(2) {
            self.fat[pair[0] as usize] = pair[1];
        }
        if let Some(last) = clusters.last() {
            self.fat[*last as usize] = END_OF_CHAIN;
        }
    }

    fn chain(&self, start: u32) -> Vec<u32> {
        let mut chain = Vec::new();
        let mut cluster = start;
        while cluster >= 2 && (cluster as usize) < self.fat.len() && chain.len() < self.fat.len() {
            chain.push(cluster);
            cluster = self.fat[cluster as usize];
        }
        chain
    }

    fn dir_start(&self, dir: DirRef) -> Option<u32> {
        match dir {
            DirRef::At(cluster) => Some(cluster),
            DirRef::Root if self.bits == Bits::B32 => Some(2),
            DirRef::Root => None,
        }
    }

    fn dir_slots(&self, dir: DirRef) -> Vec<usize> {
        match self.dir_start(dir) {
            None => (0..self.root_entries)
                .map(|i| self.root_start + i * 32)
                .collect(),
            Some(start) => self
                .chain(start)
                .into_iter()
                .flat_map(|c| {
                    let at = self.cluster_offset(c);
                    (0..self.cluster_size / 32).map(move |i| at + i * 32)
                })
                .collect(),
        }
    }

    /// `count` unused slots in a row at the end of `dir`, which grows by a
    /// cluster when it is full.
    fn free_slots(&mut self, dir: DirRef, count: usize) -> Vec<usize> {
        loop {
            let slots = self.dir_slots(dir);
            let used = slots
                .iter()
                .position(|at| self.img[*at] == 0)
                .unwrap_or(slots.len());
            if slots.len() - used >= count {
                return slots[used..used + count].to_vec();
            }
            let start = self.dir_start(dir).expect("the fixed root is full");
            let last = *self.chain(start).last().unwrap();
            let more = self.free_clusters(1)[0];
            self.fat[last as usize] = more;
            self.fat[more as usize] = END_OF_CHAIN;
        }
    }

    /// Writes a directory entry, with long-name entries before it when the
    /// name is not a plain upper-case 8.3 name.
    fn add_entry(&mut self, dir: DirRef, name: &str, attr: u8, start: u32, size: u32) -> Entry {
        let (short, needs_long) = match plain_short_name(name) {
            Some(short) => (short, false),
            None => {
                self.aliases += 1;
                (alias(name, self.aliases), true)
            }
        };
        let mut entries: Vec<[u8; 32]> = Vec::new();
        if needs_long {
            let mut units: Vec<u16> = name.encode_utf16().collect();
            if !units.len().is_multiple_of(13) {
                units.push(0);
                while !units.len().is_multiple_of(13) {
                    units.push(0xFFFF);
                }
            }
            let count = units.len() / 13;
            for number in (1..=count).rev() {
                let part = &units[(number - 1) * 13..number * 13];
                let mut e = [0u8; 32];
                e[0] = number as u8 | if number == count { 0x40 } else { 0 };
                e[11] = 0x0F;
                e[13] = checksum(&short);
                for (i, unit) in part.iter().enumerate() {
                    let at = match i {
                        0..5 => 1 + i * 2,
                        5..11 => 14 + (i - 5) * 2,
                        _ => 28 + (i - 11) * 2,
                    };
                    e[at..at + 2].copy_from_slice(&unit.to_le_bytes());
                }
                entries.push(e);
            }
        }
        let mut e = [0u8; 32];
        e[..11].copy_from_slice(&short);
        e[11] = attr;
        e[13] = self.created.centis;
        e[14..16].copy_from_slice(&self.created.time.to_le_bytes());
        e[16..18].copy_from_slice(&self.created.date.to_le_bytes());
        e[20..22].copy_from_slice(&((start >> 16) as u16).to_le_bytes());
        e[22..24].copy_from_slice(&self.modified.time.to_le_bytes());
        e[24..26].copy_from_slice(&self.modified.date.to_le_bytes());
        e[26..28].copy_from_slice(&(start as u16).to_le_bytes());
        e[28..32].copy_from_slice(&size.to_le_bytes());
        entries.push(e);

        let slots = self.free_slots(dir, entries.len());
        for (at, e) in slots.iter().zip(&entries) {
            self.img[*at..*at + 32].copy_from_slice(e);
        }
        Entry { slots, start }
    }

    /// A file whose data sits in `clusters`, in that order.
    fn add_file_at(&mut self, dir: DirRef, name: &str, data: &[u8], clusters: &[u32]) -> Entry {
        assert_eq!(clusters.len(), self.clusters_for(data.len()));
        self.link(clusters);
        for (cluster, chunk) in clusters.iter().zip(data.chunks(self.cluster_size)) {
            let at = self.cluster_offset(*cluster);
            self.img[at..at + chunk.len()].copy_from_slice(chunk);
        }
        let start = clusters.first().copied().unwrap_or(0);
        self.add_entry(dir, name, 0x20, start, data.len() as u32)
    }

    /// A file in the first free clusters.
    fn add_file(&mut self, dir: DirRef, name: &str, data: &[u8]) -> Entry {
        let clusters = self.free_clusters(self.clusters_for(data.len()));
        self.add_file_at(dir, name, data, &clusters)
    }

    fn mkdir_at(&mut self, parent: DirRef, name: &str, cluster: u32) -> (Entry, DirRef) {
        self.link(&[cluster]);
        let at = self.cluster_offset(cluster);
        self.img[at..at + self.cluster_size].fill(0);
        let parent_cluster = match parent {
            DirRef::Root => 0,
            DirRef::At(c) => c,
        };
        for (i, (name, target)) in [(".", cluster), ("..", parent_cluster)].iter().enumerate() {
            let e = &mut self.img[at + i * 32..at + (i + 1) * 32];
            e[..11].fill(b' ');
            e[..name.len()].copy_from_slice(name.as_bytes());
            e[11] = ATTR_DIRECTORY;
            e[20..22].copy_from_slice(&((*target >> 16) as u16).to_le_bytes());
            e[26..28].copy_from_slice(&(*target as u16).to_le_bytes());
        }
        let entry = self.add_entry(parent, name, ATTR_DIRECTORY, cluster, 0);
        (entry, DirRef::At(cluster))
    }

    fn mkdir(&mut self, parent: DirRef, name: &str) -> (Entry, DirRef) {
        let cluster = self.free_clusters(1)[0];
        self.mkdir_at(parent, name, cluster)
    }

    /// Deletes the way an operating system does: the first byte of every
    /// slot becomes 0xE5 and the chain is cleared. The data stays.
    fn delete(&mut self, entry: &Entry) {
        for at in &entry.slots {
            self.img[*at] = 0xE5;
        }
        for cluster in self.chain(entry.start) {
            self.fat[cluster as usize] = 0;
        }
    }

    /// The free space the scan should report.
    fn free_runs(&self) -> Vec<Extent> {
        let mut runs: Vec<Extent> = Vec::new();
        for cluster in 2..self.fat.len() as u32 {
            if self.fat[cluster as usize] != 0 {
                continue;
            }
            let offset = self.cluster_offset(cluster) as u64;
            match runs.last_mut() {
                Some(last) if last.end() == Some(offset) => last.len += self.cluster_size as u64,
                _ => runs.push(Extent::new(offset, self.cluster_size as u64)),
            }
        }
        runs
    }

    /// Writes both copies of the allocation table and returns the image.
    fn finish(mut self) -> Vec<u8> {
        let mut table = vec![0u8; self.fat_len];
        for (i, value) in self.fat.iter().enumerate() {
            match self.bits {
                Bits::B12 => {
                    let at = i * 3 / 2;
                    let v = (*value & 0xFFF) as u16;
                    if i % 2 == 0 {
                        table[at] = v as u8;
                        table[at + 1] = (table[at + 1] & 0xF0) | (v >> 8) as u8;
                    } else {
                        table[at] = (table[at] & 0x0F) | ((v << 4) as u8);
                        table[at + 1] = (v >> 4) as u8;
                    }
                }
                Bits::B16 => put16(&mut table, i * 2, *value as u16),
                Bits::B32 => put32(&mut table, i * 4, *value),
            }
        }
        for copy in 0..2 {
            let at = self.fat_start + copy * self.fat_len;
            self.img[at..at + self.fat_len].copy_from_slice(&table);
        }
        self.img
    }
}

fn put16(buf: &mut [u8], at: usize, value: u16) {
    buf[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

fn put32(buf: &mut [u8], at: usize, value: u32) {
    buf[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn checksum(short: &[u8; 11]) -> u8 {
    short
        .iter()
        .fold(0u8, |sum, b| sum.rotate_right(1).wrapping_add(*b))
}

/// The 11 bytes of `name` when it is an upper-case 8.3 name already.
fn plain_short_name(name: &str) -> Option<[u8; 11]> {
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
    let fits = |part: &str, max: usize| {
        part.len() <= max
            && part
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b"_~-".contains(&b))
    };
    if stem.is_empty() || !fits(stem, 8) || !fits(ext, 3) {
        return None;
    }
    let mut short = [b' '; 11];
    short[..stem.len()].copy_from_slice(stem.as_bytes());
    short[8..8 + ext.len()].copy_from_slice(ext.as_bytes());
    Some(short)
}

/// A short alias like `HOLIDA~3JPE` for a long name.
fn alias(name: &str, number: u32) -> [u8; 11] {
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
    let clean = |part: &str, max: usize| -> Vec<u8> {
        part.bytes()
            .filter(u8::is_ascii_alphanumeric)
            .map(|b| b.to_ascii_uppercase())
            .take(max)
            .collect()
    };
    let tail = format!("~{number}");
    let mut base = clean(stem, 8 - tail.len());
    if base.is_empty() {
        base.push(b'X');
    }
    base.extend_from_slice(tail.as_bytes());
    let ext = clean(ext, 3);
    let mut short = [b' '; 11];
    short[..base.len()].copy_from_slice(&base);
    short[8..8 + ext.len()].copy_from_slice(&ext);
    short
}

/// Repeatable bytes that differ from cluster to cluster.
fn pattern(seed: u32, len: usize) -> Vec<u8> {
    let mut state = seed.wrapping_mul(2_654_435_761).max(1);
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state >> 8) as u8
        })
        .collect()
}

struct Scan {
    info: Option<VolumeInfo>,
    items: Vec<FoundItem>,
    source: MemSource,
}

impl Scan {
    fn item(&self, name: &str) -> &FoundItem {
        let mut found = self.items.iter().filter(|i| name_of(i) == name);
        let item = found
            .next()
            .unwrap_or_else(|| panic!("no item named {name:?} in {:?}", self.names()));
        assert!(found.next().is_none(), "{name:?} is reported twice");
        item
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.items.iter().map(path_of).collect();
        names.sort();
        names
    }

    /// The bytes the item's extents lead to, cut to its size.
    fn read(&self, item: &FoundItem) -> Vec<u8> {
        let mut data = Vec::new();
        for extent in &item.extents {
            let mut buf = vec![0u8; extent.len as usize];
            self.source.read_exact_at(extent.offset, &mut buf).unwrap();
            data.extend_from_slice(&buf);
        }
        assert!(data.len() as u64 >= item.size, "extents cover the size");
        data.truncate(item.size as usize);
        data
    }
}

fn name_of(item: &FoundItem) -> &str {
    &item.name.as_ref().unwrap().value
}

fn path_of(item: &FoundItem) -> String {
    let folder = &item.folder.as_ref().unwrap().value;
    if folder.is_empty() {
        name_of(item).to_owned()
    } else {
        format!("{folder}/{}", name_of(item))
    }
}

/// Scans an image and checks what must hold for any input: every extent is
/// inside the source, and the free space is ascending and merged.
fn scan_image(img: Vec<u8>) -> Scan {
    let source = MemSource::new(img);
    let mut items = Vec::new();
    let info = scan(&source, &mut |item| items.push(item)).unwrap();
    let size = source.size();
    for item in &items {
        let covered: u64 = item.extents.iter().map(|e| e.len).sum();
        assert!(covered >= item.size, "{item:?}");
        for extent in &item.extents {
            assert!(extent.end().unwrap() <= size, "{item:?} leaves the source");
        }
        assert_eq!(item.origin, Origin::Filesystem);
        assert_eq!(item.name.as_ref().unwrap().from, Provenance::Filesystem);
        assert_eq!(item.folder.as_ref().unwrap().from, Provenance::Filesystem);
    }
    if let Some(info) = &info {
        let mut previous_end = 0;
        for run in &info.unallocated {
            assert!(run.len > 0);
            assert!(run.offset > previous_end, "free runs ascend and are merged");
            assert!(run.offset >= info.data_offset);
            previous_end = run.end().unwrap();
            assert!(previous_end <= size);
        }
    }
    Scan {
        info,
        items,
        source,
    }
}

fn variants() -> Vec<(Bits, FsKind, Vol)> {
    vec![
        (Bits::B12, FsKind::Fat12, Vol::format(Bits::B12, 1, 2000)),
        (Bits::B16, FsKind::Fat16, Vol::format(Bits::B16, 4, 5000)),
        (Bits::B32, FsKind::Fat32, Vol::format(Bits::B32, 1, 66_000)),
    ]
}

#[test]
fn existing_files_come_back_with_names_folders_dates_and_bytes() {
    for (_, kind, mut vol) in variants() {
        let cs = vol.cluster_size;
        vol.add_entry(DirRef::Root, "MYCARD", ATTR_VOLUME, 0, 0);
        let hello = pattern(1, 100);
        vol.add_file(DirRef::Root, "HELLO.TXT", &hello);
        let (_, photos) = vol.mkdir(DirRef::Root, "Photos");
        let (_, trip) = vol.mkdir(photos, "Trip to Bali 2024");
        vol.modified = Stamp::new(2000, 3, 1, 0, 0, 0, 0);
        vol.created = Stamp::new(1980, 1, 1, 0, 0, 0, 0);
        let photo = pattern(2, cs * 3 + 17);
        vol.add_file(trip, "Sunset \u{2013} pantai Kuta.jpeg", &photo);
        vol.modified = MODIFIED;
        vol.created = CREATED;
        // Exactly 13 and 26 characters: long names with no terminator.
        let thirteen = pattern(3, cs);
        vol.add_file(trip, "thirteen.jpeg", &thirteen);
        let twenty_six = pattern(4, 5);
        vol.add_file(photos, "twenty-six characters.docx", &twenty_six);
        vol.add_file(photos, "EMPTY.BIN", &[]);
        let long = "a".repeat(250) + ".mp4";
        vol.add_file(DirRef::Root, &long, &pattern(5, 9));
        let free = vol.free_runs();
        let data_offset = vol.data_start as u64;

        let scan = scan_image(vol.finish());
        let info = scan.info.clone().unwrap();
        assert_eq!(info.kind, kind);
        assert_eq!(info.label.as_deref(), Some("MYCARD"));
        assert_eq!(info.cluster_size, cs as u64);
        assert_eq!(info.data_offset, data_offset);
        assert_eq!(info.unallocated, free);

        // Folders, the label and the dot entries are not items.
        assert_eq!(
            scan.names(),
            [
                "HELLO.TXT".to_owned(),
                "Photos/EMPTY.BIN".to_owned(),
                "Photos/Trip to Bali 2024/Sunset \u{2013} pantai Kuta.jpeg".to_owned(),
                "Photos/Trip to Bali 2024/thirteen.jpeg".to_owned(),
                "Photos/twenty-six characters.docx".to_owned(),
                long.clone(),
            ]
        );
        for item in &scan.items {
            assert_eq!(item.state, State::Existing);
            assert!(item.extents_certain);
            assert_eq!(item.deleted_at, None);
        }

        let item = scan.item("HELLO.TXT");
        assert_eq!(item.folder.as_ref().unwrap().value, "");
        assert_eq!(item.size, 100);
        assert_eq!(item.kind, Kind::Document);
        assert_eq!(item.modified.as_ref().unwrap().value, MODIFIED_UNIX);
        assert_eq!(item.created.as_ref().unwrap().value, CREATED_UNIX);
        assert_eq!(item.modified.as_ref().unwrap().from, Provenance::Filesystem);
        assert_eq!(scan.read(item), hello);

        let item = scan.item("Sunset \u{2013} pantai Kuta.jpeg");
        assert_eq!(
            item.folder.as_ref().unwrap().value,
            "Photos/Trip to Bali 2024"
        );
        assert_eq!(item.kind, Kind::Photo);
        assert_eq!(item.modified.as_ref().unwrap().value, 951_868_800);
        assert_eq!(item.created.as_ref().unwrap().value, 315_532_800);
        assert_eq!(item.extents.len(), 1, "adjacent clusters are one run");
        assert_eq!(scan.read(item), photo);

        assert_eq!(scan.read(scan.item("thirteen.jpeg")), thirteen);
        let item = scan.item("twenty-six characters.docx");
        assert_eq!(item.kind, Kind::Document);
        assert_eq!(scan.read(item), twenty_six);
        let item = scan.item("EMPTY.BIN");
        assert_eq!((item.size, item.extents.len()), (0, 0));
        assert_eq!(scan.item(&long).kind, Kind::Video);
    }
}

#[test]
fn deleted_files_and_folders_come_back() {
    for (_, _, mut vol) in variants() {
        let cs = vol.cluster_size;
        vol.add_file(DirRef::Root, "KEEP.TXT", &pattern(1, cs * 2));
        let report = pattern(2, cs * 4 + 1);
        let long = vol.add_file(DirRef::Root, "Annual report (final).pdf", &report);
        let hello = pattern(3, cs * 2);
        let short = vol.add_file(DirRef::Root, "HELLO.TXT", &hello);
        let tiny = pattern(4, 10);
        let one_cluster = vol.add_file(DirRef::Root, "TINY.MP3", &tiny);
        let (old_entry, old) = vol.mkdir(DirRef::Root, "Old stuff");
        let (inner_entry, inner) = vol.mkdir(old, "INNER");
        let song = pattern(5, cs + 5);
        let song_entry = vol.add_file(inner, "Lagu lama.flac", &song);
        let notes = pattern(6, 30);
        let notes_entry = vol.add_file(old, "NOTES.TXT", &notes);
        vol.add_file(DirRef::Root, "LAST.TXT", &pattern(7, cs));

        // A recursive delete removes the files, then the folders.
        for entry in [&long, &short, &one_cluster, &song_entry, &notes_entry] {
            vol.delete(entry);
        }
        vol.delete(&inner_entry);
        vol.delete(&old_entry);
        let free = vol.free_runs();

        let scan = scan_image(vol.finish());
        assert_eq!(scan.info.as_ref().unwrap().unallocated, free);
        assert_eq!(
            scan.names(),
            [
                "Annual report (final).pdf",
                "KEEP.TXT",
                "LAST.TXT",
                "Old stuff/_NNER/Lagu lama.flac",
                "Old stuff/_OTES.TXT",
                "_ELLO.TXT",
                "_INY.MP3",
            ]
        );
        assert_eq!(scan.item("KEEP.TXT").state, State::Existing);
        assert_eq!(scan.item("LAST.TXT").state, State::Existing);

        // The long name survives whole; the chain is a guess.
        let item = scan.item("Annual report (final).pdf");
        assert_eq!(item.state, State::Deleted);
        assert!(!item.extents_certain);
        assert_eq!(item.kind, Kind::Document);
        assert_eq!(item.modified.as_ref().unwrap().value, MODIFIED_UNIX);
        assert_eq!(item.created.as_ref().unwrap().value, CREATED_UNIX);
        assert_eq!(scan.read(item), report);

        // Only a short name: its first character is gone.
        let item = scan.item("_ELLO.TXT");
        assert_eq!(item.state, State::Deleted);
        assert!(!item.extents_certain);
        assert_eq!(scan.read(item), hello);

        // One cluster cannot be in the wrong order.
        let item = scan.item("_INY.MP3");
        assert_eq!(item.state, State::Deleted);
        assert!(item.extents_certain);
        assert_eq!(item.kind, Kind::Audio);
        assert_eq!(scan.read(item), tiny);

        let item = scan.item("Lagu lama.flac");
        assert_eq!(item.state, State::Deleted);
        assert_eq!(item.folder.as_ref().unwrap().value, "Old stuff/_NNER");
        assert_eq!(scan.read(item), song);
        assert_eq!(scan.read(scan.item("_OTES.TXT")), notes);
    }
}

#[test]
fn a_file_left_inside_a_deleted_folder_counts_as_deleted() {
    let mut vol = Vol::format(Bits::B16, 1, 5000);
    let (gone_entry, gone) = vol.mkdir(DirRef::Root, "GONE");
    let data = pattern(1, 700);
    let file = vol.add_file(gone, "LEFT.TXT", &data);
    // Only the folder's entry is marked; the file's chain is cleared but
    // its entry is not.
    for cluster in vol.chain(file.start) {
        vol.fat[cluster as usize] = 0;
    }
    vol.delete(&gone_entry);

    let scan = scan_image(vol.finish());
    let item = scan.item("LEFT.TXT");
    assert_eq!(item.state, State::Deleted);
    assert_eq!(item.folder.as_ref().unwrap().value, "_ONE");
    assert_eq!(scan.read(item), data);
}

#[test]
fn a_fragmented_file_is_read_in_chain_order() {
    for (_, _, mut vol) in variants() {
        let cs = vol.cluster_size;
        let data = pattern(9, cs * 5 + 3);
        let clusters = [10, 11, 12, 40, 7, 8];
        vol.add_file_at(DirRef::Root, "FRAG.MOV", &data, &clusters);

        let scan = scan_image(vol.finish());
        let item = scan.item("FRAG.MOV");
        assert!(item.extents_certain);
        assert_eq!(item.kind, Kind::Video);
        let cs = cs as u64;
        let at = |cluster: u64| scan.info.as_ref().unwrap().data_offset + (cluster - 2) * cs;
        assert_eq!(
            item.extents,
            [
                Extent::new(at(10), 3 * cs),
                Extent::new(at(40), cs),
                Extent::new(at(7), 2 * cs),
            ]
        );
        assert_eq!(scan.read(item), data);
    }
}

#[test]
fn a_deleted_file_steps_over_clusters_other_files_hold() {
    for (_, _, mut vol) in variants() {
        let cs = vol.cluster_size;
        let data = pattern(1, cs * 4);
        let lost = vol.add_file_at(DirRef::Root, "LOST.JPG", &data, &[20, 21, 24, 25]);
        let other = pattern(2, cs * 2);
        vol.add_file_at(DirRef::Root, "OTHER.JPG", &other, &[22, 23]);
        vol.delete(&lost);

        let scan = scan_image(vol.finish());
        let item = scan.item("_OST.JPG");
        assert_eq!(item.state, State::Deleted);
        assert!(!item.extents_certain);
        assert_eq!(item.extents.len(), 2);
        assert_eq!(scan.read(item), data);
        assert_eq!(scan.read(scan.item("OTHER.JPG")), other);
    }
}

#[test]
fn a_deleted_file_whose_first_cluster_is_reused_is_not_reported() {
    let mut vol = Vol::format(Bits::B16, 1, 5000);
    let old = vol.add_file_at(DirRef::Root, "OLD.TXT", &pattern(1, 1000), &[30, 31]);
    vol.delete(&old);
    let new = pattern(2, 600);
    vol.add_file_at(DirRef::Root, "NEW.TXT", &new, &[30, 32]);
    // Too large for the free space that is left after its first cluster.
    let big = vol.add_file_at(DirRef::Root, "BIG.TXT", &pattern(3, 512), &[4000]);
    vol.delete(&big);
    let big_slot = big.short_slot();
    put32(&mut vol.img, big_slot + 28, 512 * 2000);

    let scan = scan_image(vol.finish());
    assert_eq!(scan.names(), ["NEW.TXT"]);
    assert_eq!(scan.read(scan.item("NEW.TXT")), new);
}

#[test]
fn fat32_start_cluster_with_a_zeroed_upper_half_is_found_near_its_folder() {
    let mut vol = Vol::format(Bits::B32, 1, 70_000);
    let (_, dir) = vol.mkdir_at(DirRef::Root, "DCIM", 66_000);
    let data = pattern(1, 512 * 3);
    let clusters = [66_010, 66_011, 66_012];
    let file = vol.add_file_at(dir, "IMG_0001.JPG", &data, &clusters);
    // The lower half alone names a cluster that another file holds.
    let low = 66_010 & 0xFFFF;
    vol.add_file_at(DirRef::Root, "OTHER.BIN", &pattern(2, 512), &[low]);
    vol.delete(&file);
    let slot = file.short_slot();
    put16(&mut vol.img, slot + 20, 0);

    let scan = scan_image(vol.finish());
    let item = scan.item("_MG_0001.JPG");
    assert_eq!(item.state, State::Deleted);
    assert!(!item.extents_certain);
    assert_eq!(scan.read(item), data);
}

#[test]
fn lower_case_flags_and_broken_long_names_fall_back_to_the_short_name() {
    let mut vol = Vol::format(Bits::B12, 1, 2000);
    let flagged = vol.add_file(DirRef::Root, "README.TXT", b"x");
    vol.img[flagged.short_slot() + 12] = 0x18;
    // A long name whose checksum does not match its short entry.
    let broken = vol.add_file(DirRef::Root, "Some long name.txt", b"y");
    vol.img[broken.slots[0] + 13] ^= 0xFF;
    // Long-name entries out of order.
    let shuffled = vol.add_file(DirRef::Root, "Another quite long name.txt", b"z");
    vol.img[shuffled.slots[1]] = 7;
    // A stale long-name entry in front of a sound set.
    let stale = vol.add_file(DirRef::Root, "Stale entry before.txt", b"s");
    vol.img[stale.short_slot()] = 0xE5;
    vol.fat[stale.start as usize] = 0;
    vol.add_file_at(DirRef::Root, "Sound name.txt", b"w", &[100]);

    let scan = scan_image(vol.finish());
    assert_eq!(
        scan.names(),
        [
            "ANOTHE~2.TXT",
            "SOMELO~1.TXT",
            "Sound name.txt",
            "_TALEE~3.TXT",
            "readme.txt",
        ]
    );
}

#[test]
fn a_deleted_long_name_ignores_stale_entries_of_another_file() {
    let mut vol = Vol::format(Bits::B16, 1, 5000);
    let first = vol.add_file(DirRef::Root, "First long name.txt", b"1");
    let second = vol.add_file(DirRef::Root, "Second long name.txt", b"2");
    vol.delete(&first);
    vol.delete(&second);
    // Take the first file's short entry away: its long-name entries now
    // sit right in front of the second file's.
    let slot = first.short_slot();
    let mut filler = [0u8; 32];
    filler[..11].copy_from_slice(b"FILLER  BIN");
    filler[11] = 0x0F;
    filler[0] = 0xE5;
    filler[13] = vol.img[first.slots[0] + 13];
    vol.img[slot..slot + 32].copy_from_slice(&filler);

    let scan = scan_image(vol.finish());
    assert_eq!(scan.names(), ["Second long name.txt"]);
}

#[test]
fn a_boot_sector_that_is_not_fat_is_not_accepted() {
    let base = || {
        let mut vol = Vol::format(Bits::B16, 4, 5000);
        vol.add_file(DirRef::Root, "A.TXT", b"abc");
        vol.finish()
    };
    assert!(scan_image(base()).info.is_some());

    type Damage = Box<dyn Fn(&mut Vec<u8>)>;
    let cases: Vec<(&str, Damage)> = vec![
        ("no signature", Box::new(|img| img[510] = 0)),
        ("no jump", Box::new(|img| img[0] = 0)),
        ("zero sectors per cluster", Box::new(|img| img[13] = 0)),
        ("odd sectors per cluster", Box::new(|img| img[13] = 3)),
        ("zero bytes per sector", Box::new(|img| put16(img, 11, 0))),
        ("odd bytes per sector", Box::new(|img| put16(img, 11, 513))),
        (
            "huge bytes per sector",
            Box::new(|img| put16(img, 11, 8192)),
        ),
        ("no tables", Box::new(|img| img[16] = 0)),
        ("too many tables", Box::new(|img| img[16] = 9)),
        ("no reserved sectors", Box::new(|img| put16(img, 14, 0))),
        ("bad media byte", Box::new(|img| img[21] = 0x12)),
        ("empty table", Box::new(|img| put16(img, 22, 0))),
        (
            "no sectors",
            Box::new(|img| {
                put16(img, 19, 0);
                put32(img, 32, 0);
            }),
        ),
        (
            "table larger than the volume",
            Box::new(|img| put16(img, 22, 0xFFFF)),
        ),
        (
            "exfat",
            Box::new(|img| img[3..11].copy_from_slice(b"EXFAT   ")),
        ),
        (
            "ntfs",
            Box::new(|img| img[3..11].copy_from_slice(b"NTFS    ")),
        ),
    ];
    for (what, damage) in cases {
        let mut img = base();
        damage(&mut img);
        let scan = scan_image(img);
        assert!(scan.info.is_none(), "{what}");
        assert!(scan.items.is_empty(), "{what}");
    }
    for len in [0, 1, 100, 511] {
        assert!(scan_image(base()[..len].to_vec()).info.is_none());
    }
}

#[test]
fn giant_sizes_in_the_boot_sector_stay_inside_the_source() {
    for (bits, _, mut vol) in variants() {
        let data = pattern(1, vol.cluster_size * 2);
        vol.add_file(DirRef::Root, "A.TXT", &data);
        let img = vol.finish();

        // The volume claims four billion sectors.
        let mut huge = img.clone();
        put16(&mut huge, 19, 0);
        put32(&mut huge, 32, u32::MAX);
        let scan = scan_image(huge);
        if let Some(item) = scan.items.first() {
            assert_eq!(scan.read(item), data);
        }

        // The largest clusters and sectors the fields can hold.
        let mut wide = img.clone();
        wide[13] = 128;
        put16(&mut wide, 11, 4096);
        scan_image(wide);

        // A table that claims to be gigabytes long.
        let mut table = img.clone();
        if bits == Bits::B32 {
            put32(&mut table, 36, 0x00FF_FFFF);
        } else {
            put16(&mut table, 22, 0xFFFF);
        }
        scan_image(table);

        // A file larger than the volume.
        let mut vol = Vol::format(bits, 1, if bits == Bits::B32 { 66_000 } else { 2000 });
        let entry = vol.add_file(DirRef::Root, "BIG.BIN", b"small");
        let gone = vol.add_file(DirRef::Root, "GONE.BIN", b"small");
        vol.delete(&gone);
        for slot in [entry.short_slot(), gone.short_slot()] {
            put32(&mut vol.img, slot + 28, u32::MAX);
        }
        vol.add_file(DirRef::Root, "OK.BIN", b"fine");
        assert_eq!(scan_image(vol.finish()).names(), ["OK.BIN"]);
    }
}

#[test]
fn loops_in_the_allocation_table_end() {
    for (bits, _, mut vol) in variants() {
        let cs = vol.cluster_size;
        let looped = vol.add_file_at(DirRef::Root, "LOOP.BIN", &pattern(1, cs * 3), &[5, 6, 7]);
        vol.fat[7] = 5;
        let itself = vol.add_file_at(DirRef::Root, "SELF.BIN", &pattern(2, cs), &[9]);
        vol.fat[9] = 9;
        // A chain that runs into the loop from outside.
        let tail = vol.add_file_at(DirRef::Root, "TAIL.BIN", &pattern(3, cs * 2), &[12, 13]);
        vol.fat[13] = 6;
        // A chain that leaves the volume, and one that ends early.
        let out = vol.add_file_at(DirRef::Root, "OUT.BIN", &pattern(4, cs * 2), &[15, 16]);
        vol.fat[16] = 0x00FF_FFF0;
        let early = vol.add_file_at(DirRef::Root, "EARLY.BIN", &pattern(5, cs * 2), &[18, 19]);
        vol.fat[18] = END_OF_CHAIN;
        let good = pattern(6, cs * 2);
        vol.add_file(DirRef::Root, "GOOD.BIN", &good);
        for entry in [&looped, &itself, &tail, &out, &early] {
            let size = if bits == Bits::B32 { 60_000 } else { 1500 } * cs as u32;
            put32(&mut vol.img, entry.short_slot() + 28, size);
        }

        let scan = scan_image(vol.finish());
        assert_eq!(scan.names(), ["GOOD.BIN"]);
        assert_eq!(scan.read(scan.item("GOOD.BIN")), good);
    }
}

#[test]
fn loops_between_folders_end() {
    for (bits, _, mut vol) in variants() {
        let (_, a) = vol.mkdir(DirRef::Root, "A");
        let (_, b) = vol.mkdir(a, "B");
        let (DirRef::At(a_cluster), DirRef::At(b_cluster)) = (a, b) else {
            panic!("folders have clusters");
        };
        vol.add_file(a, "IN_A.TXT", b"a");
        vol.add_file(b, "IN_B.TXT", b"b");
        // B holds a folder that is A again, one that is B itself, and a
        // deleted one that is A.
        vol.add_entry(b, "UP", ATTR_DIRECTORY, a_cluster, 0);
        vol.add_entry(b, "SAME", ATTR_DIRECTORY, b_cluster, 0);
        let ghost = vol.add_entry(b, "GHOST", ATTR_DIRECTORY, a_cluster, 0);
        vol.img[ghost.short_slot()] = 0xE5;
        // The chain of A runs back into itself.
        vol.fat[a_cluster as usize] = a_cluster;
        if bits == Bits::B32 {
            // So does the root, and a folder points at the root.
            vol.fat[2] = 2;
            vol.add_entry(a, "ROOT", ATTR_DIRECTORY, 2, 0);
        }

        let scan = scan_image(vol.finish());
        assert_eq!(scan.names(), ["A/B/IN_B.TXT", "A/IN_A.TXT"]);
    }
}

#[test]
fn very_deep_trees_are_cut_off() {
    let mut vol = Vol::format(Bits::B16, 1, 5000);
    let mut dir = DirRef::Root;
    for _ in 0..100 {
        vol.add_file(dir, "F.TXT", b"x");
        dir = vol.mkdir(dir, "D").1;
    }
    let scan = scan_image(vol.finish());
    // The root and 64 levels below it.
    assert_eq!(scan.items.len(), 65);
    let deepest = scan
        .items
        .iter()
        .map(|i| i.folder.as_ref().unwrap().value.len())
        .max();
    assert_eq!(deepest, Some("D/".len() * 64 - 1));
}

#[test]
fn a_deleted_folder_whose_cluster_holds_other_data_is_not_read() {
    let mut vol = Vol::format(Bits::B16, 1, 5000);
    let (entry, dir) = vol.mkdir(DirRef::Root, "GONE");
    let file = vol.add_file(dir, "INSIDE.TXT", b"data");
    vol.delete(&file);
    vol.delete(&entry);
    // A new file takes the folder's cluster. Its contents look like
    // directory entries, but not like the start of a directory.
    let mut junk = vec![0u8; 512];
    for slot in junk.chunks_mut(32) {
        slot[..11].copy_from_slice(b"JUNK    TXT");
        slot[26] = 50;
        slot[28] = 9;
    }
    vol.add_file_at(DirRef::Root, "NEW.BIN", &junk, &[entry.start]);

    let scan = scan_image(vol.finish());
    assert_eq!(scan.names(), ["NEW.BIN"]);
}

#[test]
fn a_deleted_folder_that_spans_clusters_is_followed_through_free_space() {
    let mut vol = Vol::format(Bits::B16, 1, 5000);
    let (entry, dir) = vol.mkdir(DirRef::Root, "MANY");
    // 16 entries fit in a cluster; two are the dot entries.
    let files: Vec<Entry> = (0..40)
        .map(|i| vol.add_file(dir, &format!("F{i:02}.TXT"), &pattern(i, 20)))
        .collect();
    for file in &files {
        vol.delete(file);
    }
    vol.delete(&entry);

    let scan = scan_image(vol.finish());
    assert_eq!(scan.items.len(), 40);
    for (i, item) in scan.items.iter().enumerate() {
        assert_eq!(item.folder.as_ref().unwrap().value, "_ANY");
        assert_eq!(item.state, State::Deleted);
        let number: u32 = name_of(item)[1..3].parse().unwrap();
        assert_eq!(scan.read(item), pattern(number, 20), "file {i}");
    }
}

#[test]
fn a_truncated_image_gives_what_is_still_there() {
    for (_, kind, mut vol) in variants() {
        let cs = vol.cluster_size;
        let near = pattern(1, cs * 2);
        vol.add_file_at(DirRef::Root, "NEAR.TXT", &near, &[10, 11]);
        vol.add_file_at(DirRef::Root, "FAR.TXT", &pattern(2, cs * 2), &[1500, 1501]);
        vol.add_file_at(DirRef::Root, "SPLIT.TXT", &pattern(3, cs * 2), &[12, 1502]);
        let gone = vol.add_file_at(DirRef::Root, "GONE.TXT", &pattern(4, cs * 2), &[1600, 1601]);
        vol.delete(&gone);
        let (_, far_dir) = vol.mkdir_at(DirRef::Root, "FARDIR", 1700);
        vol.add_file(far_dir, "INSIDE.TXT", b"x");
        let cut = vol.cluster_offset(1000) + 100;
        let (fat_start, data_start) = (vol.fat_start, vol.data_start);
        let img = vol.finish();

        // Cut inside the data area: files that are whole are reported.
        let scan = scan_image(img[..cut].to_vec());
        let info = scan.info.as_ref().unwrap();
        assert_eq!(info.kind, kind, "the variant comes from the boot sector");
        assert_eq!(scan.names(), ["NEAR.TXT"]);
        assert_eq!(scan.read(scan.item("NEAR.TXT")), near);
        assert!(info.unallocated.last().unwrap().end().unwrap() <= cut as u64);

        // Cut at other places: nothing to assert but that it ends well.
        for len in [
            512,
            fat_start + 3,
            data_start - 1,
            data_start,
            data_start + 1,
        ] {
            scan_image(img[..len.min(img.len())].to_vec());
        }
    }
}

/// A source with an area that fails to read, like a bad sector.
struct BadArea {
    inner: MemSource,
    bad: std::ops::Range<u64>,
}

impl ReadAt for BadArea {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> ajian_io::Result<usize> {
        let end = offset + buf.len() as u64;
        if offset < self.bad.end && self.bad.start < end {
            return Err(ajian_io::Error::Read {
                offset,
                source: std::io::Error::other("bad sector"),
            });
        }
        self.inner.read_at(offset, buf)
    }

    fn size(&self) -> u64 {
        self.inner.size()
    }
}

#[test]
fn unreadable_areas_do_not_stop_the_scan() {
    let mut vol = Vol::format(Bits::B16, 1, 5000);
    let data = pattern(1, 512 * 3);
    vol.add_file_at(DirRef::Root, "A.BIN", &data, &[4000, 4001, 4002]);
    let (_, bad_dir) = vol.mkdir(DirRef::Root, "BAD");
    vol.add_file(bad_dir, "HIDDEN.BIN", b"x");
    let (_, good_dir) = vol.mkdir(DirRef::Root, "GOOD");
    vol.add_file(good_dir, "SEEN.BIN", b"y");
    let DirRef::At(bad_cluster) = bad_dir else {
        panic!("folders have clusters");
    };
    let first_table = vol.fat_start as u64..(vol.fat_start + vol.fat_len) as u64;
    let dir_at = vol.cluster_offset(bad_cluster) as u64;
    let img = vol.finish();

    let names = |bad: std::ops::Range<u64>| {
        let source = BadArea {
            inner: MemSource::new(img.clone()),
            bad,
        };
        let mut names = Vec::new();
        let info = scan(&source, &mut |item| names.push(path_of(&item))).unwrap();
        assert!(info.is_some());
        names.sort();
        names
    };
    // The second copy of the table stands in for the first.
    assert_eq!(
        names(first_table),
        ["A.BIN", "BAD/HIDDEN.BIN", "GOOD/SEEN.BIN"]
    );
    // A folder that cannot be read is skipped.
    assert_eq!(names(dir_at..dir_at + 1), ["A.BIN", "GOOD/SEEN.BIN"]);
    // A boot sector that cannot be read is an error, not "no filesystem".
    let source = BadArea {
        inner: MemSource::new(img.clone()),
        bad: 0..1,
    };
    assert!(scan(&source, &mut |_| {}).is_err());
}

#[test]
fn a_bad_sector_in_a_folder_hides_only_its_own_entries() {
    // Four sectors of 16 entries make a cluster.
    let mut vol = Vol::format(Bits::B16, 4, 5000);
    let (_, dir) = vol.mkdir(DirRef::Root, "MANY");
    // Entry 0 and 1 are the dot entries, so FILE nn is entry nn + 2.
    for i in 0..100 {
        vol.add_file(dir, &format!("F{i:03}.TXT"), &pattern(i, 20));
    }
    for i in 0..45 {
        vol.add_file(DirRef::Root, &format!("R{i:03}.TXT"), &pattern(i, 20));
    }
    let long = vol.add_file(DirRef::Root, "a long name in two sectors.txt", b"z");
    // Entries 46 to 48 hold the name, 49 the file.
    assert_eq!(long.slots[0] - vol.root_start, 46 * 32);
    let DirRef::At(start) = dir else {
        panic!("folders have clusters");
    };
    let (first, root) = (vol.cluster_offset(start) as u64, vol.root_start as u64);
    let img = vol.finish();

    let found = |bad: std::ops::Range<u64>| {
        let source = BadArea {
            inner: MemSource::new(img.clone()),
            bad,
        };
        let mut names = Vec::new();
        scan(&source, &mut |item| names.push(name_of(&item).to_owned()))
            .unwrap()
            .unwrap();
        names.sort();
        names
    };
    let expected = |hidden: std::ops::Range<u32>| -> Vec<String> {
        let files = (0..100).filter(|i| !hidden.contains(i));
        let mut names: Vec<String> = files.map(|i| format!("F{i:03}.TXT")).collect();
        names.extend((0..45).map(|i| format!("R{i:03}.TXT")));
        names.push("a long name in two sectors.txt".to_owned());
        names
    };
    // One byte of the second sector: entries 16 to 31.
    assert_eq!(found(first + 600..first + 601), expected(14..30));
    // The whole first cluster: the chain still leads to the second one.
    assert_eq!(found(first..first + 2048), expected(0..62));
    // The fixed root directory: MANY is entry 0, so R015 is entry 16.
    let root_names = found(root + 512..root + 1024);
    assert_eq!(root_names.len(), 146 - 16);
    assert!(!root_names.contains(&"R015.TXT".to_owned()));
    assert!(root_names.contains(&"R031.TXT".to_owned()));
    // Half of the long name is lost, so the short one is given.
    let half = found(root + 1024..root + 1536);
    assert_eq!(half.len(), 146 - 14);
    assert!(half.iter().any(|name| name.contains('~')), "{half:?}");
}

#[test]
fn the_label_falls_back_to_the_boot_sector() {
    for (bits, _, mut vol) in variants() {
        let at = if bits == Bits::B32 { 71 } else { 43 };
        assert_eq!(scan_image(vol.img.clone()).info.unwrap().label, None);
        vol.img[at..at + 11].copy_from_slice(b"BOOT LABEL ");
        let scan = scan_image(vol.finish());
        assert_eq!(scan.info.unwrap().label.as_deref(), Some("BOOT LABEL"));
    }
}

#[test]
fn damaged_volumes_never_panic_or_leave_the_source() {
    for (bits, _, mut vol) in variants() {
        let cs = vol.cluster_size;
        let (_, dir) = vol.mkdir(DirRef::Root, "Folder with a long name");
        let (sub_entry, sub) = vol.mkdir(dir, "SUB");
        for i in 0..12 {
            let name = format!("File number {i}.jpg");
            let entry = vol.add_file(
                if i % 2 == 0 { dir } else { sub },
                &name,
                &pattern(i, cs + 9),
            );
            if i % 3 == 0 {
                vol.delete(&entry);
            }
        }
        vol.delete(&sub_entry);
        let (fat_start, data_start) = (vol.fat_start, vol.data_start);
        let img = vol.finish();
        // Damage only where the structures are; the rest is file data.
        let meta_end = data_start + 40 * cs;
        let rounds = if bits == Bits::B32 { 30 } else { 150 };
        let mut state = 0x9E37_79B9u32;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as usize
        };
        for round in 0..rounds {
            let mut damaged = img.clone();
            for _ in 0..=round % 24 {
                let at = match next() % 4 {
                    0 => 11 + next() % 80,
                    1 => fat_start + next() % 256,
                    _ => data_start.saturating_sub(4096) + next() % (meta_end - data_start + 4096),
                };
                damaged[at] = next() as u8;
            }
            if round % 5 == 0 {
                damaged.truncate(data_start + next() % (meta_end - data_start));
            }
            scan_image(damaged);
        }
    }
}
