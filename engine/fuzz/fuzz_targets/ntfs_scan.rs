//! The NTFS scan over arbitrary bytes.
//!
//! The first byte of the input picks how much help the scan gets; the rest
//! is the volume. Random bytes almost never look like a boot sector, and a
//! file record is only read when the two-byte check at the end of each of
//! its sectors holds, so three of the four modes write a boot sector over
//! the start of the volume: one leaves the layout to the input, one fills
//! in a layout that fits and makes every record of the MFT area pass its
//! check, and one also writes a `$MFT` record whose run list covers that
//! area, so that the input is spent on the records of files and folders.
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
/// The size of a file record in the layout the target writes.
const RECORD: usize = 1024;

fuzz_target!(|bytes: &[u8]| {
    let Some((&mode, rest)) = bytes.split_first() else {
        return;
    };
    let mut image = rest.get(..MAX_SIZE).unwrap_or(rest).to_vec();
    if mode % 4 != 0 && image.len() >= 512 {
        image[3..11].copy_from_slice(b"NTFS    ");
        image[510..512].copy_from_slice(&[0x55, 0xAA]);
    }
    if mode % 4 >= 2 && image.len() >= 8 * RECORD {
        // 512-byte sectors and clusters, 1024-byte records, the MFT in one
        // of the first clusters after the boot sector, its copy behind it.
        let sectors = (image.len() / 512) as u64;
        let mft = 2 + u64::from(mode >> 2 & 3);
        image[11..13].copy_from_slice(&512u16.to_le_bytes());
        image[13] = 1;
        image[40..48].copy_from_slice(&sectors.to_le_bytes());
        image[48..56].copy_from_slice(&mft.to_le_bytes());
        image[56..64].copy_from_slice(&(mft + 16).to_le_bytes());
        image[64] = 0xF6;
        image[68] = 0xF4;
        let start = mft as usize * 512;
        for record in image[start..].chunks_exact_mut(RECORD) {
            record[..4].copy_from_slice(b"FILE");
            record[4..8].copy_from_slice(&[0x30, 0, 3, 0]);
            let number = [record[0x30], record[0x31]];
            record[510..512].copy_from_slice(&number);
            record[1022..1024].copy_from_slice(&number);
        }
        if mode % 4 == 3 {
            // `$MFT`: one unnamed, non-resident `$DATA` whose single run is
            // up to 64 clusters from the MFT's first.
            let clusters = ((image.len() - start) / 512).min(64) as u8;
            let record = &mut image[start..start + RECORD];
            record[0x14..0x16].copy_from_slice(&0x38u16.to_le_bytes());
            record[0x16..0x18].copy_from_slice(&1u16.to_le_bytes());
            record[0x18..0x1C].copy_from_slice(&0x88u32.to_le_bytes());
            record[0x20..0x28].fill(0);
            let attribute = &mut record[0x38..0x88];
            attribute.fill(0);
            attribute[0] = 0x80;
            attribute[4] = 0x48;
            attribute[8] = 1;
            attribute[0x20] = 0x40;
            let size = u64::from(clusters) * 512;
            attribute[0x28..0x30].copy_from_slice(&size.to_le_bytes());
            attribute[0x30..0x38].copy_from_slice(&size.to_le_bytes());
            attribute[0x38..0x40].copy_from_slice(&size.to_le_bytes());
            attribute[0x40..0x43].copy_from_slice(&[0x11, clusters, mft as u8]);
            attribute[0x48..0x4C].fill(0xFF);
        }
    }
    let size = u64::try_from(image.len()).unwrap_or(u64::MAX);
    let source = MemSource::new(image);
    let mut items = Vec::new();
    let Ok(Some(info)) = ajian_fs::scan(&source, &mut |item| items.push(item)) else {
        return;
    };
    // The other filesystems have targets of their own.
    if info.kind != FsKind::Ntfs {
        return;
    }
    assert!(info.cluster_size.is_power_of_two() && info.cluster_size >= 512);
    assert_eq!(info.data_offset, 0);
    let mut end = 0;
    for extent in &info.unallocated {
        assert!(extent.len > 0 && extent.len % info.cluster_size == 0);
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
        let folder = &item.folder.as_ref().expect("items have a folder").value;
        assert!(!folder.starts_with('/') && !folder.ends_with('/'));
        if let Some(name) = &item.name {
            assert!(!name.value.is_empty() && !name.value.contains('/'));
        }
    }
});
