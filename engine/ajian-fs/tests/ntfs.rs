//! NTFS scanning against volumes built here, byte by byte.
//!
//! [`Image`] writes a small NTFS volume into memory: boot sector, an MFT
//! with `$MFT`, `$MFTMirr`, `$Volume`, the root folder, `$Bitmap` and
//! `$Extend`, then folders and files. Records are written with their update
//! sequence array applied, as on disk. Deleting works the way Windows does
//! it: the in-use flag of the record is cleared, its sequence number goes up
//! by one, and the clusters are freed in `$Bitmap`. Everything else in the
//! record stays.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use std::collections::BTreeMap;

use ajian_fs::{FsKind, VolumeInfo, scan};
use ajian_io::MemSource;
use ajian_model::{Extent, FoundItem, Kind, Origin, Provenance, State};

const SECTOR: usize = 512;
/// Record numbers the filesystem keeps for itself.
const MFT: u64 = 0;
const MIRROR: u64 = 1;
const VOLUME: u64 = 3;
const ROOT_RECORD: u64 = 5;
const BITMAP: u64 = 6;
const EXTEND: u64 = 11;
/// The reference to the root folder: record 5, sequence 5.
const ROOT: u64 = 5 | 5 << 48;

const STANDARD_INFORMATION: u32 = 0x10;
const ATTRIBUTE_LIST: u32 = 0x20;
const FILE_NAME: u32 = 0x30;
const VOLUME_NAME: u32 = 0x60;
const DATA: u32 = 0x80;

const IN_USE: u16 = 1;
const DIRECTORY: u16 = 2;
const COMPRESSED: u16 = 0x0001;
const ENCRYPTED: u16 = 0x4000;
const SPARSE: u16 = 0x8000;

const WIN32: u8 = 1;
const DOS: u8 = 2;
const POSIX: u8 = 0;

/// 2024-02-29 12:34:56 UTC and a bit.
const CREATED_UNIX: i64 = 1_709_210_096;
const CREATED: u64 = filetime(CREATED_UNIX) + 1_234_567;
/// 2023-12-31 23:59:58 UTC.
const MODIFIED_UNIX: i64 = 1_704_067_198;
const MODIFIED: u64 = filetime(MODIFIED_UNIX);
/// 2001-09-09 01:46:40 UTC, used where `$FILE_NAME` times must differ.
const NAME_TIME_UNIX: i64 = 1_000_000_000;
const NAME_TIME: u64 = filetime(NAME_TIME_UNIX);

const fn filetime(unix: i64) -> u64 {
    (unix + 11_644_473_600) as u64 * 10_000_000
}

fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

fn put(bytes: &mut [u8], at: usize, value: &[u8]) {
    bytes[at..at + value.len()].copy_from_slice(value);
}

/// Bytes that do not repeat, different for every `seed`.
fn pattern(len: usize, seed: u32) -> Vec<u8> {
    let mut state = seed.wrapping_mul(2_654_435_761).wrapping_add(12345);
    (0..len)
        .map(|_| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (state >> 16) as u8
        })
        .collect()
}

/// A resident attribute.
fn resident(kind: u32, name: &str, value: &[u8]) -> Vec<u8> {
    let name = utf16(name);
    let value_at = (24 + name.len() + 7) & !7;
    let mut attribute = vec![0u8; (value_at + value.len() + 7) & !7];
    let len = attribute.len() as u32;
    put(&mut attribute, 0, &kind.to_le_bytes());
    put(&mut attribute, 4, &len.to_le_bytes());
    attribute[9] = (name.len() / 2) as u8;
    put(&mut attribute, 10, &24u16.to_le_bytes());
    put(&mut attribute, 16, &(value.len() as u32).to_le_bytes());
    put(&mut attribute, 20, &(value_at as u16).to_le_bytes());
    put(&mut attribute, 24, &name);
    put(&mut attribute, value_at, value);
    attribute
}

/// What a non-resident attribute says about its stream.
#[derive(Clone)]
struct Stream {
    name: &'static str,
    first_vcn: u64,
    runs: Vec<u8>,
    flags: u16,
    size: u64,
    valid: u64,
}

impl Stream {
    /// An unnamed stream of `size` bytes, all written, in `runs`.
    fn new(runs: &[(Option<usize>, usize)], size: usize) -> Self {
        Self {
            name: "",
            first_vcn: 0,
            runs: encode_runs(runs),
            flags: 0,
            size: size as u64,
            valid: size as u64,
        }
    }

    fn attribute(&self, kind: u32) -> Vec<u8> {
        let name = utf16(self.name);
        let runs_at = (64 + name.len() + 7) & !7;
        let mut attribute = vec![0u8; (runs_at + self.runs.len() + 1 + 7) & !7];
        let len = attribute.len() as u32;
        put(&mut attribute, 0, &kind.to_le_bytes());
        put(&mut attribute, 4, &len.to_le_bytes());
        attribute[8] = 1;
        attribute[9] = (name.len() / 2) as u8;
        put(&mut attribute, 10, &64u16.to_le_bytes());
        put(&mut attribute, 12, &self.flags.to_le_bytes());
        put(&mut attribute, 16, &self.first_vcn.to_le_bytes());
        put(&mut attribute, 32, &(runs_at as u16).to_le_bytes());
        put(&mut attribute, 40, &(self.size | 4095).to_le_bytes());
        put(&mut attribute, 48, &self.size.to_le_bytes());
        put(&mut attribute, 56, &self.valid.to_le_bytes());
        put(&mut attribute, 64, &name);
        put(&mut attribute, runs_at, &self.runs);
        attribute
    }

    fn data(&self) -> Vec<u8> {
        self.attribute(DATA)
    }
}

/// The fewest bytes that hold `value` as a signed number.
fn signed_bytes(value: i64) -> Vec<u8> {
    let bytes = value.to_le_bytes();
    let mut len = 8;
    while len > 1 {
        let sign = if bytes[len - 2] & 0x80 == 0 {
            0x00
        } else {
            0xFF
        };
        if bytes[len - 1] != sign {
            break;
        }
        len -= 1;
    }
    bytes[..len].to_vec()
}

/// A run list: `(first cluster, clusters)`, with `None` for a hole.
fn encode_runs(runs: &[(Option<usize>, usize)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut previous = 0i64;
    for &(lcn, len) in runs {
        let len = signed_bytes(len as i64);
        let delta = lcn.map_or(Vec::new(), |lcn| {
            let delta = signed_bytes(lcn as i64 - previous);
            previous = lcn as i64;
            delta
        });
        out.push((delta.len() << 4 | len.len()) as u8);
        out.extend(len);
        out.extend(delta);
    }
    out
}

fn standard_information(created: u64, modified: u64) -> Vec<u8> {
    let mut value = vec![0u8; 48];
    put(&mut value, 0, &created.to_le_bytes());
    put(&mut value, 8, &modified.to_le_bytes());
    put(&mut value, 16, &modified.to_le_bytes());
    put(&mut value, 24, &modified.to_le_bytes());
    resident(STANDARD_INFORMATION, "", &value)
}

fn file_name(parent: u64, name: &str, namespace: u8) -> Vec<u8> {
    let name = utf16(name);
    let mut value = vec![0u8; 66 + name.len()];
    put(&mut value, 0, &parent.to_le_bytes());
    for at in [8, 16, 24, 32] {
        put(&mut value, at, &NAME_TIME.to_le_bytes());
    }
    value[64] = (name.len() / 2) as u8;
    value[65] = namespace;
    put(&mut value, 66, &name);
    resident(FILE_NAME, "", &value)
}

/// One entry of an attribute list: attribute `kind` from cluster
/// `first_vcn` of its stream on is in the record `reference` names.
fn list_entry(kind: u32, first_vcn: u64, reference: u64) -> Vec<u8> {
    let mut entry = vec![0u8; 32];
    put(&mut entry, 0, &kind.to_le_bytes());
    put(&mut entry, 4, &32u16.to_le_bytes());
    entry[7] = 26;
    put(&mut entry, 8, &first_vcn.to_le_bytes());
    put(&mut entry, 16, &reference.to_le_bytes());
    entry
}

/// What goes into one MFT record.
#[derive(Clone, Default)]
struct Spec {
    sequence: u16,
    flags: u16,
    /// The reference to the record this one continues.
    base: u64,
    attributes: Vec<Vec<u8>>,
}

/// The shape of a volume.
#[derive(Clone)]
struct Layout {
    cluster: usize,
    record: usize,
    clusters: usize,
    /// The runs of the MFT: `(first cluster, clusters)`.
    mft: Vec<(usize, usize)>,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            cluster: 4096,
            record: 1024,
            clusters: 512,
            mft: vec![(4, 16)],
        }
    }
}

struct Image {
    bytes: Vec<u8>,
    cluster: usize,
    record: usize,
    clusters: usize,
    mft: Vec<(usize, usize)>,
    /// First cluster of `$MFTMirr`.
    mirror: usize,
    /// First cluster of `$Bitmap`.
    bitmap_at: usize,
    bitmap: Vec<u8>,
    /// The next cluster never handed out.
    next: usize,
    /// The next record never handed out.
    next_record: u64,
    specs: BTreeMap<u64, Spec>,
}

impl Image {
    fn new(layout: Layout) -> Self {
        let Layout {
            cluster,
            record,
            clusters,
            mft,
        } = layout;
        let mut image = Self {
            bytes: vec![0; clusters * cluster],
            cluster,
            record,
            clusters,
            mft,
            mirror: 0,
            bitmap_at: 0,
            bitmap: vec![0; clusters.div_ceil(8).next_multiple_of(8)],
            next: 0,
            next_record: 24,
            specs: BTreeMap::new(),
        };
        // The bits past the last cluster are set, as Windows leaves them.
        for bit in clusters..image.bitmap.len() * 8 {
            image.bitmap[bit / 8] |= 1 << (bit % 8);
        }
        let boot = (16 * SECTOR).div_ceil(cluster);
        image.mark(0, boot, true);
        image.next = boot;
        for (start, len) in image.mft.clone() {
            image.mark(start, len, true);
            image.next = image.next.max(start + len);
        }
        image.mirror = image.take((4 * record).div_ceil(cluster));
        image.bitmap_at = image.take(image.bitmap.len().div_ceil(cluster));

        let sectors = cluster / SECTOR;
        let cluster_code = if sectors <= 128 {
            sectors as u8
        } else {
            (256 - sectors.trailing_zeros()) as u8
        };
        let record_code = if record >= cluster && record / cluster < 128 {
            (record / cluster) as u8
        } else {
            (256 - record.trailing_zeros()) as u8
        };
        image.put(0, &[0xEB, 0x52, 0x90]);
        image.put(3, b"NTFS    ");
        image.put(11, &(SECTOR as u16).to_le_bytes());
        image.put(13, &[cluster_code]);
        image.put(21, &[0xF8]);
        image.put(40, &((clusters * sectors) as u64).to_le_bytes());
        image.put(48, &(image.mft[0].0 as u64).to_le_bytes());
        image.put(56, &(image.mirror as u64).to_le_bytes());
        image.put(64, &[record_code]);
        image.put(68, &[0xF4]);
        image.put(510, &[0x55, 0xAA]);

        let mft_size = image.mft.iter().map(|run| run.1).sum::<usize>() * cluster;
        let mft_runs: Vec<_> = image.mft.iter().map(|&(at, len)| (Some(at), len)).collect();
        let mirror_runs = [(Some(image.mirror), (4 * record).div_ceil(cluster))];
        let bitmap_runs = [(Some(image.bitmap_at), image.bitmap.len().div_ceil(cluster))];
        let bitmap_len = image.bitmap.len();
        image.system(MFT, "$MFT", 0, Stream::new(&mft_runs, mft_size).data());
        image.system(
            MIRROR,
            "$MFTMirr",
            0,
            Stream::new(&mirror_runs, 4 * record).data(),
        );
        image.system(
            VOLUME,
            "$Volume",
            0,
            resident(VOLUME_NAME, "", &utf16("AJIAN")),
        );
        image.system(
            ROOT_RECORD,
            ".",
            DIRECTORY,
            resident(0x90, "$I30", &[0; 32]),
        );
        image.system(
            BITMAP,
            "$Bitmap",
            0,
            Stream::new(&bitmap_runs, bitmap_len).data(),
        );
        image.system(
            EXTEND,
            "$Extend",
            DIRECTORY,
            resident(0x90, "$I30", &[0; 32]),
        );
        image
    }

    /// Writes one of the filesystem's own records.
    fn system(&mut self, number: u64, name: &str, flags: u16, last: Vec<u8>) {
        let spec = Spec {
            sequence: number.max(1) as u16,
            flags: IN_USE | flags,
            base: 0,
            attributes: vec![
                standard_information(CREATED, CREATED),
                file_name(ROOT, name, 3),
                last,
            ],
        };
        self.set(number, spec);
    }

    fn put(&mut self, at: usize, bytes: &[u8]) {
        put(&mut self.bytes, at, bytes);
    }

    /// Sets or clears `len` clusters from `start` in `$Bitmap`.
    fn mark(&mut self, start: usize, len: usize, used: bool) {
        for cluster in start..start + len {
            if used {
                self.bitmap[cluster / 8] |= 1 << (cluster % 8);
            } else {
                self.bitmap[cluster / 8] &= !(1 << (cluster % 8));
            }
        }
    }

    /// The next `len` clusters, marked as used.
    fn take(&mut self, len: usize) -> usize {
        let start = self.next;
        self.next += len;
        assert!(self.next <= self.clusters, "the image is full");
        self.mark(start, len, true);
        start
    }

    /// Writes `content` into `runs`, in that order.
    fn store(&mut self, content: &[u8], runs: &[(usize, usize)]) {
        let mut done = 0;
        for &(start, len) in runs {
            let part = &content[done..content.len().min(done + len * self.cluster)];
            self.put(start * self.cluster, part);
            done += part.len();
        }
        assert_eq!(done, content.len(), "the runs are too short");
    }

    /// Stores `content` in pieces of the given cluster counts, with a used
    /// cluster between them, and returns its runs.
    fn scatter(&mut self, content: &[u8], pieces: &[usize]) -> Vec<(usize, usize)> {
        let runs: Vec<_> = pieces
            .iter()
            .map(|&len| {
                self.take(1);
                (self.take(len), len)
            })
            .collect();
        self.store(content, &runs);
        runs
    }

    /// Where on the volume the bytes of record `number` are.
    fn record_places(&self, number: u64) -> Vec<(usize, usize)> {
        let mut skip = number as usize * self.record;
        let mut left = self.record;
        let mut places = Vec::new();
        for &(start, len) in &self.mft {
            let bytes = len * self.cluster;
            if skip >= bytes {
                skip -= bytes;
                continue;
            }
            let take = left.min(bytes - skip);
            places.push((start * self.cluster + skip, take));
            left -= take;
            skip = 0;
            if left == 0 {
                return places;
            }
        }
        panic!("record {number} is outside the MFT");
    }

    /// Writes `spec` as record `number`.
    fn set(&mut self, number: u64, spec: Spec) {
        let record = self.record_bytes(number, &spec);
        self.write_record(number, &record);
        self.specs.insert(number, spec);
    }

    fn write_record(&mut self, number: u64, record: &[u8]) {
        let mut done = 0;
        for (at, len) in self.record_places(number) {
            self.put(at, &record[done..done + len]);
            done += len;
        }
    }

    /// Record `number` as it is on disk, with the update sequence array
    /// applied.
    fn record_bytes(&self, number: u64, spec: &Spec) -> Vec<u8> {
        let mut record = vec![0u8; self.record];
        let count = self.record / SECTOR + 1;
        let array = 0x30;
        let first = (array + 2 * count + 7) & !7;
        put(&mut record, 0, b"FILE");
        put(&mut record, 4, &(array as u16).to_le_bytes());
        put(&mut record, 6, &(count as u16).to_le_bytes());
        put(&mut record, 0x10, &spec.sequence.to_le_bytes());
        put(&mut record, 0x12, &1u16.to_le_bytes());
        put(&mut record, 0x14, &(first as u16).to_le_bytes());
        put(&mut record, 0x16, &spec.flags.to_le_bytes());
        put(&mut record, 0x1C, &(self.record as u32).to_le_bytes());
        put(&mut record, 0x20, &spec.base.to_le_bytes());
        put(&mut record, 0x2C, &(number as u32).to_le_bytes());
        let mut at = first;
        for attribute in &spec.attributes {
            put(&mut record, at, attribute);
            at += attribute.len();
        }
        put(&mut record, at, &[0xFF; 4]);
        put(&mut record, 0x18, &((at + 8) as u32).to_le_bytes());
        let number = [0x2A, 0x00];
        put(&mut record, array, &number);
        for sector in 0..count - 1 {
            let end = (sector + 1) * SECTOR - 2;
            record.copy_within(end..end + 2, array + 2 + 2 * sector);
            put(&mut record, end, &number);
        }
        record
    }

    /// The reference to record `number` as it is now.
    fn reference(&self, number: u64) -> u64 {
        number | u64::from(self.specs[&number].sequence) << 48
    }

    /// A new record with these attributes after the usual first one.
    fn add(&mut self, flags: u16, attributes: Vec<Vec<u8>>) -> u64 {
        let number = self.next_record;
        self.next_record += 1;
        let mut all = vec![standard_information(CREATED, MODIFIED)];
        all.extend(attributes);
        self.set(
            number,
            Spec {
                sequence: 1,
                flags,
                base: 0,
                attributes: all,
            },
        );
        number
    }

    /// A folder called `name` in the folder `parent` refers to. Returns the
    /// reference to it.
    fn folder(&mut self, parent: u64, name: &str) -> u64 {
        let number = self.add(
            IN_USE | DIRECTORY,
            vec![
                file_name(parent, name, WIN32),
                resident(0x90, "$I30", &[0; 32]),
            ],
        );
        self.reference(number)
    }

    /// A file called `name` in the folder `parent` refers to, with `data`
    /// as its `$DATA` attribute. Returns its record number.
    fn file(&mut self, parent: u64, name: &str, data: Vec<u8>) -> u64 {
        self.add(IN_USE, vec![file_name(parent, name, WIN32), data])
    }

    /// A file whose `content` is stored in pieces of these cluster counts.
    fn stored(&mut self, parent: u64, name: &str, content: &[u8], pieces: &[usize]) -> Stored {
        let runs = self.scatter(content, pieces);
        let listed: Vec<_> = runs.iter().map(|&(at, len)| (Some(at), len)).collect();
        let record = self.file(parent, name, Stream::new(&listed, content.len()).data());
        Stored { record, runs }
    }

    /// Deletes record `number` the way Windows does, and frees `runs`.
    fn delete(&mut self, number: u64, runs: &[(usize, usize)]) {
        let mut spec = self.specs[&number].clone();
        spec.flags &= !IN_USE;
        spec.sequence += 1;
        self.set(number, spec);
        for &(start, len) in runs {
            self.mark(start, len, false);
        }
    }

    /// Changes record `number` on disk without keeping its protection
    /// valid unless `edit` does that itself.
    fn damage(&mut self, number: u64, edit: impl FnOnce(&mut [u8])) {
        let places = self.record_places(number);
        let mut record: Vec<u8> = places
            .iter()
            .flat_map(|&(at, len)| self.bytes[at..at + len].to_vec())
            .collect();
        edit(&mut record);
        self.write_record(number, &record);
    }

    /// The volume as it would be on disk: with `$Bitmap` and `$MFTMirr`
    /// written.
    fn finish(&self) -> Vec<u8> {
        let mut bytes = self.bytes.clone();
        put(&mut bytes, self.bitmap_at * self.cluster, &self.bitmap);
        for number in 0..4 {
            let record: Vec<u8> = self
                .record_places(number)
                .iter()
                .flat_map(|&(at, len)| bytes[at..at + len].to_vec())
                .collect();
            put(
                &mut bytes,
                self.mirror * self.cluster + number as usize * self.record,
                &record,
            );
        }
        bytes
    }

    /// The free space `$Bitmap` describes, worked out the slow way.
    fn free(&self) -> Vec<Extent> {
        let mut runs: Vec<Extent> = Vec::new();
        for cluster in 0..self.clusters {
            if self.bitmap[cluster / 8] >> (cluster % 8) & 1 != 0 {
                continue;
            }
            let offset = (cluster * self.cluster) as u64;
            match runs.last_mut() {
                Some(last) if last.end() == Some(offset) => last.len += self.cluster as u64,
                _ => runs.push(Extent::new(offset, self.cluster as u64)),
            }
        }
        runs
    }
}

/// A file with its content in clusters.
struct Stored {
    record: u64,
    runs: Vec<(usize, usize)>,
}

/// Scans `bytes` and checks what every scan must hold: extents inside the
/// source that cover the size, a folder for every item, free space in
/// ascending runs inside the source.
fn try_scan(bytes: &[u8]) -> Option<(VolumeInfo, Vec<FoundItem>)> {
    let source = MemSource::new(bytes.to_vec());
    let size = bytes.len() as u64;
    let mut items = Vec::new();
    let info = scan(&source, &mut |item| items.push(item)).unwrap();
    let Some(info) = info else {
        assert!(items.is_empty(), "items without a filesystem");
        return None;
    };
    if info.kind != FsKind::Ntfs {
        return None;
    }
    for item in &items {
        let mut covered = 0;
        for extent in &item.extents {
            assert!(extent.end().unwrap() <= size, "{item:?} leaves the source");
            covered += extent.len;
        }
        assert!(covered >= item.size, "{item:?} is not covered");
        let folder = &item.folder.as_ref().expect("items have a folder").value;
        assert!(
            !folder.starts_with('/') && !folder.ends_with('/'),
            "{item:?}"
        );
        assert_eq!(item.origin, Origin::Filesystem);
        assert_eq!(item.deleted_at, None);
        if let Some(name) = &item.name {
            assert!(!name.value.is_empty() && !name.value.contains('/'));
            assert_eq!(name.from, Provenance::Filesystem);
        }
    }
    assert_eq!(info.data_offset, 0);
    let mut end = 0;
    for run in &info.unallocated {
        assert!(run.len > 0 && run.len % info.cluster_size == 0);
        assert!(end == 0 || run.offset > end, "free runs are not merged");
        end = run.end().unwrap();
        assert!(end <= size);
    }
    Some((info, items))
}

fn scan_all(bytes: &[u8]) -> (VolumeInfo, Vec<FoundItem>) {
    try_scan(bytes).expect("an NTFS volume")
}

fn named<'a>(items: &'a [FoundItem], name: &str) -> &'a FoundItem {
    let mut found = items
        .iter()
        .filter(|item| item.name.as_ref().is_some_and(|n| n.value == name));
    let item = found.next().unwrap_or_else(|| panic!("no item {name}"));
    assert!(found.next().is_none(), "{name} is reported twice");
    item
}

fn names(items: &[FoundItem]) -> Vec<String> {
    let mut names: Vec<_> = items
        .iter()
        .map(|item| {
            item.name
                .as_ref()
                .map_or("<none>".to_owned(), |n| n.value.clone())
        })
        .collect();
    names.sort();
    names
}

fn folder(item: &FoundItem) -> &str {
    &item.folder.as_ref().unwrap().value
}

/// The bytes the item's extents hold, cut to its size.
fn read(bytes: &[u8], item: &FoundItem) -> Vec<u8> {
    let mut out = Vec::new();
    for extent in &item.extents {
        out.extend(&bytes[extent.offset as usize..extent.end().unwrap() as usize]);
    }
    out.truncate(item.size as usize);
    out
}

#[test]
fn the_volume_is_described() {
    let mut image = Image::new(Layout::default());
    let content = pattern(3 * 4096, 1);
    let kept = image.stored(ROOT, "kept.bin", &content, &[1, 2]);
    let gone = image.stored(ROOT, "gone.bin", &content, &[2, 1]);
    image.delete(gone.record, &gone.runs);
    let bytes = image.finish();
    let (info, items) = scan_all(&bytes);
    assert_eq!(info.kind, FsKind::Ntfs);
    assert_eq!(info.label.as_deref(), Some("AJIAN"));
    assert_eq!(info.cluster_size, 4096);
    assert_eq!(info.data_offset, 0);
    assert_eq!(info.unallocated, image.free());
    // The deleted file's two pieces, and everything after the last file.
    assert_eq!(info.unallocated.len(), 3);
    assert_eq!(names(&items), ["gone.bin", "kept.bin"]);
    assert_eq!(read(&bytes, named(&items, "kept.bin")), content);
    assert_eq!(kept.runs.len(), named(&items, "kept.bin").extents.len());
}

#[test]
fn a_volume_without_a_label_has_none() {
    let mut image = Image::new(Layout::default());
    let mut spec = image.specs[&VOLUME].clone();
    spec.attributes[2] = resident(VOLUME_NAME, "", &[]);
    image.set(VOLUME, spec);
    assert_eq!(scan_all(&image.finish()).0.label, None);
}

#[test]
fn files_with_their_bytes_in_the_record_are_read_back() {
    for layout in [
        Layout::default(),
        Layout {
            record: 4096,
            mft: vec![(4, 40)],
            ..Layout::default()
        },
    ] {
        let record = layout.record;
        let mut image = Image::new(layout);
        let tiny = pattern(40, 2);
        // Long enough to cross the two protected bytes at the end of the
        // first 512 bytes of the record, and with them in the middle.
        let long = pattern(520, 3);
        // Ends inside the protected bytes, and starts inside them.
        let edge = pattern(record - 0x38 - 0x60 - 0x70 - 0x18 - 8 - 40, 4);
        image.file(ROOT, "tiny.txt", resident(DATA, "", &tiny));
        image.file(ROOT, "long.txt", resident(DATA, "", &long));
        image.file(ROOT, "empty.txt", resident(DATA, "", &[]));
        image.file(ROOT, "edge.txt", resident(DATA, "", &edge));
        let gone = image.file(ROOT, "gone.txt", resident(DATA, "", &long));
        image.delete(gone, &[]);
        let bytes = image.finish();
        let (_, items) = scan_all(&bytes);
        assert_eq!(items.len(), 5);
        for (name, content) in [
            ("tiny.txt", &tiny),
            ("long.txt", &long),
            ("empty.txt", &Vec::new()),
            ("edge.txt", &edge),
            ("gone.txt", &long),
        ] {
            let item = named(&items, name);
            assert_eq!(item.size, content.len() as u64, "{name}");
            assert_eq!(&read(&bytes, item), content, "{name}");
            assert!(item.extents_certain);
            assert_eq!(folder(item), "");
            assert_eq!(item.kind, Kind::Document);
        }
        assert_eq!(named(&items, "tiny.txt").extents.len(), 1);
        assert!(named(&items, "long.txt").extents.len() >= 3);
        assert!(named(&items, "empty.txt").extents.is_empty());
        assert_eq!(named(&items, "gone.txt").state, State::Deleted);
        assert_eq!(named(&items, "long.txt").state, State::Existing);
    }
}

#[test]
fn every_byte_of_a_record_can_hold_file_content() {
    // Content of every length up to what fits, so that its start and end
    // fall on every position around the protected bytes.
    for len in (0..700).step_by(7).chain(440..460) {
        let mut image = Image::new(Layout::default());
        let content = pattern(len, len as u32);
        image.file(ROOT, "a", resident(DATA, "", &content));
        let bytes = image.finish();
        let (_, items) = scan_all(&bytes);
        assert_eq!(read(&bytes, named(&items, "a")), content, "{len} bytes");
    }
}

#[test]
fn times_come_from_standard_information_then_from_the_name() {
    let mut image = Image::new(Layout::default());
    image.file(ROOT, "both.jpg", resident(DATA, "", b"x"));
    let name_only = image.next_record;
    image.next_record += 1;
    image.set(
        name_only,
        Spec {
            sequence: 1,
            flags: IN_USE,
            base: 0,
            attributes: vec![
                file_name(ROOT, "name only.mp4", WIN32),
                resident(DATA, "", b"y"),
            ],
        },
    );
    let unset = image.next_record;
    image.next_record += 1;
    image.set(
        unset,
        Spec {
            sequence: 1,
            flags: IN_USE,
            base: 0,
            attributes: vec![
                standard_information(0, u64::MAX),
                file_name(ROOT, "unset.zip", WIN32),
                resident(DATA, "", b"z"),
            ],
        },
    );
    let (_, items) = scan_all(&image.finish());
    let both = named(&items, "both.jpg");
    assert_eq!(both.created.as_ref().unwrap().value, CREATED_UNIX);
    assert_eq!(both.modified.as_ref().unwrap().value, MODIFIED_UNIX);
    assert_eq!(both.created.as_ref().unwrap().from, Provenance::Filesystem);
    assert_eq!(both.kind, Kind::Photo);
    let name_only = named(&items, "name only.mp4");
    assert_eq!(name_only.created.as_ref().unwrap().value, NAME_TIME_UNIX);
    assert_eq!(name_only.modified.as_ref().unwrap().value, NAME_TIME_UNIX);
    assert_eq!(name_only.kind, Kind::Video);
    // A time that was never set falls back to the name's; the largest
    // time there is converts without overflow.
    let unset = named(&items, "unset.zip");
    assert_eq!(unset.created.as_ref().unwrap().value, NAME_TIME_UNIX);
    assert_eq!(unset.modified.as_ref().unwrap().value, 1_833_029_933_770);
}

#[test]
fn fragmented_files_are_read_in_run_order() {
    let mut image = Image::new(Layout::default());
    let content = pattern(9 * 4096 - 1000, 5);
    // Three pieces whose second lies before the first on the disk, so that
    // the run list steps backwards.
    let a = (image.take(3), 3);
    image.take(2);
    let b = (image.take(2), 2);
    image.take(1);
    let c = (image.take(4), 4);
    let runs = [c, a, b];
    image.store(&content, &runs);
    let listed: Vec<_> = runs.iter().map(|&(at, len)| (Some(at), len)).collect();
    image.file(ROOT, "back.mov", Stream::new(&listed, content.len()).data());
    let many = pattern(40 * 4096, 6);
    image.stored(ROOT, "many.mov", &many, &[1; 40]);
    // More clusters than the size needs: the extents stop where the file
    // does.
    let short = pattern(4096 + 10, 7);
    let spare = image.scatter(&pattern(5 * 4096, 8), &[2, 3]);
    image.store(&short, &spare);
    let listed: Vec<_> = spare.iter().map(|&(at, len)| (Some(at), len)).collect();
    image.file(ROOT, "short.mov", Stream::new(&listed, short.len()).data());
    let bytes = image.finish();
    let (_, items) = scan_all(&bytes);
    let back = named(&items, "back.mov");
    assert_eq!(back.size, content.len() as u64);
    assert_eq!(
        back.extents,
        runs.map(|(at, len)| Extent::new(at as u64 * 4096, len as u64 * 4096))
    );
    assert_eq!(read(&bytes, back), content);
    let found = named(&items, "many.mov");
    assert_eq!(found.extents.len(), 40);
    assert_eq!(read(&bytes, found), many);
    let found = named(&items, "short.mov");
    assert_eq!(found.extents.iter().map(|e| e.len).sum::<u64>(), 2 * 4096);
    assert_eq!(read(&bytes, found), short);
}

#[test]
fn runs_next_to_each_other_become_one_extent() {
    let mut image = Image::new(Layout::default());
    let content = pattern(5 * 4096, 9);
    let start = image.take(5);
    image.store(&content, &[(start, 5)]);
    let listed = [(Some(start), 2), (Some(start + 2), 3)];
    image.file(
        ROOT,
        "joined.bin",
        Stream::new(&listed, content.len()).data(),
    );
    let bytes = image.finish();
    let (_, items) = scan_all(&bytes);
    let item = named(&items, "joined.bin");
    assert_eq!(item.extents, [Extent::new(start as u64 * 4096, 5 * 4096)]);
    assert_eq!(read(&bytes, item), content);
}

#[test]
fn folders_nest_and_long_names_win_over_dos_names() {
    let mut image = Image::new(Layout::default());
    let photos = image.folder(ROOT, "Foto Liburan");
    let bali = image.folder(photos, "Bali 2024 \u{1F334}");
    let deep = image.folder(bali, "é");
    let long = "Matahari terbenam di Pantai Kuta \u{65E5}\u{672C}\u{8A9E} \u{1F305}.JPG";
    // The DOS name comes first in the record, as Windows writes it when
    // the long name sorts after it.
    image.add(
        IN_USE,
        vec![
            file_name(deep, "MATAHA~1.JPG", DOS),
            file_name(deep, long, WIN32),
            resident(DATA, "", b"sunset"),
        ],
    );
    image.add(
        IN_USE,
        vec![
            file_name(bali, "posix name", POSIX),
            file_name(bali, "POSIXN~1", DOS),
            resident(DATA, "", b"posix"),
        ],
    );
    image.add(
        IN_USE,
        vec![
            file_name(photos, "ONLYDOS.TXT", DOS),
            resident(DATA, "", b"dos"),
        ],
    );
    image.add(
        IN_USE,
        vec![file_name(ROOT, "both.txt", 3), resident(DATA, "", b"both")],
    );
    let bytes = image.finish();
    let (_, items) = scan_all(&bytes);
    assert_eq!(items.len(), 4, "folders are not items");
    let item = named(&items, long);
    assert_eq!(folder(item), "Foto Liburan/Bali 2024 \u{1F334}/é");
    assert_eq!(item.folder.as_ref().unwrap().from, Provenance::Filesystem);
    assert_eq!(item.kind, Kind::Photo);
    assert_eq!(read(&bytes, item), b"sunset");
    assert_eq!(
        folder(named(&items, "posix name")),
        "Foto Liburan/Bali 2024 \u{1F334}"
    );
    assert_eq!(folder(named(&items, "ONLYDOS.TXT")), "Foto Liburan");
    assert_eq!(folder(named(&items, "both.txt")), "");
}

#[test]
fn deleted_files_keep_name_folder_dates_and_bytes() {
    let mut image = Image::new(Layout::default());
    let dcim = image.folder(ROOT, "DCIM");
    let trip = image.folder(dcim, "101MSDCF");
    let one = pattern(6 * 4096 + 17, 10);
    let two = pattern(2 * 4096, 11);
    let in_live = image.stored(dcim, "DSC00001.JPG", &one, &[2, 1, 4]);
    let in_dead = image.stored(trip, "DSC00002.JPG", &two, &[2]);
    let kept = image.stored(dcim, "DSC00003.JPG", &two, &[2]);
    image.delete(in_live.record, &in_live.runs);
    // The folder goes with everything in it.
    image.delete(in_dead.record, &in_dead.runs);
    image.delete(trip & 0xFFFF_FFFF_FFFF, &[]);
    let bytes = image.finish();
    let (info, items) = scan_all(&bytes);
    assert_eq!(info.unallocated, image.free());

    let item = named(&items, "DSC00001.JPG");
    assert_eq!(item.state, State::Deleted);
    assert!(item.extents_certain);
    assert_eq!(folder(item), "DCIM");
    assert_eq!(item.size, one.len() as u64);
    assert_eq!(item.modified.as_ref().unwrap().value, MODIFIED_UNIX);
    assert_eq!(item.created.as_ref().unwrap().value, CREATED_UNIX);
    assert_eq!(read(&bytes, item), one);

    let item = named(&items, "DSC00002.JPG");
    assert_eq!(item.state, State::Deleted);
    assert!(item.extents_certain);
    assert_eq!(folder(item), "DCIM/101MSDCF");
    assert_eq!(read(&bytes, item), two);

    let item = named(&items, "DSC00003.JPG");
    assert_eq!(item.state, State::Existing);
    assert!(item.extents_certain);
    assert_eq!(read(&bytes, item), two);
    assert_eq!(kept.runs.len(), 1);
}

#[test]
fn a_deleted_file_whose_clusters_were_taken_again_is_not_certain() {
    let mut image = Image::new(Layout::default());
    let old = pattern(4 * 4096, 12);
    let new = pattern(4096, 13);
    let gone = image.stored(ROOT, "old.jpg", &old, &[3, 1]);
    let safe = image.stored(ROOT, "safe.jpg", &old, &[3, 1]);
    image.delete(gone.record, &gone.runs);
    image.delete(safe.record, &safe.runs);
    // A new file takes the last cluster of the first piece.
    let taken = gone.runs[0].0 + 2;
    image.mark(taken, 1, true);
    image.store(&new, &[(taken, 1)]);
    image.file(
        ROOT,
        "new.jpg",
        Stream::new(&[(Some(taken), 1)], new.len()).data(),
    );
    let bytes = image.finish();
    let (_, items) = scan_all(&bytes);
    let item = named(&items, "old.jpg");
    assert_eq!(item.state, State::Deleted);
    assert!(!item.extents_certain);
    assert_eq!(item.size, old.len() as u64);
    assert!(named(&items, "safe.jpg").extents_certain);
    assert!(named(&items, "new.jpg").extents_certain);
    assert_eq!(read(&bytes, named(&items, "new.jpg")), new);
}

#[test]
fn nothing_is_certain_about_clusters_the_bitmap_does_not_cover() {
    let mut image = Image::new(Layout::default());
    let content = pattern(4096, 14);
    let gone = image.stored(ROOT, "gone.jpg", &content, &[1]);
    image.delete(gone.record, &gone.runs);
    // `$Bitmap` loses its data: every cluster then counts as free for
    // carving, and no deleted file can be called untouched.
    let mut spec = image.specs[&BITMAP].clone();
    spec.attributes.pop();
    image.set(BITMAP, spec);
    let bytes = image.finish();
    let (info, items) = scan_all(&bytes);
    assert_eq!(info.unallocated, [Extent::new(0, bytes.len() as u64)]);
    assert!(!named(&items, "gone.jpg").extents_certain);
    assert_eq!(read(&bytes, named(&items, "gone.jpg")), content);

    // A bitmap that ends early covers only the clusters before its end.
    let mut spec = image.specs[&BITMAP].clone();
    let at = image.bitmap_at;
    spec.attributes
        .push(Stream::new(&[(Some(at), 1)], 1).data());
    image.set(BITMAP, spec);
    let (info, items) = scan_all(&image.finish());
    assert_eq!(
        info.unallocated,
        [
            Extent::new(2 * 4096, 2 * 4096),
            Extent::new(8 * 4096, bytes.len() as u64 - 8 * 4096)
        ]
    );
    assert!(!named(&items, "gone.jpg").extents_certain);
}

#[test]
fn files_cut_off_from_the_root_are_orphans() {
    let mut image = Image::new(Layout::default());
    let a = image.folder(ROOT, "A");
    let b = image.folder(a, "B");
    image.file(b, "deep.txt", resident(DATA, "", b"deep"));
    image.file(a, "shallow.txt", resident(DATA, "", b"shallow"));
    // A is deleted and its record is given to a new folder: the reference
    // B holds is now two sequence numbers behind.
    let a_record = a & 0xFFFF_FFFF_FFFF;
    image.delete(a_record, &[]);
    let mut spec = image.specs[&a_record].clone();
    spec.flags = IN_USE | DIRECTORY;
    spec.sequence += 1;
    spec.attributes[1] = file_name(ROOT, "Newer", WIN32);
    image.set(a_record, spec);
    let newer = image.reference(a_record);
    image.file(newer, "fresh.txt", resident(DATA, "", b"fresh"));

    // A parent that is a file, one past the end of the MFT, one that was
    // never written, and a file that names itself.
    let plain = image.file(ROOT, "plain.txt", resident(DATA, "", b"plain"));
    let plain = image.reference(plain);
    image.file(plain, "in a file.txt", resident(DATA, "", b"1"));
    image.file(9999 | 1 << 48, "beyond.txt", resident(DATA, "", b"2"));
    image.file(60 | 1 << 48, "blank.txt", resident(DATA, "", b"3"));
    let own = image.next_record | 1 << 48;
    image.file(own, "self.txt", resident(DATA, "", b"4"));
    // A record without any name.
    image.add(IN_USE, vec![resident(DATA, "", b"nameless")]);

    let bytes = image.finish();
    let (_, items) = scan_all(&bytes);
    assert_eq!(folder(named(&items, "deep.txt")), "$OrphanFiles/B");
    assert_eq!(folder(named(&items, "shallow.txt")), "$OrphanFiles");
    assert_eq!(folder(named(&items, "fresh.txt")), "Newer");
    assert_eq!(folder(named(&items, "plain.txt")), "");
    for name in ["in a file.txt", "beyond.txt", "blank.txt", "self.txt"] {
        assert_eq!(folder(named(&items, name)), "$OrphanFiles", "{name}");
    }
    let nameless: Vec<_> = items.iter().filter(|item| item.name.is_none()).collect();
    assert_eq!(nameless.len(), 1);
    assert_eq!(folder(nameless[0]), "$OrphanFiles");
    assert_eq!(nameless[0].kind, Kind::Other);
    assert_eq!(read(&bytes, nameless[0]), b"nameless");
}

#[test]
fn folders_inside_each_other_do_not_loop() {
    let mut image = Image::new(Layout::default());
    let a = image.folder(ROOT, "A");
    let b = image.folder(a, "B");
    let c = image.folder(b, "C");
    // A now claims to be inside C.
    let a_record = a & 0xFFFF_FFFF_FFFF;
    let mut spec = image.specs[&a_record].clone();
    spec.attributes[1] = file_name(c, "A", WIN32);
    image.set(a_record, spec);
    image.file(c, "lost.txt", resident(DATA, "", b"lost"));
    let (_, items) = scan_all(&image.finish());
    assert_eq!(folder(named(&items, "lost.txt")), "$OrphanFiles/A/B/C");

    // A chain deeper than the scan follows ends as an orphan too.
    let mut image = Image::new(Layout {
        mft: vec![(4, 128)],
        ..Layout::default()
    });
    let mut parent = ROOT;
    for _ in 0..300 {
        parent = image.folder(parent, "d");
    }
    image.file(parent, "deep.txt", resident(DATA, "", b"deep"));
    let (_, items) = scan_all(&image.finish());
    let path = folder(named(&items, "deep.txt"));
    assert!(path.starts_with("$OrphanFiles/d/d"));
    assert_eq!(path.matches('d').count(), 256);
}

#[test]
fn the_filesystems_own_files_and_named_streams_are_left_out() {
    let mut image = Image::new(Layout::default());
    let extend = image.reference(EXTEND);
    image.file(extend, "$UsnJrnl", resident(DATA, "", b"journal"));
    let deeper = image.folder(extend, "$RmMetadata");
    image.file(deeper, "$Repair", resident(DATA, "", b"repair"));
    image.file(ROOT, "$Secure", resident(DATA, "", b"secure"));
    // A `$` name is only special in the root.
    let bin = image.folder(ROOT, "$RECYCLE.BIN");
    image.file(bin, "$R1A2B3C.jpg", resident(DATA, "", b"recycled"));
    // A file with a named stream next to its content, and one with only a
    // named stream.
    image.add(
        IN_USE,
        vec![
            file_name(ROOT, "download.pdf", WIN32),
            resident(DATA, "", b"content"),
            resident(DATA, "Zone.Identifier", b"[ZoneTransfer]"),
        ],
    );
    image.add(
        IN_USE,
        vec![
            file_name(ROOT, "stream only", WIN32),
            resident(DATA, "hidden", b"hidden"),
        ],
    );
    let bytes = image.finish();
    let (_, items) = scan_all(&bytes);
    assert_eq!(names(&items), ["$R1A2B3C.jpg", "download.pdf"]);
    assert_eq!(folder(named(&items, "$R1A2B3C.jpg")), "$RECYCLE.BIN");
    assert_eq!(read(&bytes, named(&items, "download.pdf")), b"content");
}

#[test]
fn files_whose_bytes_are_not_on_disk_as_they_are_get_skipped() {
    let mut image = Image::new(Layout::default());
    let content = pattern(32 * 4096, 15);
    let runs = image.scatter(&content, &[16, 16]);
    let whole: Vec<_> = runs.iter().map(|&(at, len)| (Some(at), len)).collect();
    let with = |flags: u16, runs: &[(Option<usize>, usize)], valid: usize| {
        let mut stream = Stream::new(runs, content.len());
        stream.flags = flags;
        stream.valid = valid as u64;
        stream.data()
    };
    let hole = [(Some(runs[0].0), 5), (None, 11), (Some(runs[1].0), 16)];
    let tail = [whole[0], whole[1], (None, 64)];
    let size = content.len();
    // Flagged compressed, but every unit is stored in full.
    image.file(ROOT, "stored.jpg", with(COMPRESSED, &whole, size));
    image.file(ROOT, "squeezed.txt", with(COMPRESSED, &hole, size));
    image.file(ROOT, "sparse.vhd", with(SPARSE, &hole, size));
    // A hole past the end of the file does no harm.
    image.file(ROOT, "tail.bin", with(SPARSE, &tail, size));
    image.file(ROOT, "secret.docx", with(ENCRYPTED, &whole, size));
    image.file(ROOT, "half written.mp4", with(0, &whole, size / 2));
    let bytes = image.finish();
    let (_, items) = scan_all(&bytes);
    assert_eq!(names(&items), ["stored.jpg", "tail.bin"]);
    assert_eq!(read(&bytes, named(&items, "stored.jpg")), content);
    assert_eq!(read(&bytes, named(&items, "tail.bin")), content);
}

/// A file of three pieces whose run list is spread over its own record and
/// two more, tied together by an attribute list. Returns the records.
fn with_attribute_list(image: &mut Image, content: &[u8], list_on_disk: bool) -> [u64; 3] {
    let runs = image.scatter(content, &[3, 2, 4]);
    let base = image.next_record;
    image.next_record += 3;
    let reference = base | 1 << 48;
    let list: Vec<u8> = [
        list_entry(STANDARD_INFORMATION, 0, reference),
        list_entry(FILE_NAME, 0, reference),
        list_entry(DATA, 0, reference),
        // Out of order, as nothing forces a list to be sorted.
        list_entry(DATA, 5, (base + 2) | 1 << 48),
        list_entry(DATA, 3, (base + 1) | 1 << 48),
    ]
    .concat();
    let list = if list_on_disk {
        let at = image.take(1);
        image.store(&list, &[(at, 1)]);
        Stream::new(&[(Some(at), 1)], list.len()).attribute(ATTRIBUTE_LIST)
    } else {
        resident(ATTRIBUTE_LIST, "", &list)
    };
    let piece = |first_vcn: u64, run: (usize, usize)| {
        let mut stream = Stream::new(&[(Some(run.0), run.1)], content.len());
        stream.first_vcn = first_vcn;
        if first_vcn != 0 {
            // Only the first piece carries the sizes.
            stream.size = 0;
            stream.valid = 0;
        }
        stream.data()
    };
    image.set(
        base,
        Spec {
            sequence: 1,
            flags: IN_USE,
            base: 0,
            attributes: vec![
                standard_information(CREATED, MODIFIED),
                list,
                file_name(ROOT, "listed.mp4", WIN32),
                piece(0, runs[0]),
            ],
        },
    );
    for (step, first_vcn, run) in [(1, 3, runs[1]), (2, 5, runs[2])] {
        image.set(
            base + step,
            Spec {
                sequence: 1,
                flags: IN_USE,
                base: reference,
                attributes: vec![piece(first_vcn, run)],
            },
        );
    }
    [base, base + 1, base + 2]
}

#[test]
fn run_lists_continued_in_other_records_are_followed() {
    for list_on_disk in [false, true] {
        let mut image = Image::new(Layout::default());
        let content = pattern(9 * 4096 - 5, 16);
        let records = with_attribute_list(&mut image, &content, list_on_disk);
        let bytes = image.finish();
        let (_, items) = scan_all(&bytes);
        assert_eq!(items.len(), 1, "the other records are not files");
        let item = named(&items, "listed.mp4");
        assert_eq!(item.size, content.len() as u64);
        assert_eq!(item.extents.len(), 3);
        assert_eq!(item.state, State::Existing);
        assert_eq!(read(&bytes, item), content);

        // Deleted, all three records lose their in-use flag.
        for record in records {
            image.delete(record, &[]);
        }
        let bytes = image.finish();
        let (_, items) = scan_all(&bytes);
        assert_eq!(items.len(), 1);
        let item = named(&items, "listed.mp4");
        assert_eq!(item.state, State::Deleted);
        assert_eq!(read(&bytes, item), content);

        // One of the other records is taken by a new file: what is left
        // does not describe the old file any more.
        image.set(
            records[1],
            Spec {
                sequence: 3,
                flags: IN_USE,
                base: 0,
                attributes: vec![
                    file_name(ROOT, "new.txt", WIN32),
                    resident(DATA, "", b"new"),
                ],
            },
        );
        let (_, items) = scan_all(&image.finish());
        assert_eq!(names(&items), ["new.txt"]);
    }
}

#[test]
fn attribute_lists_that_point_in_circles_end() {
    let mut image = Image::new(Layout::default());
    let content = pattern(9 * 4096, 17);
    let records = with_attribute_list(&mut image, &content, false);
    // Every record lists every record, itself included, many times over.
    let list: Vec<u8> = (0..2)
        .flat_map(|round| {
            records
                .iter()
                .flat_map(move |&record| list_entry(DATA, round, record | 1 << 48))
                .collect::<Vec<_>>()
        })
        .collect();
    for record in records {
        let mut spec = image.specs[&record].clone();
        spec.attributes
            .insert(0, resident(ATTRIBUTE_LIST, "", &list));
        image.set(record, spec);
    }
    // The pieces no longer line up in the way the list says, which is all
    // that matters here: the scan ends and reports nothing it cannot read.
    let (_, items) = scan_all(&image.finish());
    assert!(items.len() <= 1);
}

#[test]
fn a_fragmented_mft_is_followed() {
    // 512-byte clusters and 1024-byte records, with a first run of an odd
    // length: record 16 lies half in the first run and half in the second.
    let layout = Layout {
        cluster: 512,
        record: 1024,
        clusters: 4096,
        mft: vec![(20, 33), (600, 40), (300, 71)],
    };
    let mut image = Image::new(layout);
    let content = pattern(5000, 18);
    let stored = image.stored(ROOT, "stored.bin", &content, &[4, 6]);
    image.next_record = 40;
    let folder_in_second = image.folder(ROOT, "second run");
    let small = pattern(600, 19);
    image.file(folder_in_second, "small.txt", resident(DATA, "", &small));
    image.next_record = 60;
    let folder_in_third = image.folder(folder_in_second, "third run");
    image.file(folder_in_third, "last.txt", resident(DATA, "", &small));
    let gone = image.stored(folder_in_third, "gone.bin", &content, &[10]);
    image.delete(gone.record, &gone.runs);
    let bytes = image.finish();
    let (info, items) = scan_all(&bytes);
    assert_eq!(info.cluster_size, 512);
    assert_eq!(info.unallocated, image.free());
    assert_eq!(items.len(), 4);
    assert_eq!(read(&bytes, named(&items, "stored.bin")), content);
    assert_eq!(read(&bytes, named(&items, "small.txt")), small);
    assert_eq!(folder(named(&items, "small.txt")), "second run");
    assert_eq!(read(&bytes, named(&items, "last.txt")), small);
    assert_eq!(folder(named(&items, "last.txt")), "second run/third run");
    assert_eq!(read(&bytes, named(&items, "gone.bin")), content);
    assert_eq!(stored.runs.len(), 2);

    // The same with files in the record that straddles two runs: its
    // content is in two places on the disk.
    let mut image = Image::new(Layout {
        cluster: 512,
        record: 1024,
        clusters: 4096,
        mft: vec![(20, 49), (600, 40), (300, 71)],
    });
    assert_eq!(image.record_places(24).len(), 2);
    let straddling = pattern(650, 20);
    image.file(ROOT, "straddling.txt", resident(DATA, "", &straddling));
    let bytes = image.finish();
    let (_, items) = scan_all(&bytes);
    let item = named(&items, "straddling.txt");
    assert_eq!(read(&bytes, item), straddling);
    assert!(item.extents.iter().any(|extent| extent.offset >= 600 * 512));
}

#[test]
fn an_mft_whose_own_run_list_continues_in_another_record_is_followed() {
    let mut image = Image::new(Layout {
        mft: vec![(4, 8), (40, 8), (60, 8)],
        ..Layout::default()
    });
    let reference = image.reference(MFT);
    let size = 24 * 4096;
    let piece = |first_vcn: u64, at: usize| {
        let mut stream = Stream::new(&[(Some(at), 8)], size);
        stream.first_vcn = first_vcn;
        stream.data()
    };
    let list: Vec<u8> = [
        list_entry(DATA, 0, reference),
        list_entry(DATA, 8, 15 | 1 << 48),
        list_entry(DATA, 16, 16 | 1 << 48),
    ]
    .concat();
    let mut spec = image.specs[&MFT].clone();
    spec.attributes[2] = resident(ATTRIBUTE_LIST, "", &list);
    spec.attributes.push(piece(0, 4));
    image.set(MFT, spec);
    for (record, first_vcn, at) in [(15, 8, 40), (16, 16, 60)] {
        image.set(
            record,
            Spec {
                sequence: 1,
                flags: IN_USE,
                base: reference,
                attributes: vec![piece(first_vcn, at)],
            },
        );
    }
    // Records 32 to 63 are in the second run, 64 to 95 in the third.
    image.next_record = 50;
    let content = pattern(700, 21);
    image.file(ROOT, "second.txt", resident(DATA, "", &content));
    image.next_record = 90;
    image.file(ROOT, "third.txt", resident(DATA, "", &content));
    let bytes = image.finish();
    let (_, items) = scan_all(&bytes);
    assert_eq!(names(&items), ["second.txt", "third.txt"]);
    assert_eq!(read(&bytes, named(&items, "third.txt")), content);
}

#[test]
fn the_mirror_stands_in_for_a_damaged_mft_record() {
    let mut image = Image::new(Layout::default());
    let content = pattern(3 * 4096, 22);
    image.stored(ROOT, "kept.bin", &content, &[3]);
    let good = image.finish();
    let mft = 4 * 4096;
    let mirror = image.mirror * 4096;

    // Record 0 gone altogether, its protection broken, its signature
    // changed, its `$DATA` cut off.
    let mut cases = Vec::new();
    let mut bytes = good.clone();
    bytes[mft..mft + 1024].fill(0);
    cases.push(bytes);
    let mut bytes = good.clone();
    bytes[mft + 510] ^= 0xFF;
    cases.push(bytes);
    let mut bytes = good.clone();
    bytes[mft..mft + 4].copy_from_slice(b"BAAD");
    cases.push(bytes);
    let mut bytes = good.clone();
    bytes[mft + 0x18..mft + 0x1C].copy_from_slice(&0x100u32.to_le_bytes());
    cases.push(bytes);
    // `$Volume` and `$Bitmap` are read once the MFT is known; `$Volume`
    // is in the mirror too.
    let mut bytes = good.clone();
    bytes[mft + 3 * 1024..mft + 4 * 1024].fill(0);
    cases.push(bytes);
    for bytes in &cases {
        let (info, items) = scan_all(bytes);
        assert_eq!(info.label.as_deref(), Some("AJIAN"));
        assert_eq!(info.unallocated, image.free());
        assert_eq!(read(bytes, named(&items, "kept.bin")), content);
    }

    // Both copies gone: nothing can be described, and the volume is left
    // to carving.
    let mut bytes = cases.remove(0);
    bytes[mirror..mirror + 1024].fill(0);
    assert!(try_scan(&bytes).is_none());
    // The mirror outside the volume is the same as no mirror.
    let mut bytes = cases.remove(0);
    bytes[56..64].copy_from_slice(&u64::MAX.to_le_bytes());
    assert!(try_scan(&bytes).is_none());
}

#[test]
fn damaged_records_cost_only_themselves() {
    let mut image = Image::new(Layout::default());
    let content = pattern(2 * 4096, 23);
    let mut records = Vec::new();
    for index in 0..8 {
        let stored = image.stored(ROOT, &format!("{index}.bin"), &content, &[2]);
        records.push(stored.record);
    }
    let folder_record = image.folder(ROOT, "Folder") & 0xFFFF_FFFF_FFFF;
    image.file(
        image.reference(folder_record),
        "inside.txt",
        resident(DATA, "", b"in"),
    );

    // The second protected place does not hold the sequence number.
    image.damage(records[0], |record| record[1022] ^= 1);
    // The first one neither.
    image.damage(records[1], |record| record[510] ^= 1);
    // The array is said to be elsewhere, and to have more entries.
    image.damage(records[2], |record| record[4] = 0xF0);
    image.damage(records[3], |record| record[6] = 9);
    // The signature of a record chkdsk gave up on.
    image.damage(records[4], |record| record[..4].copy_from_slice(b"BAAD"));
    // The first attribute starts past the end of the record.
    image.damage(records[5], |record| record[0x14..0x16].fill(0xFF));
    // The folder's record is unreadable: its file is an orphan.
    image.damage(folder_record, |record| record.fill(0));
    let bytes = image.finish();
    let (_, items) = scan_all(&bytes);
    assert_eq!(names(&items), ["6.bin", "7.bin", "inside.txt"]);
    assert_eq!(folder(named(&items, "inside.txt")), "$OrphanFiles");
    assert_eq!(read(&bytes, named(&items, "7.bin")), content);
}

/// Rewrites attribute `index` of record `number` with `edit` and keeps the
/// record's protection valid, so that the scan gets to read it.
fn edit_attribute(image: &mut Image, number: u64, index: usize, edit: impl FnOnce(&mut Vec<u8>)) {
    let mut spec = image.specs[&number].clone();
    edit(&mut spec.attributes[index]);
    image.set(number, spec);
}

#[test]
fn attributes_that_do_not_fit_are_refused() {
    let mut image = Image::new(Layout::default());
    let content = pattern(4096, 24);
    let stored = |image: &mut Image, name: &str| image.stored(ROOT, name, &content, &[1]).record;
    // Attribute lengths: past the record, zero, smaller than a header,
    // not a multiple of eight.
    for (name, len) in [
        ("past", 4000u32),
        ("huge", u32::MAX),
        ("zero", 0),
        ("tiny", 16),
        ("odd", 99),
    ] {
        let record = stored(&mut image, name);
        edit_attribute(&mut image, record, 2, |a| put(a, 4, &len.to_le_bytes()));
    }
    // The same in the attribute before the data: nothing after it can be
    // found, so the file has no content to report.
    let record = stored(&mut image, "name too long");
    edit_attribute(&mut image, record, 1, |a| put(a, 4, &2000u32.to_le_bytes()));
    // A run list said to start before the attribute's header ends, and
    // one said to start past the attribute.
    let record = stored(&mut image, "runs early");
    edit_attribute(&mut image, record, 2, |a| put(a, 32, &8u16.to_le_bytes()));
    let record = stored(&mut image, "runs late");
    edit_attribute(&mut image, record, 2, |a| put(a, 32, &500u16.to_le_bytes()));
    // Resident content said to be longer than its attribute, and to start
    // inside the header.
    let record = image.file(ROOT, "value long", resident(DATA, "", b"abc"));
    edit_attribute(&mut image, record, 2, |a| put(a, 16, &900u32.to_le_bytes()));
    let record = image.file(ROOT, "value early", resident(DATA, "", b"abc"));
    edit_attribute(&mut image, record, 2, |a| put(a, 20, &4u16.to_le_bytes()));
    // A name longer than its attribute: the file is kept, without it.
    let record = stored(&mut image, "name cut");
    edit_attribute(&mut image, record, 1, |a| a[24 + 64] = 200);
    // More bytes in use than the record has.
    let record = stored(&mut image, "used.bin");
    image.set(record, image.specs[&record].clone());
    image.damage(record, |r| {
        r[0x18..0x1C].copy_from_slice(&u32::MAX.to_le_bytes())
    });
    // Fewer bytes in use than the attributes take: the data is cut off.
    let record = stored(&mut image, "cut.bin");
    image.damage(record, |r| {
        r[0x18..0x1C].copy_from_slice(&0x120u32.to_le_bytes())
    });
    stored(&mut image, "fine.bin");
    let bytes = image.finish();
    let (_, items) = scan_all(&bytes);
    assert_eq!(names(&items), ["<none>", "fine.bin", "used.bin"]);
    assert_eq!(read(&bytes, named(&items, "used.bin")), content);
}

#[test]
fn run_lists_that_cannot_be_are_refused() {
    let mut image = Image::new(Layout::default());
    let clusters = image.clusters;
    let content = pattern(4 * 4096, 25);
    let runs = image.scatter(&content, &[2, 2]);
    let (a, b) = (runs[0].0, runs[1].0);
    let size = content.len();
    let add = |image: &mut Image, name: &str, runs: &[(Option<usize>, usize)], size: usize| {
        image.file(ROOT, name, Stream::new(runs, size).data());
    };
    add(&mut image, "fine.bin", &[(Some(a), 2), (Some(b), 2)], size);
    // Past the end of the volume, by a little and by a lot.
    add(
        &mut image,
        "past.bin",
        &[(Some(a), 2), (Some(clusters - 1), 2)],
        size,
    );
    add(
        &mut image,
        "far.bin",
        &[(Some(a), 2), (Some(1 << 40), 2)],
        size,
    );
    add(&mut image, "long.bin", &[(Some(a), 1 << 50)], size);
    // Before its start.
    let mut stream = Stream::new(&[(Some(a), 2)], size);
    stream.runs = vec![0x11, 0x02, a as u8, 0x11, 0x02, 0x80, 0x00];
    image.file(ROOT, "before.bin", stream.data());
    // The same clusters again and again, for a size no disk has.
    add(&mut image, "loop.bin", &[(Some(a), 2), (Some(a), 2)], size);
    add(
        &mut image,
        "overlap.bin",
        &[(Some(a), 2), (Some(a + 1), 2)],
        size,
    );
    let again: Vec<_> = (0..100).map(|_| (Some(a), 2)).collect();
    add(&mut image, "bomb.bin", &again, 200 * 4096);
    // Fewer clusters than the size needs, and a size beyond anything.
    add(&mut image, "short.bin", &[(Some(a), 2)], size);
    add(
        &mut image,
        "absurd.bin",
        &[(Some(a), 2), (Some(b), 2)],
        usize::MAX,
    );
    // Malformed entries: no length, a width of nine bytes, cut short.
    for (name, runs) in [
        ("nolen.bin", vec![0x10, 0x05, 0x00]),
        ("wide.bin", vec![0x19, 1, 2, 3, 4, 5, 6, 7, 8, 9, 5, 0]),
        ("cut.bin", vec![0x44, 0x01]),
        ("zero.bin", vec![0x11, 0x00, a as u8, 0x00]),
    ] {
        let mut stream = Stream::new(&[], size);
        stream.runs = runs;
        image.file(ROOT, name, stream.data());
    }
    // No runs at all for a file with a size, which is fine for one
    // without.
    add(&mut image, "none.bin", &[], size);
    add(&mut image, "empty.bin", &[], 0);
    let bytes = image.finish();
    let (_, items) = scan_all(&bytes);
    assert_eq!(names(&items), ["empty.bin", "fine.bin"]);
    assert_eq!(read(&bytes, named(&items, "fine.bin")), content);
    assert!(named(&items, "empty.bin").extents.is_empty());
}

#[test]
fn a_truncated_image_gives_what_is_still_there() {
    let mut image = Image::new(Layout::default());
    let content = pattern(4 * 4096, 26);
    image.stored(ROOT, "near.bin", &content, &[4]);
    image.next = 400;
    image.stored(ROOT, "far.bin", &content, &[4]);
    let bytes = image.finish();
    assert_eq!(names(&scan_all(&bytes).1), ["far.bin", "near.bin"]);

    let half = &bytes[..200 * 4096];
    let (info, items) = scan_all(half);
    assert_eq!(names(&items), ["near.bin"]);
    assert_eq!(read(half, named(&items, "near.bin")), content);
    assert!(info.unallocated.last().unwrap().end().unwrap() <= half.len() as u64);

    // Cut at every sector through the boot sector, the MFT, the mirror and
    // the bitmap: never a panic, never an extent outside what is left.
    for sectors in 0..(40 * 4096 / SECTOR) {
        try_scan(&bytes[..sectors * SECTOR]);
    }
    try_scan(&bytes[..bytes.len() - 1]);
}

#[test]
fn boot_sectors_that_are_not_ntfs_are_left_alone() {
    let image = Image::new(Layout::default());
    let good = image.finish();
    assert!(try_scan(&good).is_some());
    let cases: Vec<(&str, usize, Vec<u8>)> = vec![
        ("name", 3, b"NTFS\0\0\0\0".to_vec()),
        ("name", 3, b"MSDOS5.0".to_vec()),
        ("signature", 510, vec![0x55, 0xAB]),
        ("sector size 0", 11, vec![0, 0]),
        ("sector size 256", 11, vec![0, 1]),
        ("sector size 513", 11, vec![1, 2]),
        ("sector size 8192", 11, vec![0, 0x20]),
        ("cluster of no sectors", 13, vec![0]),
        ("cluster of three sectors", 13, vec![3]),
        ("cluster code -128", 13, vec![0x80]),
        ("cluster code -13", 13, vec![0xF3]),
        ("no sectors", 40, vec![0; 8]),
        ("sectors overflow", 40, vec![0xFF; 8]),
        ("mft at zero", 48, vec![0; 8]),
        ("mft at the end", 48, 512u64.to_le_bytes().to_vec()),
        ("mft far away", 48, vec![0xFF; 8]),
        ("record of no size", 64, vec![0]),
        ("record of 256 bytes", 64, vec![0xF8]),
        ("record of 128 KiB", 64, vec![0xEF]),
        ("record of three clusters", 64, vec![3]),
        ("index record of no size", 68, vec![0]),
        ("index record of 2^31 bytes", 68, vec![0xE1]),
    ];
    for (what, at, value) in cases {
        let mut bytes = good.clone();
        put(&mut bytes, at, &value);
        assert!(try_scan(&bytes).is_none(), "{what}");
    }
    assert!(try_scan(&[]).is_none());
    assert!(try_scan(&good[..511]).is_none());
    assert!(try_scan(&good[..512]).is_none());
}

#[test]
fn every_size_encoding_is_understood() {
    let layouts = [
        // The smallest of everything.
        (512, 512, 4096, vec![(16, 64)]),
        // Two clusters per record, written as a count.
        (512, 1024, 4096, vec![(16, 128)]),
        // One cluster per record, written as a count.
        (4096, 4096, 512, vec![(4, 40)]),
        // The largest record there is, written as a power of two.
        (512, 65_536, 16_384, vec![(16, 32 * 128)]),
        // The largest cluster a sector count can say.
        (65_536, 1024, 32, vec![(1, 1)]),
        // Clusters written as a power of two: 128 KiB and 2 MiB.
        (131_072, 1024, 24, vec![(1, 1)]),
        (2 << 20, 4096, 12, vec![(1, 1)]),
    ];
    for (cluster, record, clusters, mft) in layouts {
        let mut image = Image::new(Layout {
            cluster,
            record,
            clusters,
            mft,
        });
        let big = pattern(cluster + 100, 27);
        let small = pattern(300.min(record / 3), 28);
        let stored = image.stored(ROOT, "big.bin", &big, &[1, 1]);
        let folder_ref = image.folder(ROOT, "Folder");
        image.file(folder_ref, "small.txt", resident(DATA, "", &small));
        let gone = image.stored(folder_ref, "gone.bin", &big, &[2]);
        image.delete(gone.record, &gone.runs);
        let bytes = image.finish();
        let (info, items) = scan_all(&bytes);
        assert_eq!(info.cluster_size, cluster as u64);
        assert_eq!(info.unallocated, image.free(), "{cluster} {record}");
        assert_eq!(items.len(), 3, "{cluster} {record}");
        assert_eq!(read(&bytes, named(&items, "big.bin")), big);
        assert_eq!(read(&bytes, named(&items, "small.txt")), small);
        assert_eq!(folder(named(&items, "small.txt")), "Folder");
        assert_eq!(read(&bytes, named(&items, "gone.bin")), big);
        assert_eq!(named(&items, "gone.bin").state, State::Deleted);
        assert!(named(&items, "gone.bin").extents_certain);
        assert_eq!(stored.runs.len(), 2);
    }
}

#[test]
fn a_volume_larger_than_its_boot_sector_says_ends_where_that_says() {
    let mut image = Image::new(Layout::default());
    let content = pattern(4096, 29);
    image.stored(ROOT, "a.bin", &content, &[1]);
    let mut bytes = image.finish();
    // A partition is one sector longer than the volume, for the copy of
    // the boot sector; more than that is not part of the volume either.
    bytes.extend(vec![0xAA; 3 * 4096 + SECTOR]);
    let (info, items) = scan_all(&bytes);
    assert_eq!(info.unallocated, image.free());
    assert_eq!(read(&bytes, named(&items, "a.bin")), content);
}

#[test]
fn random_damage_never_breaks_the_scan() {
    let mut image = Image::new(Layout {
        cluster: 512,
        record: 1024,
        clusters: 2048,
        mft: vec![(16, 65), (400, 63)],
    });
    let content = pattern(6000, 30);
    let folder_ref = image.folder(ROOT, "Folder");
    let inner = image.folder(folder_ref, "Inner");
    image.stored(inner, "a.jpg", &content, &[3, 5, 4]);
    let gone = image.stored(folder_ref, "b.jpg", &content, &[12]);
    image.delete(gone.record, &gone.runs);
    image.file(inner, "c.txt", resident(DATA, "", &content[..600]));
    with_attribute_list(&mut image, &content[..4500], false);
    with_attribute_list(&mut image, &content[..4500], true);
    let good = image.finish();
    assert_eq!(scan_all(&good).1.len(), 5);

    let mft_start = 16 * 512;
    let used = 40 * 1024;
    let mut state = 0x2545_F491u32;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state as usize
    };
    for round in 0..4000 {
        let mut bytes = good.clone();
        for _ in 0..1 + next() % 6 {
            // Mostly the records, sometimes the boot sector.
            let at = if round % 8 == 0 {
                next() % 512
            } else {
                mft_start + next() % used
            };
            bytes[at] = match next() % 4 {
                0 => 0x00,
                1 => 0xFF,
                2 => bytes[at] ^ (1 << (next() % 8)),
                _ => next() as u8,
            };
        }
        // Keep the protection valid in half of the rounds, so that the
        // damage is read and not just refused.
        if round % 2 == 0 {
            for record in 0..40 {
                let at = mft_start + record * 1024;
                let number = [bytes[at + 0x30], bytes[at + 0x31]];
                bytes[at + 510..at + 512].copy_from_slice(&number);
                bytes[at + 1022..at + 1024].copy_from_slice(&number);
            }
        }
        try_scan(&bytes);
    }
}
