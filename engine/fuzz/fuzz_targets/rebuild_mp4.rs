//! `rebuild_mp4` over arbitrary bytes.
//!
//! The first byte picks the cluster size and how many files start where;
//! the rest is the disk. The call may not panic, and what it returns must
//! be possible: every extent inside the free space it was given, exactly
//! the length it reports, and no cluster in two files.

#![no_main]

use ajian_io::MemSource;
use ajian_model::Extent;
use ajian_rebuild::{Limits, rebuild_mp4};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|bytes: &[u8]| {
    let Some((&pick, data)) = bytes.split_first() else {
        return;
    };
    let cluster = if pick & 1 == 0 { 512u64 } else { 1024 };
    let size = data.len() as u64;
    let clusters = size / cluster;
    // Files start at the first cluster and at clusters picked by the input.
    let mut starts = vec![0u64];
    for (i, b) in data.iter().take(usize::from(pick >> 6)).enumerate() {
        starts.push(u64::from(*b).wrapping_mul(i as u64 + 7) % clusters.max(1) * cluster);
    }
    // A hole in the free space when the second bit is set.
    let free = if pick & 2 == 0 || clusters < 4 {
        vec![Extent::new(0, size)]
    } else {
        vec![Extent::new(0, cluster * 2), Extent::new(cluster * 3, size - cluster * 3)]
    };
    let limits = Limits {
        max_index: 1 << 16,
        max_samples: 1 << 12,
        max_gap: 256,
        max_span: 1 << 12,
        max_read: 8 << 20,
        max_index_tries: 256,
    };
    let source = MemSource::new(data.to_vec());
    let results = rebuild_mp4(&source, &starts, cluster, 0, &free, &limits);
    assert_eq!(results.len(), starts.len());

    let mut taken: Vec<(u64, u64)> = Vec::new();
    for rebuilt in results.iter().flatten() {
        let total: u64 = rebuilt.extents.iter().map(|e| e.len).sum();
        assert_eq!(total, rebuilt.len);
        for extent in &rebuilt.extents {
            let end = extent.offset + extent.len;
            assert!(
                free.iter().any(|f| f.offset <= extent.offset && end <= f.offset + f.len),
                "{extent:?} is not in free space"
            );
            assert_eq!(extent.offset % cluster, 0);
            taken.push((extent.offset, end));
        }
    }
    taken.sort_unstable();
    for pair in taken.windows(2) {
        assert!(pair[0].1 <= pair[1].0, "two files share {pair:?}");
    }
});
