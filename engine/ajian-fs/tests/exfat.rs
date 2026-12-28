//! exFAT scanning against volumes built here, byte by byte.
//!
//! [`Image`] writes a small exFAT volume into memory: boot sector, FAT,
//! allocation bitmap, root directory, folders and files. Deleting works the
//! way an operating system does it: the in-use bit of every entry of the set
//! is cleared and the clusters are freed in the bitmap. The FAT is left
//! alone, as exFAT allows.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use ajian_fs::{FsKind, VolumeInfo, scan};
use ajian_io::MemSource;
use ajian_model::{Extent, FoundItem, Kind, Origin, Provenance, State};

const SECTOR: usize = 512;
/// The sector the FAT starts at, as on real volumes.
const FAT_SECTOR: usize = 24;
/// The FAT value that ends a chain.
const END: u32 = 0xFFFF_FFFF;
/// The root directory's index in [`Image::folders`].
const ROOT: usize = 0;

/// 2024-02-29 12:34:56 with 150 hundredths, at UTC+07:00.
const CREATED: (u32, u8, u8) = (stamp(2024, 2, 29, 12, 34, 56), 150, 0x80 | 28);
const CREATED_UNIX: i64 = 1_709_210_097 - 7 * 3600;
/// 2023-12-31 23:59:58 with no zone, which is read as UTC.
const MODIFIED: (u32, u8, u8) = (stamp(2023, 12, 31, 23, 59, 58), 0, 0);
const MODIFIED_UNIX: i64 = 1_704_067_198;

/// Packs a date and time the way exFAT stores it.
const fn stamp(year: u32, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> u32 {
    (year - 1980) << 25 | month << 21 | day << 16 | hour << 11 | minute << 5 | (second / 2)
}

/// Where a new file's clusters come from.
enum Place {
    /// The next free clusters in a row, flagged "no FAT chain".
    Run,
    /// The next free clusters in a row, linked in the FAT.
    Chain,
    /// These clusters, already taken, linked in the FAT.
    At(Vec<u32>),
}

struct Folder {
    clusters: Vec<u32>,
    /// How many entries are written.
    used: usize,
    /// Whether it may take another cluster when it is full.
    grows: bool,
}

/// Where a file's or folder's entry set and clusters are.
#[derive(Clone)]
struct Handle {
    folder: usize,
    /// Index of its first entry in the folder.
    at: usize,
    entries: usize,
    clusters: Vec<u32>,
}

struct Image {
    bytes: Vec<u8>,
    cluster: usize,
    /// Byte offset of cluster 2.
    heap: usize,
    count: u32,
    /// The next cluster never handed out.
    next: u32,
    folders: Vec<Folder>,
}

impl Image {
    /// A volume of `count` clusters of `512 << cluster_shift` bytes, with a
    /// label, a bitmap and an empty root directory.
    fn new(count: u32, cluster_shift: u8) -> Self {
        let cluster = SECTOR << cluster_shift;
        let fat_sectors = ((count as usize + 2) * 4).div_ceil(SECTOR);
        let heap_sector = FAT_SECTOR + fat_sectors;
        let heap = heap_sector * SECTOR;
        let mut image = Self {
            bytes: vec![0; heap + count as usize * cluster],
            cluster,
            heap,
            count,
            next: 2,
            folders: Vec::new(),
        };
        let sectors = image.bytes.len() / SECTOR;
        image.bytes[..3].copy_from_slice(&[0xEB, 0x76, 0x90]);
        image.bytes[3..11].copy_from_slice(b"EXFAT   ");
        image.put(72, &(sectors as u64).to_le_bytes());
        image.put(80, &(FAT_SECTOR as u32).to_le_bytes());
        image.put(84, &(fat_sectors as u32).to_le_bytes());
        image.put(88, &(heap_sector as u32).to_le_bytes());
        image.put(92, &count.to_le_bytes());
        image.put(104, &[0x00, 0x01]);
        image.put(108, &[9, cluster_shift, 1, 0x80]);
        image.put(510, &[0x55, 0xAA]);
        image.set_fat(0, 0xFFFF_FFF8);
        image.set_fat(1, END);

        // The bitmap takes the first clusters, so `mark` can find its bytes
        // without following a chain.
        let bitmap_len = (count as usize).div_ceil(8);
        let bitmap = image.take(bitmap_len.div_ceil(cluster) as u32);
        image.link(&bitmap);
        let root = image.take(1);
        image.link(&root);
        image.put(96, &root[0].to_le_bytes());
        image.folders.push(Folder {
            clusters: root,
            used: 0,
            grows: true,
        });

        let mut label = [0u8; 32];
        label[0] = 0x83;
        label[1] = 5;
        for (i, unit) in "AJIAN".encode_utf16().enumerate() {
            label[2 + i * 2..4 + i * 2].copy_from_slice(&unit.to_le_bytes());
        }
        let mut entry = [0u8; 32];
        entry[0] = 0x81;
        entry[20..24].copy_from_slice(&2u32.to_le_bytes());
        entry[24..32].copy_from_slice(&(bitmap_len as u64).to_le_bytes());
        image.push(ROOT, &[label, entry]);
        image
    }

    fn put(&mut self, at: usize, bytes: &[u8]) {
        self.bytes[at..at + bytes.len()].copy_from_slice(bytes);
    }

    /// Byte offset of `cluster`.
    fn offset(&self, cluster: u32) -> usize {
        self.heap + (cluster as usize - 2) * self.cluster
    }

    fn set_fat(&mut self, cluster: u32, value: u32) {
        self.put(
            FAT_SECTOR * SECTOR + cluster as usize * 4,
            &value.to_le_bytes(),
        );
    }

    /// Links `clusters` into one chain in the FAT.
    fn link(&mut self, clusters: &[u32]) {
        for (i, &cluster) in clusters.iter().enumerate() {
            self.set_fat(cluster, clusters.get(i + 1).copied().unwrap_or(END));
        }
    }

    /// Sets or clears the bitmap bit of `cluster`.
    fn mark(&mut self, cluster: u32, used: bool) {
        let bit = cluster as usize - 2;
        let at = self.offset(2) + bit / 8;
        if used {
            self.bytes[at] |= 1 << (bit % 8);
        } else {
            self.bytes[at] &= !(1 << (bit % 8));
        }
    }

    fn is_used(&self, cluster: u32) -> bool {
        let bit = cluster as usize - 2;
        self.bytes[self.offset(2) + bit / 8] & (1 << (bit % 8)) != 0
    }

    /// Hands out the next `n` clusters and marks them used.
    fn take(&mut self, n: u32) -> Vec<u32> {
        let clusters: Vec<u32> = (self.next..self.next + n).collect();
        assert!(self.next + n <= self.count + 2, "the test volume is full");
        self.next += n;
        for &cluster in &clusters {
            self.mark(cluster, true);
        }
        clusters
    }

    /// Byte offset of entry `index` of `folder`.
    fn slot(&self, folder: usize, index: usize) -> usize {
        let per_cluster = self.cluster / 32;
        let cluster = self.folders[folder].clusters[index / per_cluster];
        self.offset(cluster) + (index % per_cluster) * 32
    }

    /// Appends entries to `folder` and returns the index of the first.
    fn push(&mut self, folder: usize, entries: &[[u8; 32]]) -> usize {
        let start = self.folders[folder].used;
        for entry in entries {
            let index = self.folders[folder].used;
            if index == self.folders[folder].clusters.len() * (self.cluster / 32) {
                assert!(self.folders[folder].grows, "the test folder is full");
                let last = *self.folders[folder].clusters.last().unwrap();
                let more = self.take(1)[0];
                self.set_fat(last, more);
                self.set_fat(more, END);
                self.folders[folder].clusters.push(more);
            }
            let at = self.slot(folder, index);
            self.put(at, entry);
            self.folders[folder].used += 1;
        }
        start
    }

    /// Writes a file with the usual dates into `folder`.
    fn file(&mut self, folder: usize, name: &str, data: &[u8], place: Place) -> Handle {
        let contiguous = matches!(place, Place::Run);
        let clusters = match place {
            Place::Run | Place::Chain => self.take(data.len().div_ceil(self.cluster) as u32),
            Place::At(clusters) => clusters,
        };
        if !contiguous {
            self.link(&clusters);
        }
        for (chunk, &cluster) in data.chunks(self.cluster).zip(&clusters) {
            let at = self.offset(cluster);
            self.put(at, chunk);
        }
        let flags = if contiguous { 3 } else { 1 };
        let first = clusters.first().copied().unwrap_or(0);
        let len = data.len() as u64;
        let set = entry_set(name, 0x20, flags, first, len, len);
        self.add(folder, &set, clusters)
    }

    /// Writes a ready entry set into `folder`.
    fn add(&mut self, folder: usize, set: &[[u8; 32]], clusters: Vec<u32>) -> Handle {
        Handle {
            folder,
            at: self.push(folder, set),
            entries: set.len(),
            clusters,
        }
    }

    /// Makes a folder of `n` new clusters inside `parent`.
    fn folder(&mut self, parent: usize, name: &str, n: u32, contiguous: bool) -> (usize, Handle) {
        let clusters = self.take(n);
        self.folder_at(parent, name, clusters, contiguous)
    }

    /// Makes a folder on the given clusters inside `parent`.
    fn folder_at(
        &mut self,
        parent: usize,
        name: &str,
        clusters: Vec<u32>,
        contiguous: bool,
    ) -> (usize, Handle) {
        if !contiguous {
            self.link(&clusters);
        }
        let flags = if contiguous { 3 } else { 1 };
        let len = (clusters.len() * self.cluster) as u64;
        let set = entry_set(name, 0x10, flags, clusters[0], len, len);
        self.folders.push(Folder {
            clusters: clusters.clone(),
            used: 0,
            grows: false,
        });
        let index = self.folders.len() - 1;
        (index, self.add(parent, &set, clusters))
    }

    /// Deletes what `handle` describes the way an operating system does:
    /// the entries lose their in-use bit and the clusters become free.
    fn delete(&mut self, handle: &Handle) {
        for index in handle.at..handle.at + handle.entries {
            let at = self.slot(handle.folder, index);
            self.bytes[at] &= 0x7F;
        }
        for &cluster in &handle.clusters {
            self.mark(cluster, false);
        }
    }

    /// Replaces the entry set of `handle` with `set`, which must be as long.
    fn rewrite(&mut self, handle: &Handle, set: &[[u8; 32]]) {
        assert_eq!(set.len(), handle.entries);
        for (i, entry) in set.iter().enumerate() {
            let at = self.slot(handle.folder, handle.at + i);
            self.put(at, entry);
        }
    }

    /// The entry set of `handle` as it is on the volume.
    fn read_set(&self, handle: &Handle) -> Vec<[u8; 32]> {
        (handle.at..handle.at + handle.entries)
            .map(|index| {
                let at = self.slot(handle.folder, index);
                self.bytes[at..at + 32].try_into().unwrap()
            })
            .collect()
    }

    /// The free space the bitmap describes, as the scan should report it.
    fn free_extents(&self) -> Vec<Extent> {
        let mut extents: Vec<Extent> = Vec::new();
        for cluster in 2..self.count + 2 {
            if self.is_used(cluster) {
                continue;
            }
            let offset = self.offset(cluster) as u64;
            match extents.last_mut() {
                Some(last) if last.end() == Some(offset) => last.len += self.cluster as u64,
                _ => extents.push(Extent::new(offset, self.cluster as u64)),
            }
        }
        extents
    }
}

/// A file entry, a stream extension and the name entries for `name`, with
/// the usual dates and a correct checksum.
fn entry_set(
    name: &str,
    attributes: u16,
    flags: u8,
    first: u32,
    valid_len: u64,
    len: u64,
) -> Vec<[u8; 32]> {
    let units: Vec<u16> = name.encode_utf16().collect();
    let names = units.len().div_ceil(15);
    let mut primary = [0u8; 32];
    primary[0] = 0x85;
    primary[1] = 1 + names as u8;
    primary[4..6].copy_from_slice(&attributes.to_le_bytes());
    primary[8..12].copy_from_slice(&CREATED.0.to_le_bytes());
    primary[12..16].copy_from_slice(&MODIFIED.0.to_le_bytes());
    primary[16..20].copy_from_slice(&MODIFIED.0.to_le_bytes());
    primary[20] = CREATED.1;
    primary[21] = MODIFIED.1;
    primary[22] = CREATED.2;
    primary[23] = MODIFIED.2;
    let mut stream = [0u8; 32];
    stream[0] = 0xC0;
    stream[1] = flags;
    stream[3] = units.len() as u8;
    stream[8..16].copy_from_slice(&valid_len.to_le_bytes());
    stream[20..24].copy_from_slice(&first.to_le_bytes());
    stream[24..32].copy_from_slice(&len.to_le_bytes());
    let mut set = vec![primary, stream];
    for part in units.chunks(15) {
        let mut entry = [0u8; 32];
        entry[0] = 0xC1;
        for (i, unit) in part.iter().enumerate() {
            entry[2 + i * 2..4 + i * 2].copy_from_slice(&unit.to_le_bytes());
        }
        set.push(entry);
    }
    seal(&mut set);
    set
}

/// Writes the checksum of `set` into its file entry.
fn seal(set: &mut [[u8; 32]]) {
    let mut sum = 0u16;
    for (n, entry) in set.iter().enumerate() {
        for (i, &byte) in entry.iter().enumerate() {
            if n == 0 && (i == 2 || i == 3) {
                continue;
            }
            // As the specification writes it.
            let carry = if sum & 1 == 1 { 0x8000 } else { 0 };
            sum = (carry + (sum >> 1)).wrapping_add(u16::from(byte));
        }
    }
    set[0][2..4].copy_from_slice(&sum.to_le_bytes());
}

/// Bytes that differ from one `seed` to the next and from cluster to cluster.
fn data(seed: u8, len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(31) ^ ((i / 251) as u8) ^ seed.wrapping_mul(97))
        .collect()
}

/// Scans `bytes` and checks what every result must hold.
fn run(bytes: &[u8]) -> (Option<VolumeInfo>, Vec<FoundItem>) {
    let source = MemSource::new(bytes.to_vec());
    let mut items = Vec::new();
    let info = scan(&source, &mut |item| items.push(item)).unwrap();
    let size = bytes.len() as u64;
    for item in &items {
        let covered: u64 = item.extents.iter().map(|extent| extent.len).sum();
        assert!(covered >= item.size, "extents do not cover {item:?}");
        for extent in &item.extents {
            assert!(extent.end().unwrap() <= size, "extent outside the source");
        }
        assert_eq!(item.origin, Origin::Filesystem);
        assert_eq!(item.folder.as_ref().unwrap().from, Provenance::Filesystem);
    }
    if let Some(info) = &info {
        assert_eq!(info.kind, FsKind::ExFat);
        let mut end = 0;
        for extent in &info.unallocated {
            assert!(extent.len > 0 && extent.offset >= info.data_offset);
            assert!(end == 0 || extent.offset > end, "free runs touch");
            end = extent.end().unwrap();
            assert!(end <= size);
        }
    } else {
        assert!(items.is_empty());
    }
    (info, items)
}

/// The bytes the extents of `item` point at, cut to its size.
fn content(bytes: &[u8], item: &FoundItem) -> Vec<u8> {
    let mut out = Vec::new();
    for extent in &item.extents {
        out.extend_from_slice(&bytes[extent.offset as usize..extent.end().unwrap() as usize]);
    }
    out.truncate(item.size as usize);
    out
}

/// The one item called `name`.
fn named<'a>(items: &'a [FoundItem], name: &str) -> &'a FoundItem {
    let mut found = items
        .iter()
        .filter(|item| item.name.as_ref().is_some_and(|n| n.value == name));
    let item = found
        .next()
        .unwrap_or_else(|| panic!("{name} was not found"));
    assert!(found.next().is_none(), "{name} was found twice");
    item
}

fn names(items: &[FoundItem]) -> Vec<&str> {
    let mut names: Vec<&str> = items
        .iter()
        .map(|item| item.name.as_ref().unwrap().value.as_str())
        .collect();
    names.sort_unstable();
    names
}

fn folder_of(item: &FoundItem) -> &str {
    &item.folder.as_ref().unwrap().value
}

#[test]
fn existing_files_are_reported_with_names_folders_dates_and_bytes() {
    let mut image = Image::new(256, 0);
    let photo = data(1, 1300);
    let report = data(2, 2000);
    let clip = data(3, 1400);
    let long_name = format!("{}.png", "雪".repeat(251));
    image.file(ROOT, "holiday.JPG", &photo, Place::Run);
    let (documents, _) = image.folder(ROOT, "Documents", 2, false);
    image.file(documents, "report final.docx", &report, Place::Chain);
    let (old, _) = image.folder(documents, "Old Stuff", 1, true);
    // A file in two pieces with another file in between.
    let mut pieces = image.take(2);
    image.file(ROOT, "gap.bin", &data(4, 512), Place::Run);
    pieces.extend(image.take(1));
    image.file(old, "clip.mp4", &clip, Place::At(pieces));
    image.file(ROOT, "empty.txt", &[], Place::Chain);
    image.file(ROOT, &long_name, &data(5, 10), Place::Run);
    // The root needed more than one cluster, and they are not in a row.
    assert!(image.folders[ROOT].clusters.len() > 1);

    let (info, items) = run(&image.bytes);
    let info = info.unwrap();
    assert_eq!(info.label.as_deref(), Some("AJIAN"));
    assert_eq!(info.cluster_size, 512);
    assert_eq!(info.data_offset, image.heap as u64);
    assert_eq!(info.unallocated, image.free_extents());

    // Six files; the two folders are not items.
    assert_eq!(items.len(), 6);
    let item = named(&items, "holiday.JPG");
    assert_eq!(folder_of(item), "");
    assert_eq!(item.size, 1300);
    assert_eq!(content(&image.bytes, item), photo);
    assert_eq!(item.kind, Kind::Photo);
    assert_eq!(item.state, State::Existing);
    assert!(item.extents_certain);
    assert_eq!(item.extents.len(), 1);
    assert_eq!(item.name.as_ref().unwrap().from, Provenance::Filesystem);
    let created = item.created.as_ref().unwrap();
    assert_eq!(
        (created.value, created.from),
        (CREATED_UNIX, Provenance::Filesystem)
    );
    assert_eq!(item.modified.as_ref().unwrap().value, MODIFIED_UNIX);
    assert_eq!(item.deleted_at, None);
    assert_eq!(item.format, None);

    let item = named(&items, "report final.docx");
    assert_eq!(folder_of(item), "Documents");
    assert_eq!(content(&image.bytes, item), report);
    assert_eq!(item.kind, Kind::Document);
    assert!(item.extents_certain);

    let item = named(&items, "clip.mp4");
    assert_eq!(folder_of(item), "Documents/Old Stuff");
    assert_eq!(content(&image.bytes, item), clip);
    assert_eq!(item.kind, Kind::Video);
    assert_eq!(item.extents.len(), 2);
    assert!(item.extents_certain);

    let item = named(&items, "empty.txt");
    assert_eq!((item.size, item.extents.len()), (0, 0));
    assert_eq!(item.state, State::Existing);

    let item = named(&items, &long_name);
    assert_eq!(item.name.as_ref().unwrap().value.chars().count(), 255);
    assert_eq!(item.kind, Kind::Photo);
    assert_eq!(content(&image.bytes, item), data(5, 10));
}

#[test]
fn larger_clusters_and_a_heap_off_the_page_grid_work() {
    let mut image = Image::new(64, 3);
    assert_ne!(image.heap % 4096, 0);
    let kept = data(1, 9000);
    let gone = data(2, 5000);
    let (folder, _) = image.folder(ROOT, "DCIM", 1, true);
    image.file(folder, "kept.jpg", &kept, Place::Chain);
    let handle = image.file(folder, "gone.jpg", &gone, Place::Run);
    image.delete(&handle);

    let (info, items) = run(&image.bytes);
    let info = info.unwrap();
    assert_eq!(info.cluster_size, 4096);
    assert_eq!(info.unallocated, image.free_extents());
    assert_eq!(items.len(), 2);
    let item = named(&items, "kept.jpg");
    assert_eq!(
        (folder_of(item), item.state, item.extents_certain),
        ("DCIM", State::Existing, true)
    );
    assert_eq!(content(&image.bytes, item), kept);
    let item = named(&items, "gone.jpg");
    assert_eq!(
        (folder_of(item), item.state, item.extents_certain),
        ("DCIM", State::Deleted, true)
    );
    assert_eq!(content(&image.bytes, item), gone);
}

#[test]
fn deleted_files_are_found_with_their_bytes() {
    let mut image = Image::new(256, 0);
    let run_data = data(1, 1500);
    let chain_data = data(2, 1500);
    let wiped_data = data(3, 1500);
    image.file(ROOT, "stays.txt", &data(9, 700), Place::Run);
    let contiguous = image.file(ROOT, "gone.jpg", &run_data, Place::Run);

    // In two pieces, chain left in the FAT.
    let mut pieces = image.take(2);
    image.file(ROOT, "between one.bin", &data(8, 512), Place::Run);
    pieces.extend(image.take(1));
    let chained = image.file(ROOT, "split.mov", &chain_data, Place::At(pieces));

    // In two pieces, chain cleared from the FAT.
    let mut pieces = image.take(2);
    image.file(ROOT, "between two.bin", &data(7, 512), Place::Run);
    pieces.extend(image.take(1));
    let wiped = image.file(ROOT, "wiped.pdf", &wiped_data, Place::At(pieces));

    // Chain left in the FAT, but one cluster belongs to someone else now.
    let reused = image.file(ROOT, "reused.txt", &data(6, 1500), Place::Chain);

    for handle in [&contiguous, &chained, &wiped, &reused] {
        image.delete(handle);
    }
    for &cluster in &wiped.clusters {
        image.set_fat(cluster, 0);
    }
    image.mark(reused.clusters[1], true);

    let (info, items) = run(&image.bytes);
    assert_eq!(info.unwrap().unallocated, image.free_extents());
    assert_eq!(items.len(), 7);
    for name in ["stays.txt", "between one.bin", "between two.bin"] {
        assert_eq!(named(&items, name).state, State::Existing);
    }

    let item = named(&items, "gone.jpg");
    assert_eq!(item.state, State::Deleted);
    assert!(item.extents_certain);
    assert_eq!(content(&image.bytes, item), run_data);
    assert_eq!(item.created.as_ref().unwrap().value, CREATED_UNIX);
    assert_eq!(item.modified.as_ref().unwrap().value, MODIFIED_UNIX);
    assert_eq!(item.kind, Kind::Photo);

    // The chain has the right length and all its clusters are free.
    let item = named(&items, "split.mov");
    assert_eq!(item.state, State::Deleted);
    assert!(item.extents_certain);
    assert_eq!(item.extents.len(), 2);
    assert_eq!(content(&image.bytes, item), chain_data);

    // No chain: guessed over the free clusters, around the file in between.
    let item = named(&items, "wiped.pdf");
    assert_eq!(item.state, State::Deleted);
    assert!(!item.extents_certain);
    assert_eq!(content(&image.bytes, item), wiped_data);

    let item = named(&items, "reused.txt");
    assert_eq!(item.state, State::Deleted);
    assert!(!item.extents_certain);
    assert_eq!(item.size, 1500);
}

#[test]
fn deleted_folders_are_entered() {
    let mut image = Image::new(256, 0);
    let (trip, trip_handle) = image.folder(ROOT, "Trip", 1, false);
    let a = image.file(trip, "a.jpg", &data(1, 900), Place::Run);
    let (day, day_handle) = image.folder(trip, "Day 2", 1, true);
    let b = image.file(day, "b.jpg", &data(2, 1100), Place::Chain);
    // Left in use inside a folder that is deleted: it is deleted all the same.
    image.file(trip, "c.txt", &data(3, 100), Place::Run);
    for handle in [&b, &day_handle, &a, &trip_handle] {
        image.delete(handle);
    }

    let (_, items) = run(&image.bytes);
    assert_eq!(names(&items), ["a.jpg", "b.jpg", "c.txt"]);
    for (name, folder, seed, len) in [
        ("a.jpg", "Trip", 1, 900),
        ("b.jpg", "Trip/Day 2", 2, 1100),
        ("c.txt", "Trip", 3, 100),
    ] {
        let item = named(&items, name);
        assert_eq!(folder_of(item), folder);
        assert_eq!(item.state, State::Deleted);
        assert_eq!(content(&image.bytes, item), data(seed, len));
    }
}

#[test]
fn a_reused_folder_cluster_belongs_to_the_existing_folder() {
    let mut image = Image::new(256, 0);
    let (old, old_handle) = image.folder(ROOT, "Old", 1, true);
    let x = image.file(old, "x.txt", &data(1, 100), Place::Run);
    image.delete(&x);
    image.delete(&old_handle);
    // The cluster is handed to a new folder, which starts out empty.
    let cluster = old_handle.clusters[0];
    let at = image.offset(cluster);
    image.bytes[at..at + 512].fill(0);
    image.mark(cluster, true);
    let (new, _) = image.folder_at(ROOT, "New", vec![cluster], true);
    image.file(new, "y.txt", &data(2, 100), Place::Run);

    let (_, items) = run(&image.bytes);
    assert_eq!(names(&items), ["y.txt"]);
    let item = named(&items, "y.txt");
    assert_eq!((folder_of(item), item.state), ("New", State::Existing));
}

#[test]
fn entries_after_the_end_mark_are_leftovers() {
    let mut image = Image::new(256, 0);
    image.file(ROOT, "first.txt", &data(1, 100), Place::Run);
    let used = image.folders[ROOT].used;
    image.folders[ROOT].used += 1;
    image.file(ROOT, "stale.txt", &data(2, 100), Place::Run);
    assert_eq!(image.bytes[image.slot(ROOT, used)], 0);

    let (_, items) = run(&image.bytes);
    assert_eq!(named(&items, "first.txt").state, State::Existing);
    assert_eq!(named(&items, "stale.txt").state, State::Deleted);
}

#[test]
fn a_bad_set_checksum_makes_the_file_uncertain() {
    let mut image = Image::new(256, 0);
    let good = image.file(ROOT, "good.txt", &data(1, 600), Place::Run);
    let flipped = image.file(ROOT, "flipped.txt", &data(2, 600), Place::Run);
    let renamed = image.file(ROOT, "renamed.txt", &data(3, 600), Place::Run);
    let dead = image.file(ROOT, "dead.txt", &data(4, 600), Place::Run);
    let at = image.slot(ROOT, flipped.at) + 2;
    image.bytes[at] ^= 0x01;
    // One letter of the name changes and the checksum is not updated.
    let at = image.slot(ROOT, renamed.at + 2) + 2;
    image.bytes[at] = b'R';
    image.delete(&dead);
    let at = image.slot(ROOT, dead.at) + 3;
    image.bytes[at] ^= 0x80;
    let _ = good;

    let (_, items) = run(&image.bytes);
    assert_eq!(items.len(), 4);
    let item = named(&items, "good.txt");
    assert!(item.extents_certain);
    for (name, state, seed) in [
        ("flipped.txt", State::Existing, 2),
        ("Renamed.txt", State::Existing, 3),
        ("dead.txt", State::Deleted, 4),
    ] {
        let item = named(&items, name);
        assert_eq!(item.state, state);
        assert!(!item.extents_certain, "{name}");
        assert_eq!(content(&image.bytes, item), data(seed, 600));
    }
}

#[test]
fn a_deleted_set_keeps_a_checksum_that_still_verifies() {
    let mut image = Image::new(256, 0);
    let handle = image.file(
        ROOT,
        "a name over fifteen units.txt",
        &data(1, 600),
        Place::Run,
    );
    image.delete(&handle);
    let (_, items) = run(&image.bytes);
    assert!(named(&items, "a name over fifteen units.txt").extents_certain);
}

#[test]
fn a_name_shorter_than_declared_is_read_as_far_as_it_goes() {
    let name = "abcdefghijklmnopqrstuvwxyz.txt";
    let mut image = Image::new(256, 0);

    // The stream entry says 200 characters; two name entries hold 30.
    let padded = image.file(ROOT, name, &data(1, 600), Place::Run);
    let mut set = image.read_set(&padded);
    set[1][3] = 200;
    seal(&mut set);
    image.rewrite(&padded, &set);

    // The file entry counts one name entry where the name needs two. The
    // second is left behind as an entry that belongs to nothing.
    let cut = image.file(ROOT, &name.to_uppercase(), &data(2, 600), Place::Run);
    let mut set = image.read_set(&cut);
    set[0][1] = 2;
    seal(&mut set[..3]);
    image.rewrite(&cut, &set);

    // The set runs into the next file's set before its name is complete.
    let short = image.file(ROOT, "0123456789abcdefghij.txt", &data(3, 600), Place::Run);
    let next = entry_set("next.txt", 0x20, 3, short.clusters[0], 600, 600);
    let at = image.slot(ROOT, short.at + 3);
    image.put(at, &next[0]);
    image.push(ROOT, &next[1..]);

    let (_, items) = run(&image.bytes);
    assert_eq!(items.len(), 4);
    let item = named(&items, name);
    assert!(item.extents_certain);
    assert_eq!(content(&image.bytes, item), data(1, 600));
    let item = named(&items, "ABCDEFGHIJKLMNO");
    assert_eq!(item.kind, Kind::Other);
    assert_eq!(content(&image.bytes, item), data(2, 600));
    let item = named(&items, "0123456789abcde");
    assert!(!item.extents_certain);
    assert_eq!(
        content(&image.bytes, named(&items, "next.txt")),
        data(3, 600)
    );
}

#[test]
fn a_giant_data_length_is_not_reported() {
    let mut image = Image::new(256, 0);
    let first = image.take(1)[0];
    image.link(&[first]);
    for (i, (flags, len)) in [
        (3, u64::MAX),
        (1, u64::MAX),
        (3, 1 << 40),
        (1, 1 << 40),
        (3, 255 * 512),
        (3, 1 << 63),
    ]
    .into_iter()
    .enumerate()
    {
        let set = entry_set(&format!("giant {i}.bin"), 0x20, flags, first, len, len);
        image.push(ROOT, &set);
        let mut set = entry_set(&format!("dead giant {i}.bin"), 0x20, flags, first, len, len);
        for entry in &mut set {
            entry[0] &= 0x7F;
        }
        image.push(ROOT, &set);
    }
    // More valid data than data: the entry contradicts itself.
    let set = entry_set("overvalid.bin", 0x20, 3, first, 9000, 512);
    image.push(ROOT, &set);
    image.file(ROOT, "normal.txt", &data(1, 600), Place::Run);

    let (_, items) = run(&image.bytes);
    assert_eq!(names(&items), ["normal.txt", "overvalid.bin"]);
    assert!(named(&items, "normal.txt").extents_certain);
    assert!(!named(&items, "overvalid.bin").extents_certain);
}

#[test]
fn a_fat_loop_ends_the_chain() {
    let mut image = Image::new(256, 0);
    let looped = image.file(ROOT, "looped.bin", &data(1, 4 * 512), Place::Chain);
    image.set_fat(looped.clusters[1], looped.clusters[0]);
    let own = image.file(ROOT, "self.bin", &data(2, 3 * 512), Place::Chain);
    image.set_fat(own.clusters[0], own.clusters[0]);
    let late = image.file(ROOT, "late.bin", &data(3, 40 * 512), Place::Chain);
    image.set_fat(late.clusters[30], late.clusters[17]);
    let dead = image.file(ROOT, "dead.bin", &data(4, 4 * 512), Place::Chain);
    image.set_fat(dead.clusters[3], dead.clusters[1]);
    image.delete(&dead);
    let (folder, handle) = image.folder(ROOT, "Round", 2, false);
    image.file(folder, "inside.txt", &data(5, 100), Place::Run);
    image.set_fat(handle.clusters[1], handle.clusters[0]);
    image.file(ROOT, "fine.bin", &data(6, 3 * 512), Place::Chain);
    // The root's own chain comes back to its start.
    let last = *image.folders[ROOT].clusters.last().unwrap();
    image.set_fat(last, image.folders[ROOT].clusters[0]);

    let (_, items) = run(&image.bytes);
    assert_eq!(
        names(&items),
        [
            "dead.bin",
            "fine.bin",
            "inside.txt",
            "late.bin",
            "looped.bin",
            "self.bin"
        ]
    );
    for name in ["looped.bin", "self.bin", "late.bin", "dead.bin"] {
        assert!(!named(&items, name).extents_certain, "{name}");
    }
    // The files were written in a row, so the fallback finds their bytes.
    assert_eq!(
        content(&image.bytes, named(&items, "late.bin")),
        data(3, 40 * 512)
    );
    assert!(named(&items, "fine.bin").extents_certain);
    assert_eq!(folder_of(named(&items, "inside.txt")), "Round");
}

#[test]
fn a_directory_loop_is_entered_once() {
    let mut image = Image::new(256, 0);
    let (a, a_handle) = image.folder(ROOT, "A", 4, true);
    image.file(a, "in a.txt", &data(1, 100), Place::Run);
    let (b, _) = image.folder(a, "B", 6, true);
    image.file(b, "in b.txt", &data(2, 100), Place::Run);
    // B holds A again, the root, and itself; A holds A.
    let root = image.folders[ROOT].clusters[0];
    let own = image.folders[b].clusters[0];
    for (parent, name, cluster) in [
        (b, "A again", a_handle.clusters[0]),
        (b, "Root again", root),
        (b, "B again", own),
        (a, "A in A", a_handle.clusters[0]),
    ] {
        for contiguous in [true, false] {
            let flags = if contiguous { 3 } else { 1 };
            let set = entry_set(name, 0x10, flags, cluster, 512, 512);
            image.push(parent, &set);
            let mut set = entry_set(name, 0x10, flags, cluster, 512, 512);
            for entry in &mut set {
                entry[0] &= 0x7F;
            }
            image.push(parent, &set);
        }
    }
    image.file(ROOT, "top.txt", &data(3, 100), Place::Run);

    let (_, items) = run(&image.bytes);
    assert_eq!(names(&items), ["in a.txt", "in b.txt", "top.txt"]);
    assert_eq!(folder_of(named(&items, "in a.txt")), "A");
    assert_eq!(folder_of(named(&items, "in b.txt")), "A/B");
    assert_eq!(folder_of(named(&items, "top.txt")), "");
}

#[test]
fn folders_nested_too_deep_are_not_followed_forever() {
    let mut image = Image::new(512, 0);
    let mut parent = ROOT;
    for depth in 0..100 {
        let (folder, _) = image.folder(parent, "d", 1, true);
        image.file(folder, &format!("{depth}.txt"), &[], Place::Chain);
        parent = folder;
    }
    let (_, items) = run(&image.bytes);
    // The limit is 64 folders deep; what is deeper is left to carving.
    assert_eq!(items.len(), 64);
    let deepest = items
        .iter()
        .map(|item| folder_of(item).len())
        .max()
        .unwrap();
    assert_eq!(deepest, 64 * 2 - 1);
}

#[test]
fn cluster_numbers_out_of_range_are_refused() {
    let mut image = Image::new(256, 0);
    let end = image.count + 2;
    for (i, first) in [0, 1, end, end + 7, u32::MAX - 8, u32::MAX]
        .into_iter()
        .enumerate()
    {
        for flags in [1, 3] {
            let set = entry_set(
                &format!("file {i} {flags}.bin"),
                0x20,
                flags,
                first,
                600,
                600,
            );
            image.push(ROOT, &set);
            let set = entry_set(&format!("folder {i} {flags}"), 0x10, flags, first, 512, 512);
            image.push(ROOT, &set);
        }
    }
    // Starts on the last cluster and needs two.
    let set = entry_set("off the end.bin", 0x20, 3, end - 1, 600, 600);
    image.push(ROOT, &set);
    // A chain that leaves the volume half way.
    let broken = image.file(ROOT, "broken.bin", &data(1, 3 * 512), Place::Chain);
    image.set_fat(broken.clusters[0], end + 3);
    let bad = image.file(ROOT, "bad cluster.bin", &data(2, 3 * 512), Place::Chain);
    image.set_fat(bad.clusters[1], 0xFFFF_FFF7);
    let short = image.file(ROOT, "short chain.bin", &data(3, 3 * 512), Place::Chain);
    image.set_fat(short.clusters[1], END);
    image.file(ROOT, "fine.bin", &data(4, 600), Place::Run);

    let (_, items) = run(&image.bytes);
    assert_eq!(
        names(&items),
        [
            "bad cluster.bin",
            "broken.bin",
            "fine.bin",
            "short chain.bin"
        ]
    );
    for (name, seed) in [
        ("broken.bin", 1),
        ("bad cluster.bin", 2),
        ("short chain.bin", 3),
    ] {
        let item = named(&items, name);
        assert!(!item.extents_certain, "{name}");
        assert_eq!(content(&image.bytes, item), data(seed, 3 * 512));
    }
}

#[test]
fn a_root_or_bitmap_out_of_range_still_describes_the_volume() {
    let mut image = Image::new(256, 0);
    image.file(ROOT, "a.txt", &data(1, 600), Place::Run);
    let whole_heap = vec![Extent::new(image.heap as u64, 256 * 512)];

    for root in [0u32, 1, 258, u32::MAX] {
        let mut bytes = image.bytes.clone();
        bytes[96..100].copy_from_slice(&root.to_le_bytes());
        let (info, items) = run(&bytes);
        let info = info.unwrap();
        assert!(items.is_empty());
        assert_eq!(info.label, None);
        // No bitmap was found, so all of it may hold deleted files.
        assert_eq!(info.unallocated, whole_heap);
    }

    for first in [0u32, 1, 258, u32::MAX] {
        let mut bytes = image.bytes.clone();
        let at = image.slot(ROOT, 1) + 20;
        bytes[at..at + 4].copy_from_slice(&first.to_le_bytes());
        let (info, items) = run(&bytes);
        assert_eq!(info.unwrap().unallocated, whole_heap);
        assert_eq!(names(&items), ["a.txt"]);
    }

    // A bitmap shorter than the volume: the rest counts as free.
    let mut bytes = image.bytes.clone();
    let at = image.slot(ROOT, 1) + 24;
    bytes[at..at + 8].copy_from_slice(&1u64.to_le_bytes());
    let (info, _) = run(&bytes);
    let unallocated = info.unwrap().unallocated;
    assert_eq!(unallocated.len(), 1);
    assert_eq!(unallocated[0].end(), Some(image.bytes.len() as u64));
}

#[test]
fn a_truncated_image_gives_what_is_still_there() {
    let mut image = Image::new(256, 0);
    let early = data(1, 1500);
    image.file(ROOT, "early.jpg", &early, Place::Run);
    let (folder, _) = image.folder(ROOT, "Folder", 1, true);
    image.file(folder, "inner.txt", &data(2, 700), Place::Chain);
    let gone = image.file(ROOT, "gone.txt", &data(3, 700), Place::Chain);
    image.delete(&gone);
    let cut_cluster = image.next;
    image.file(ROOT, "late.bin", &data(4, 20 * 512), Place::Chain);
    let (late_folder, _) = image.folder(ROOT, "Late", 1, true);
    image.file(late_folder, "lost.txt", &data(5, 100), Place::Run);

    // Cut inside the last file: it and what follows cannot be read back.
    let cut = image.offset(cut_cluster) + 3 * 512 + 100;
    let (info, items) = run(&image.bytes[..cut]);
    assert_eq!(names(&items), ["early.jpg", "gone.txt", "inner.txt"]);
    assert_eq!(content(&image.bytes, named(&items, "early.jpg")), early);
    let last = *info.unwrap().unallocated.last().unwrap();
    assert!(last.end().unwrap() <= cut as u64);

    // Any length at all must scan without a panic; `run` checks that every
    // extent stays inside what is left.
    for cut in (0..image.bytes.len()).step_by(61) {
        run(&image.bytes[..cut]);
    }
    assert!(run(&image.bytes[..511]).0.is_none());
    assert!(run(&image.bytes[..image.heap]).0.is_none());
    assert!(run(&image.bytes[..image.heap + 511]).0.is_none());
    assert!(run(&image.bytes[..image.heap + 512]).0.is_some());
}

#[test]
fn other_boot_sectors_are_not_exfat() {
    let mut image = Image::new(64, 0);
    image.file(ROOT, "a.txt", &data(1, 600), Place::Run);
    assert!(run(&image.bytes).0.is_some());
    assert!(run(&[]).0.is_none());
    assert!(run(&vec![0; 1 << 16]).0.is_none());

    let heap_sector = (image.heap / SECTOR) as u32;
    let sectors = (image.bytes.len() / SECTOR) as u32;
    let changes: Vec<(usize, Vec<u8>)> = vec![
        (3, b"NTFS    ".to_vec()),
        (3, b"EXFAT  \0".to_vec()),
        (510, vec![0x55, 0xAB]),
        (511, vec![0x00]),
        (108, vec![8]),
        (108, vec![13]),
        (108, vec![0xFF]),
        (109, vec![17]),
        (109, vec![0xFF]),
        // The FAT at sector 0, after the heap, or past the end.
        (80, 0u32.to_le_bytes().to_vec()),
        (80, heap_sector.to_le_bytes().to_vec()),
        (80, u32::MAX.to_le_bytes().to_vec()),
        // The heap at or past the end.
        (88, sectors.to_le_bytes().to_vec()),
        (88, u32::MAX.to_le_bytes().to_vec()),
        (92, 0u32.to_le_bytes().to_vec()),
    ];
    for (at, change) in changes {
        let mut bytes = image.bytes.clone();
        bytes[at..at + change.len()].copy_from_slice(&change);
        assert!(run(&bytes).0.is_none(), "offset {at} = {change:?}");
    }

    // A cluster count far past the image is cut down to what is there.
    let mut bytes = image.bytes.clone();
    bytes[92..96].copy_from_slice(&u32::MAX.to_le_bytes());
    let (info, items) = run(&bytes);
    assert!(info.is_some());
    assert_eq!(names(&items), ["a.txt"]);
}

#[test]
fn any_single_damaged_byte_is_survived() {
    let mut image = Image::new(48, 0);
    let (folder, _) = image.folder(ROOT, "Folder", 1, false);
    image.file(folder, "inner.jpg", &data(1, 1300), Place::Chain);
    let mut pieces = image.take(1);
    image.file(ROOT, "between.bin", &data(2, 512), Place::Run);
    pieces.extend(image.take(2));
    let split = image.file(ROOT, "split.mov", &data(3, 1400), Place::At(pieces));
    let gone = image.file(folder, "gone.txt", &data(4, 900), Place::Chain);
    image.delete(&split);
    image.delete(&gone);
    let (_, items) = run(&image.bytes);
    assert_eq!(items.len(), 4);

    // The boot sector, the FAT, and every cluster that holds metadata.
    let mut places: Vec<usize> = (0..SECTOR).collect();
    places.extend(FAT_SECTOR * SECTOR..image.heap);
    let mut metadata = vec![2];
    metadata.extend(&image.folders[ROOT].clusters);
    metadata.extend(&image.folders[folder].clusters);
    for cluster in metadata {
        places.extend(image.offset(cluster)..image.offset(cluster) + 512);
    }
    let mut bytes = image.bytes.clone();
    for at in places {
        let original = bytes[at];
        for value in [
            0x00,
            0xFF,
            0x05,
            0x85,
            0x40,
            0xC1,
            original ^ 0x80,
            original ^ 0x01,
        ] {
            bytes[at] = value;
            run(&bytes);
        }
        bytes[at] = original;
    }
}
