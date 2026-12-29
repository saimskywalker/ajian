//! Which parts of a source are volumes, and which are raw data.
//!
//! The partition table says where volumes may be; the filesystem scan says
//! whether they are. Everything outside a recognised volume is raw data:
//! the whole source when nothing is recognised. The table is untrusted, so
//! how much of it is followed has a limit.

use ajian_fs::VolumeInfo;
use ajian_io::ReadAt;
use ajian_model::{Extent, FoundItem, Provenance, Sourced};
use ajian_part::PartitionKind;

use crate::without;

/// The most partitions a filesystem is looked for in.
const MAX_PARTITIONS: usize = 128;

/// How many times over the partitions together may cover the source. A sane
/// table covers it once; a crafted one can point every entry at the same
/// large volume.
const MAX_COVER: u64 = 2;

/// Space outside every partition is mentioned from this size on. A table
/// always leaves a little for itself and for alignment.
const WORTH_MENTIONING: u64 = 32 << 20;

/// A filesystem found on the source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volume {
    /// Where it lies on the source: its partition, or the whole source.
    pub range: Extent,
    /// What the filesystem says about itself. Offsets in here count from
    /// the start of the volume.
    pub info: VolumeInfo,
}

/// A part of the source the table calls a partition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Candidate {
    pub(crate) range: Extent,
    /// The folder its files are shown in, when the source has more than one
    /// volume: two cards' worth of `DCIM/IMG_0001.JPG` must not mix.
    pub(crate) folder: Option<String>,
}

/// The partitions worth looking at, in the order of the table. Empty when
/// there is no table, or none that can be used.
pub(crate) fn candidates(source: &dyn ReadAt) -> Vec<Candidate> {
    // A damaged table is no reason to stop: the source is then raw data.
    let table = ajian_part::partitions(source).unwrap_or_default();
    let mut budget = source.size().saturating_mul(MAX_COVER);
    let mut kept: Vec<(usize, ajian_part::Partition)> = Vec::new();
    for (index, partition) in table.into_iter().enumerate() {
        if kept.len() >= MAX_PARTITIONS {
            break;
        }
        let known = kept.iter().any(|(_, k)| k.offset == partition.offset);
        if known || partition.len > budget {
            continue;
        }
        budget = budget.saturating_sub(partition.len);
        kept.push((index, partition));
    }
    // The small boot partition most GPT disks start with is no volume of
    // the user's, so it does not make the disk a divided one.
    let is_boot = |p: &ajian_part::Partition| p.kind == PartitionKind::EfiSystem;
    let divided = kept.iter().filter(|(_, p)| !is_boot(p)).count() > 1;
    let alone = kept.len() == 1;
    kept.iter()
        .map(|(index, partition)| Candidate {
            range: Extent::new(partition.offset, partition.len),
            folder: if is_boot(partition) && !alone {
                Some("EFI".to_owned())
            } else if divided {
                Some(format!("Volume {}", index.saturating_add(1)))
            } else {
                None
            },
        })
        .collect()
}

/// Turns an item described by the volume at `range` into one of the source:
/// its extents count from the start of the source, end with the volume, and
/// its folder says which volume it is on.
pub(crate) fn place(item: &mut FoundItem, range: Extent, folder: Option<&str>) {
    for extent in &mut item.extents {
        // Data outside its own volume belongs to someone else.
        let len = extent.len.min(range.len.saturating_sub(extent.offset));
        *extent = Extent::new(range.offset.saturating_add(extent.offset), len);
    }
    if let Some(volume) = folder {
        item.folder = Some(match item.folder.take() {
            Some(inner) if !inner.value.is_empty() => {
                Sourced::new(format!("{volume}/{}", inner.value), inner.from)
            }
            Some(root) => Sourced::new(volume.to_owned(), root.from),
            None => Sourced::new(volume.to_owned(), Provenance::Derived),
        });
    }
}

/// One pass of the deep scan: a volume's free space, or raw data. Nothing
/// found in it reaches past `range`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Search {
    pub(crate) range: Extent,
    /// What to search, counted from the start of the source.
    pub(crate) regions: Vec<Extent>,
    pub(crate) block_size: u64,
    /// Where the first block starts, counted from the start of the source.
    pub(crate) data_offset: u64,
}

impl Search {
    /// How much there is to search.
    pub(crate) fn len(&self) -> u64 {
        self.regions
            .iter()
            .fold(0u64, |sum, r| sum.saturating_add(r.len))
    }
}

/// What the deep scan has to search, in the order of the source. No byte is
/// searched twice, even when volumes overlap.
pub(crate) fn searches(size: u64, volumes: &[Volume]) -> Vec<Search> {
    let mut out: Vec<Search> = raw(size, volumes)
        .into_iter()
        .map(|range| Search {
            range,
            regions: vec![range],
            block_size: 512,
            data_offset: range.offset,
        })
        .collect();
    for (index, volume) in volumes.iter().enumerate() {
        let range = volume.range;
        let mut regions: Vec<Extent> = volume
            .info
            .unallocated
            .iter()
            .map(|r| {
                let len = r.len.min(range.len.saturating_sub(r.offset));
                Extent::new(range.offset.saturating_add(r.offset), len)
            })
            .filter(|r| r.len > 0)
            .collect();
        let earlier = volumes.get(..index).unwrap_or_default();
        for other in earlier.iter().filter(|other| overlap(other.range, range)) {
            let taken = other
                .info
                .unallocated
                .iter()
                .map(|r| Extent::new(other.range.offset.saturating_add(r.offset), r.len))
                .collect();
            regions = without(&regions, taken);
        }
        out.push(Search {
            range,
            regions,
            block_size: volume.info.cluster_size.max(512),
            data_offset: range.offset.saturating_add(volume.info.data_offset),
        });
    }
    out.sort_by_key(|search| search.range.offset);
    out
}

/// How many bytes nobody looked at when there was no deep scan: partitions
/// whose filesystem is not known, and large space outside every partition.
/// The whole source when no filesystem was recognised at all.
pub(crate) fn unsearched(size: u64, candidates: &[Candidate], volumes: &[Volume]) -> u64 {
    if volumes.is_empty() {
        return size;
    }
    raw(size, volumes)
        .into_iter()
        .filter(|gap| {
            gap.len >= WORTH_MENTIONING || candidates.iter().any(|c| overlap(c.range, *gap))
        })
        .fold(0u64, |sum, gap| sum.saturating_add(gap.len))
}

/// Everything outside the recognised volumes.
fn raw(size: u64, volumes: &[Volume]) -> Vec<Extent> {
    without(
        &[Extent::new(0, size)],
        volumes.iter().map(|volume| volume.range).collect(),
    )
}

fn overlap(a: Extent, b: Extent) -> bool {
    let end = |e: Extent| e.offset.saturating_add(e.len);
    a.offset < end(b) && b.offset < end(a)
}
