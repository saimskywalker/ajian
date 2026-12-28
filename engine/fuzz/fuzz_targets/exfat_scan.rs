//! The exFAT scan over arbitrary bytes.
//!
//! The first byte of the input picks how much help the scan gets; the rest
//! is the volume. Random bytes almost never look like a boot sector, so two
//! of the three modes write one over the start of the volume: one leaves the
//! layout fields to the input, the other fills in a layout that fits, so
//! that the input is spent on the FAT, the bitmap and the directories.
//!
//! Whatever the bytes are, the scan must return without a panic, every
//! extent it reports must lie inside the source and cover the file's size,
//! and the free space it reports must be ascending runs inside the source.

#![no_main]

use ajian_fs::FsKind;
use ajian_io::MemSource;
use libfuzzer_sys::fuzz_target;

/// The largest volume the target scans.
const MAX_SIZE: usize = 1 << 20;

fuzz_target!(|bytes: &[u8]| {
    let Some((&mode, rest)) = bytes.split_first() else {
        return;
    };
    let mut image = rest.get(..MAX_SIZE).unwrap_or(rest).to_vec();
    if mode % 3 != 0 && image.len() >= 512 {
        image[3..11].copy_from_slice(b"EXFAT   ");
        image[510..512].copy_from_slice(&[0x55, 0xAA]);
    }
    if mode % 3 == 2 && image.len() >= 2048 {
        // 512-byte sectors and clusters, the FAT in sector 1 or sectors 1
        // and 2, the heap after it. Sector 1 holds 128 FAT entries.
        let sectors = u32::try_from(image.len() / 512).unwrap_or(u32::MAX);
        let fat_sectors = 1 + u32::from(mode & 0x80 != 0);
        let heap = 1 + fat_sectors;
        image[80..84].copy_from_slice(&1u32.to_le_bytes());
        image[84..88].copy_from_slice(&fat_sectors.to_le_bytes());
        image[88..92].copy_from_slice(&heap.to_le_bytes());
        image[92..96].copy_from_slice(&(sectors - heap).to_le_bytes());
        // The root directory starts in one of the first four clusters.
        image[96..100].copy_from_slice(&(2 + u32::from(mode >> 3 & 3)).to_le_bytes());
        image[108] = 9;
        image[109] = 0;
    }
    let size = u64::try_from(image.len()).unwrap_or(u64::MAX);
    let source = MemSource::new(image);
    let mut items = Vec::new();
    let Ok(Some(info)) = ajian_fs::scan(&source, &mut |item| items.push(item)) else {
        return;
    };
    // The other filesystems have targets of their own.
    if info.kind != FsKind::ExFat {
        return;
    }
    assert!(info.cluster_size.is_power_of_two());
    assert!(info.data_offset < size);
    let mut end = 0;
    for extent in &info.unallocated {
        assert!(extent.len > 0 && extent.offset >= info.data_offset);
        assert!(end == 0 || extent.offset > end);
        end = extent.end().expect("a free run overflows");
        assert!(end <= size);
    }
    for item in &items {
        let mut covered = 0u64;
        for extent in &item.extents {
            assert!(extent.end().expect("an extent overflows") <= size);
            covered += extent.len;
        }
        assert!(covered >= item.size);
        assert!(item.folder.is_some());
    }
});
