//! The FAT scan over arbitrary bytes.
//!
//! Random bytes almost never pass for a boot sector, so the first byte of
//! the input picks a variant and the target writes the handful of fields
//! that make the rest of the input a FAT12, FAT16 or FAT32 volume. All other
//! fields, the allocation table and the directories stay as the fuzzer made
//! them. Whatever the scan reports must lie inside the source.

#![no_main]

use ajian_fs::FsKind;
use ajian_io::{MemSource, ReadAt};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|bytes: &[u8]| {
    let Some((variant, image)) = bytes.split_first() else {
        return;
    };
    let mut image = image.to_vec();
    if image.len() >= 512 && variant % 4 != 3 {
        shape_boot_sector(&mut image, *variant);
    }
    check(image);
});

/// Makes sector 0 the boot sector of a small volume. The cluster count in
/// it decides the variant, and may be far more than the image holds: the
/// scan has to cope with that.
fn shape_boot_sector(image: &mut [u8], variant: u8) {
    let sectors = (image.len() / 512) as u32;
    image[0] = 0xEB;
    image[3..11].copy_from_slice(b"FUZZ    ");
    image[11..13].copy_from_slice(&512u16.to_le_bytes());
    image[13] = 1 << (image[13] % 3);
    image[14..16].copy_from_slice(&1u16.to_le_bytes());
    image[16] = 1 + (image[16] & 1);
    image[21] = 0xF8;
    image[510] = 0x55;
    image[511] = 0xAA;
    let (root_entries, total, table_16, table_32) = match variant % 4 {
        0 => (16u16, sectors, 1u16, 0u32),
        1 => (16, 40_000, 1, 0),
        _ => (0, 600_000, 0, 1),
    };
    image[17..19].copy_from_slice(&root_entries.to_le_bytes());
    image[19..21].fill(0);
    image[32..36].copy_from_slice(&total.to_le_bytes());
    image[22..24].copy_from_slice(&table_16.to_le_bytes());
    if variant % 4 == 2 {
        image[36..40].copy_from_slice(&table_32.to_le_bytes());
        // Keep the root directory near the start, where the image is.
        let root = 2 + u32::from(image[44] % 8);
        image[44..48].copy_from_slice(&root.to_le_bytes());
    }
}

fn check(image: Vec<u8>) {
    let source = MemSource::new(image);
    let size = source.size();
    let mut items = Vec::new();
    let info = ajian_fs::scan(&source, &mut |item| items.push(item))
        .expect("reading memory does not fail");
    if info.is_none() {
        assert!(items.is_empty(), "items without a filesystem");
    }
    // FAT always knows a file's name and folder; NTFS may report a record
    // without a name, which its own target checks.
    let fat = info
        .as_ref()
        .is_some_and(|info| matches!(info.kind, FsKind::Fat12 | FsKind::Fat16 | FsKind::Fat32));

    for item in &items {
        let mut covered = 0u64;
        for extent in &item.extents {
            let end = extent.end().expect("an extent does not overflow");
            assert!(end <= size, "{item:?} leaves the source");
            covered += extent.len;
        }
        assert!(covered >= item.size, "{item:?} is not covered");
        if !fat {
            continue;
        }
        let folder = &item.folder.as_ref().expect("items have a folder").value;
        let name = &item.name.as_ref().expect("items have a name").value;
        assert!(!name.is_empty() && !name.contains('/'), "{item:?}");
        assert!(
            !folder.starts_with('/') && !folder.ends_with('/'),
            "{item:?}"
        );
    }

    if let Some(info) = info {
        assert!(info.cluster_size >= 512);
        let mut previous_end = 0u64;
        for run in &info.unallocated {
            assert!(run.len > 0 && run.len % info.cluster_size == 0);
            assert!(run.offset >= info.data_offset && run.offset > previous_end);
            previous_end = run.end().expect("a run does not overflow");
            assert!(previous_end <= size, "free space leaves the source");
        }
    }
}
