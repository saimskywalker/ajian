//! Partition tables over arbitrary bytes.
//!
//! The first byte of the input says whether the target repairs the GPT
//! checksums before the run: a fuzzer cannot guess a CRC-32, and without
//! that the entry array is never reached. Every partition reported must
//! lie inside the source.

#![no_main]

use ajian_io::{MemSource, ReadAt};
use libfuzzer_sys::fuzz_target;

/// The largest entry array the target checksums.
const MAX_ARRAY: u64 = 64 * 1024;

fuzz_target!(|bytes: &[u8]| {
    let Some((mode, disk)) = bytes.split_first() else {
        return;
    };
    let mut disk = disk.to_vec();
    if mode & 1 == 1 {
        seal_gpt(&mut disk, 512);
    }
    if mode & 2 == 2 {
        let last = (disk.len() / 512).saturating_sub(1) * 512;
        seal_gpt(&mut disk, last);
    }

    let source = MemSource::new(disk);
    let size = source.size();
    // A damaged table is an error; a panic or a partition outside the
    // source is a bug.
    if let Ok(found) = ajian_part::partitions(&source) {
        for part in &found {
            assert!(part.len > 0, "{part:?} is empty");
            let end = part.offset.checked_add(part.len).expect("no overflow");
            assert!(end <= size, "{part:?} leaves the source");
        }
    }
});

/// Makes the 512 bytes at `at` a GPT header with valid checksums, keeping
/// the fields the fuzzer chose.
fn seal_gpt(disk: &mut [u8], at: usize) {
    if at < 512 || disk.len() < at + 512 {
        return;
    }
    disk[at..at + 8].copy_from_slice(b"EFI PART");
    disk[at + 12..at + 16].copy_from_slice(&92u32.to_le_bytes());
    disk[at + 24..at + 32].copy_from_slice(&(at as u64 / 512).to_le_bytes());

    let field = |disk: &[u8], from: usize, len: usize| {
        let mut raw = [0u8; 8];
        raw[..len].copy_from_slice(&disk[at + from..at + from + len]);
        u64::from_le_bytes(raw)
    };
    let array_at = field(disk, 72, 8).checked_mul(512);
    let array_len = field(disk, 80, 4).checked_mul(field(disk, 84, 4));
    if let (Some(array_at), Some(array_len)) = (array_at, array_len)
        && array_len <= MAX_ARRAY
        && array_at.checked_add(array_len).is_some_and(|end| end <= disk.len() as u64)
    {
        let crc = crc32(&disk[array_at as usize..(array_at + array_len) as usize]);
        disk[at + 88..at + 92].copy_from_slice(&crc.to_le_bytes());
    }
    disk[at + 16..at + 20].fill(0);
    let crc = crc32(&disk[at..at + 92]);
    disk[at + 16..at + 20].copy_from_slice(&crc.to_le_bytes());
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 * (crc & 1));
        }
    }
    !crc
}
