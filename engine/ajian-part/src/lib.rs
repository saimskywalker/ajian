//! Partition tables: MBR and GPT.
//!
//! [`partitions`] reads the table of a disk and says where its volumes are.
//! The table is untrusted like everything else on the disk: every partition
//! reported lies inside the source, and chains of logical partitions are
//! followed only so far.

use std::collections::HashSet;
use std::fmt;

use ajian_io::ReadAt;

/// The result type of this crate.
pub type Result<T> = std::result::Result<T, Error>;

/// What can go wrong while reading a partition table.
#[derive(Debug)]
pub enum Error {
    /// The source could not be read.
    Io(ajian_io::Error),
    /// The table contradicts itself beyond what the parser can work around.
    Corrupt(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "{error}"),
            Self::Corrupt(what) => write!(f, "partition table is damaged: {what}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Corrupt(_) => None,
        }
    }
}

impl From<ajian_io::Error> for Error {
    fn from(error: ajian_io::Error) -> Self {
        Self::Io(error)
    }
}

/// What the table says a partition holds. A hint only: the table is often
/// wrong, and the filesystem scan decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PartitionKind {
    /// FAT12, FAT16 or FAT32 (MBR types such as 0x06, 0x0B and 0x0C).
    Fat,
    /// "Basic data": exFAT or NTFS on MBR (type 0x07); exFAT, NTFS or FAT
    /// on GPT.
    BasicData,
    /// An EFI system partition, which is FAT inside.
    EfiSystem,
    /// Space a system keeps for itself, with no files in it: the Microsoft
    /// reserved partition and the BIOS boot partition of GPT disks.
    Reserved,
    /// Anything else.
    Unknown,
}

/// One partition of a disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Partition {
    /// Where it starts, in bytes from the start of the source.
    pub offset: u64,
    /// Its length in bytes. Cut to the end of the source when the table
    /// says it reaches further.
    pub len: u64,
    /// What the table says it holds.
    pub kind: PartitionKind,
    /// Its name. Only GPT has names.
    pub name: Option<String>,
}

/// The sector size MBR addresses count in, on nearly every disk.
const SECTOR: u64 = 512;
/// The one they count in on a disk that only has sectors of 4096 bytes. The
/// table does not say so.
const LARGE_SECTOR: u64 = 4096;
/// The sector sizes tried for GPT, whose header does not say which it uses.
const GPT_SECTOR_SIZES: [u64; 2] = [512, 4096];
/// How many logical partitions are followed inside an extended one.
const MAX_LOGICAL: usize = 128;
/// The largest GPT entry array that is read. The usual one is 16 KiB.
const MAX_GPT_ARRAY: u64 = 1 << 20;

/// Lists the partitions of `source`, in the order the table has them.
///
/// The list is empty when there is no table, as on a card formatted
/// without one: the whole source is then one volume.
pub fn partitions(source: &dyn ReadAt) -> Result<Vec<Partition>> {
    let mut sector = [0u8; 512];
    if source.size() < SECTOR {
        return Ok(Vec::new());
    }
    source.read_exact_at(0, &mut sector)?;
    // A filesystem's boot sector carries the same signature as an MBR, and
    // its boot code can pass for partition entries.
    if is_boot_sector(&sector) {
        return Ok(Vec::new());
    }

    let entries = parse_mbr(&sector);
    let used = |entry: &&MbrEntry| entry.kind != 0 && entry.kind != 0xEE;
    let protective = entries.is_some_and(|entries| entries.iter().any(|e| e.kind == 0xEE));
    let has_own = entries.is_some_and(|entries| entries.iter().any(|e| used(&e)));
    // GPT is looked for behind a protective MBR, and also when sector 0
    // holds nothing: a wiped first sector leaves the GPT intact.
    if (protective || !has_own)
        && let Some(found) = gpt(source)
    {
        return Ok(found);
    }
    match entries {
        Some(entries) if has_own => Ok(mbr_partitions(source, &entries, SECTOR)),
        _ if protective => Err(Error::Corrupt(
            "the GPT header and its backup are both unusable",
        )),
        _ => Ok(Vec::new()),
    }
}

/// The partitions of an MBR read as if its addresses count sectors of 4096
/// bytes. Worth a try when nothing is found where [`partitions`] says.
///
/// Empty when there is no MBR of its own; a GPT is tried for both sector
/// sizes already. Also empty when a partition would then end behind the
/// source: the table counts in 512 bytes after all, and what lies at eight
/// times the offset is at most the remains of an older volume.
pub fn mbr_with_large_sectors(source: &dyn ReadAt) -> Result<Vec<Partition>> {
    let mut sector = [0u8; 512];
    if source.size() < LARGE_SECTOR {
        return Ok(Vec::new());
    }
    source.read_exact_at(0, &mut sector)?;
    if is_boot_sector(&sector) {
        return Ok(Vec::new());
    }
    let fits = |entry: &MbrEntry| {
        let end = entry.start.saturating_add(entry.sectors);
        entry.kind == 0 || end.saturating_mul(LARGE_SECTOR) <= source.size()
    };
    Ok(match parse_mbr(&sector) {
        Some(entries) if entries.iter().all(|e| e.kind != 0xEE && fits(e)) => {
            mbr_partitions(source, &entries, LARGE_SECTOR)
        }
        _ => Vec::new(),
    })
}

fn le16(bytes: &[u8], at: usize) -> u16 {
    bytes
        .get(at..)
        .and_then(|rest| rest.first_chunk::<2>())
        .map_or(0, |chunk| u16::from_le_bytes(*chunk))
}

fn le32(bytes: &[u8], at: usize) -> u32 {
    bytes
        .get(at..)
        .and_then(|rest| rest.first_chunk::<4>())
        .map_or(0, |chunk| u32::from_le_bytes(*chunk))
}

fn le64(bytes: &[u8], at: usize) -> u64 {
    bytes
        .get(at..)
        .and_then(|rest| rest.first_chunk::<8>())
        .map_or(0, |chunk| u64::from_le_bytes(*chunk))
}

/// Whether sector 0 is the boot sector of a FAT, exFAT or NTFS volume
/// rather than a partition table.
fn is_boot_sector(sector: &[u8; 512]) -> bool {
    if sector[510] != 0x55 || sector[511] != 0xAA {
        return false;
    }
    // The name is enough: the scan of these two does not look at the jump
    // either, which a damaged sector may have lost.
    if matches!(&sector[3..11], b"EXFAT   " | b"NTFS    ") {
        return true;
    }
    if !matches!(sector[0], 0xEB | 0xE9) {
        return false;
    }
    // The fields every FAT boot sector has. Boot loaders that start with
    // the same jump leave them zero.
    let media = sector[21];
    matches!(le16(sector, 11), 512 | 1024 | 2048 | 4096)
        && sector[13].is_power_of_two()
        && le16(sector, 14) != 0
        && matches!(sector[16], 1 | 2)
        && (media == 0xF0 || media >= 0xF8)
}

/// One of the four entries of an MBR or of a link in the logical chain.
#[derive(Debug, Clone, Copy)]
struct MbrEntry {
    kind: u8,
    /// The first sector. What it counts from depends on where the entry is.
    start: u64,
    sectors: u64,
}

/// The four entries of a sector that is a partition table. `None` when the
/// signature is missing or an entry has an impossible status byte.
fn parse_mbr(sector: &[u8; 512]) -> Option<[MbrEntry; 4]> {
    if sector[510] != 0x55 || sector[511] != 0xAA {
        return None;
    }
    let mut entries = [MbrEntry {
        kind: 0,
        start: 0,
        sectors: 0,
    }; 4];
    for (entry, raw) in entries.iter_mut().zip(sector[446..510].chunks_exact(16)) {
        // The status is "active" or not; anything else is not an entry.
        if !matches!(raw.first(), Some(0x00 | 0x80)) {
            return None;
        }
        *entry = MbrEntry {
            kind: raw.get(4).copied().unwrap_or(0),
            start: u64::from(le32(raw, 8)),
            sectors: u64::from(le32(raw, 12)),
        };
    }
    Some(entries)
}

fn is_extended(kind: u8) -> bool {
    matches!(kind, 0x05 | 0x0F | 0x85)
}

fn mbr_kind(kind: u8) -> PartitionKind {
    match kind {
        // The second row are the "hidden" variants of the first.
        0x01 | 0x04 | 0x06 | 0x0B | 0x0C | 0x0E => PartitionKind::Fat,
        0x11 | 0x14 | 0x16 | 0x1B | 0x1C | 0x1E => PartitionKind::Fat,
        0x07 | 0x17 => PartitionKind::BasicData,
        0xEF => PartitionKind::EfiSystem,
        _ => PartitionKind::Unknown,
    }
}

/// Adds a partition if any of it lies inside the source.
fn push(
    out: &mut Vec<Partition>,
    size: u64,
    offset: Option<u64>,
    len: Option<u64>,
    kind: PartitionKind,
    name: Option<String>,
) {
    let (Some(offset), Some(len)) = (offset, len) else {
        return;
    };
    let len = len.min(size.saturating_sub(offset));
    if offset > 0 && len > 0 {
        out.push(Partition {
            offset,
            len,
            kind,
            name,
        });
    }
}

/// The partitions of an MBR whose addresses count sectors of `sector_size`
/// bytes.
fn mbr_partitions(
    source: &dyn ReadAt,
    entries: &[MbrEntry; 4],
    sector_size: u64,
) -> Vec<Partition> {
    let size = source.size();
    let mut out = Vec::new();
    for entry in entries {
        if entry.kind == 0 || entry.kind == 0xEE || entry.sectors == 0 {
            continue;
        }
        if is_extended(entry.kind) {
            logical_partitions(source, entry.start, sector_size, &mut out);
        } else {
            push(
                &mut out,
                size,
                entry.start.checked_mul(sector_size),
                entry.sectors.checked_mul(sector_size),
                mbr_kind(entry.kind),
                None,
            );
        }
    }
    out
}

/// Follows the chain of logical partitions inside the extended partition
/// that starts at sector `extended`.
///
/// Each link is a sector laid out like an MBR. Its first entry is a
/// logical partition, counted from the link itself; its second points to
/// the next link, counted from the start of the extended partition.
fn logical_partitions(
    source: &dyn ReadAt,
    extended: u64,
    sector_size: u64,
    out: &mut Vec<Partition>,
) {
    let size = source.size();
    let mut seen = HashSet::new();
    let mut link = extended;
    while seen.len() < MAX_LOGICAL && link != 0 && seen.insert(link) {
        let mut sector = [0u8; 512];
        let read = link
            .checked_mul(sector_size)
            .is_some_and(|at| source.read_exact_at(at, &mut sector).is_ok());
        let Some([logical, next, ..]) = read.then(|| parse_mbr(&sector)).flatten() else {
            return;
        };
        if logical.kind != 0 && logical.sectors != 0 && !is_extended(logical.kind) {
            push(
                out,
                size,
                link.checked_add(logical.start)
                    .and_then(|sector| sector.checked_mul(sector_size)),
                logical.sectors.checked_mul(sector_size),
                mbr_kind(logical.kind),
                None,
            );
        }
        if !is_extended(next.kind) || next.start == 0 {
            return;
        }
        let Some(next_link) = extended.checked_add(next.start) else {
            return;
        };
        link = next_link;
    }
}

/// CRC-32 as GPT uses it (the one of zlib and Ethernet), bit by bit: the
/// tables it checks are small.
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 0 {
                crc >> 1
            } else {
                (crc >> 1) ^ 0xEDB8_8320
            };
        }
    }
    !crc
}

/// A GPT header that passed its checks.
#[derive(Debug)]
struct GptHeader {
    /// Where the other copy of the header says it is.
    alternate: u64,
    entries_lba: u64,
    entry_count: u64,
    entry_size: u64,
    entries_crc: u32,
}

/// The partitions of the first usable GPT: the primary header, or failing
/// that its backup, for each sector size. `None` when there is none.
fn gpt(source: &dyn ReadAt) -> Option<Vec<Partition>> {
    for sector_size in GPT_SECTOR_SIZES {
        let primary = gpt_header(source, sector_size, 1);
        if let Some(found) = primary
            .as_ref()
            .and_then(|header| gpt_entries(source, sector_size, header))
        {
            return Some(found);
        }
        // The backup is where the primary says, or in the last sector.
        let last = source
            .size()
            .checked_div(sector_size)
            .and_then(|n| n.checked_sub(1));
        let stated = primary.map(|header| header.alternate);
        for lba in [stated, last.filter(|lba| Some(*lba) != stated)]
            .into_iter()
            .flatten()
            .filter(|lba| *lba > 1)
        {
            if let Some(found) = gpt_header(source, sector_size, lba)
                .and_then(|header| gpt_entries(source, sector_size, &header))
            {
                return Some(found);
            }
        }
    }
    None
}

/// Reads and checks the GPT header in sector `lba`.
fn gpt_header(source: &dyn ReadAt, sector_size: u64, lba: u64) -> Option<GptHeader> {
    let mut sector = vec![0u8; usize::try_from(sector_size).ok()?];
    source
        .read_exact_at(lba.checked_mul(sector_size)?, &mut sector)
        .ok()?;
    if sector.get(..8)? != b"EFI PART" {
        return None;
    }
    let header_len = usize::try_from(le32(&sector, 12)).ok()?;
    if header_len < 92 {
        return None;
    }
    // The checksum covers the header with its own field as zero.
    let header = sector.get_mut(..header_len)?;
    let stated = le32(header, 16);
    header.get_mut(16..20)?.fill(0);
    if crc32(header) != stated || le64(header, 24) != lba {
        return None;
    }
    let found = GptHeader {
        alternate: le64(header, 32),
        entries_lba: le64(header, 72),
        entry_count: u64::from(le32(header, 80)),
        entry_size: u64::from(le32(header, 84)),
        entries_crc: le32(header, 88),
    };
    (found.entry_size >= 128).then_some(found)
}

/// Reads the entry array `header` points to and checks it.
fn gpt_entries(
    source: &dyn ReadAt,
    sector_size: u64,
    header: &GptHeader,
) -> Option<Vec<Partition>> {
    let size = source.size();
    let len = header.entry_count.checked_mul(header.entry_size)?;
    let offset = header.entries_lba.checked_mul(sector_size)?;
    // Check against the source before allocating what the header asks for.
    if len > MAX_GPT_ARRAY || offset.checked_add(len)? > size {
        return None;
    }
    let mut array = vec![0u8; usize::try_from(len).ok()?];
    source.read_exact_at(offset, &mut array).ok()?;
    if crc32(&array) != header.entries_crc {
        return None;
    }

    let mut out = Vec::new();
    for entry in array.chunks_exact(usize::try_from(header.entry_size).ok()?) {
        let type_id = entry.first_chunk::<16>()?;
        let (first, last) = (le64(entry, 32), le64(entry, 40));
        if type_id == &[0u8; 16] || last < first {
            continue;
        }
        // The length is cut to the source below, so it may saturate here.
        let sectors = last.saturating_sub(first).saturating_add(1);
        push(
            &mut out,
            size,
            first.checked_mul(sector_size),
            Some(sectors.saturating_mul(sector_size)),
            gpt_kind(type_id),
            gpt_name(entry),
        );
    }
    Some(out)
}

fn gpt_kind(type_id: &[u8; 16]) -> PartitionKind {
    // GUIDs as they are on disk: the first three groups little-endian.
    /// EBD0A0A2-B9E5-4433-87C0-68B6B72699C7
    const BASIC_DATA: [u8; 16] = [
        0xA2, 0xA0, 0xD0, 0xEB, 0xE5, 0xB9, 0x33, 0x44, 0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99,
        0xC7,
    ];
    /// C12A7328-F81F-11D2-BA4B-00A0C93EC93B
    const EFI_SYSTEM: [u8; 16] = [
        0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9,
        0x3B,
    ];
    /// E3C9E316-0B5C-4DB8-817D-F92DF00215AE
    const MICROSOFT_RESERVED: [u8; 16] = [
        0x16, 0xE3, 0xC9, 0xE3, 0x5C, 0x0B, 0xB8, 0x4D, 0x81, 0x7D, 0xF9, 0x2D, 0xF0, 0x02, 0x15,
        0xAE,
    ];
    /// 21686148-6449-6E6F-744E-656564454649
    const BIOS_BOOT: [u8; 16] = *b"Hah!IdontNeedEFI";
    match *type_id {
        BASIC_DATA => PartitionKind::BasicData,
        EFI_SYSTEM => PartitionKind::EfiSystem,
        MICROSOFT_RESERVED | BIOS_BOOT => PartitionKind::Reserved,
        _ => PartitionKind::Unknown,
    }
}

/// The name of a GPT entry: up to 36 UTF-16 units, ended by a zero.
fn gpt_name(entry: &[u8]) -> Option<String> {
    let units = entry
        .get(56..128)?
        .chunks_exact(2)
        .map(|pair| le16(pair, 0))
        .take_while(|unit| *unit != 0);
    let name: String = char::decode_utf16(units)
        .map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect();
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_matches_the_standard_check_value() {
        assert_eq!(crc32(b""), 0);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }
}
