//! Which parts of a source are volumes, and which are raw data.
//!
//! The partition table says where volumes may be; the filesystem scan says
//! whether they are. Everything the clusters of a recognised volume do not
//! cover is raw data: the whole source when nothing is recognised. The table is untrusted, so
//! how much of it is followed has a limit.

use ajian_fs::VolumeInfo;
use ajian_io::ReadAt;
use ajian_model::{Extent, FoundItem, Provenance, Sourced};
use ajian_part::{Partition, PartitionKind};

use crate::{cut, merged, without};

/// The most partitions a filesystem is looked for in.
const MAX_PARTITIONS: usize = 128;

/// How many times over the partitions together may cover the source. A sane
/// table covers it once; a crafted one can point every entry at the same
/// large volume.
const MAX_COVER: u64 = 2;

/// Space outside every partition is mentioned from this size on. A table
/// always leaves a little for itself and for alignment.
const WORTH_MENTIONING: u64 = 32 << 20;

/// Space behind the last cluster of a volume, inside its partition, is
/// mentioned from this size on, or from one cluster when that is larger. A
/// little is always left where the last cluster did not fit.
const TAIL_WORTH_MENTIONING: u64 = 1 << 20;

/// A filesystem found on the source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volume {
    /// Where it lies on the source: its partition, or the whole source.
    pub range: Extent,
    /// What the filesystem says about itself. Offsets in here count from
    /// the start of the volume.
    pub info: VolumeInfo,
}

impl Volume {
    /// `extent` of the volume as one of the source, cut to the volume.
    fn on_source(&self, extent: Extent) -> Extent {
        let len = extent.len.min(self.range.len.saturating_sub(extent.offset));
        Extent::new(self.range.offset.saturating_add(extent.offset), len)
    }

    /// The part of the source its clusters cover.
    fn clusters(&self) -> Extent {
        self.on_source(self.info.clusters)
    }
}

/// A part of the source the table calls a partition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Candidate {
    pub(crate) range: Extent,
    /// The folder its files are shown in, when the source has more than one
    /// volume: two cards' worth of `DCIM/IMG_0001.JPG` must not mix.
    pub(crate) folder: Option<String>,
}

/// What the partition table of a source says.
#[derive(Debug, Default)]
pub(crate) struct Table {
    /// The partitions worth looking at, in the order of the table. Empty
    /// when there is no table, or none that can be used.
    pub(crate) candidates: Vec<Candidate>,
    /// Every partition that may hold files, looked at or not.
    named: Vec<Extent>,
    /// The partitions a system keeps for itself.
    reserved: Vec<Extent>,
}

impl Table {
    /// The table of `source`. A damaged one is no reason to stop: the source
    /// is then raw data.
    pub(crate) fn read(source: &dyn ReadAt) -> Self {
        let table = ajian_part::partitions(source).unwrap_or_default();
        Self::new(source.size(), table)
    }

    /// The table read for a disk that only has sectors of 4096 bytes.
    pub(crate) fn read_large_sectors(source: &dyn ReadAt) -> Self {
        let table = ajian_part::mbr_with_large_sectors(source).unwrap_or_default();
        Self::new(source.size(), table)
    }

    fn new(size: u64, table: Vec<Partition>) -> Self {
        let mut out = Self::default();
        let mut budget = size.saturating_mul(MAX_COVER);
        let mut kept: Vec<(usize, Partition)> = Vec::new();
        for (index, partition) in table.into_iter().enumerate() {
            let range = Extent::new(partition.offset, partition.len);
            if partition.kind == PartitionKind::Reserved {
                out.reserved.push(range);
            } else {
                out.named.push(range);
            }
            let known = kept.iter().any(|(_, k)| k.offset == partition.offset);
            if known || partition.len > budget || kept.len() >= MAX_PARTITIONS {
                continue;
            }
            budget = budget.saturating_sub(partition.len);
            kept.push((index, partition));
        }
        // The partition of the user's files goes without a name when it is
        // the only one of its kind: next to it are just those that systems
        // make for themselves. Every other one has its own name, so that no
        // two can mix.
        let alone = kept.len() == 1;
        let data = |p: &Partition| matches!(p.kind, PartitionKind::Fat | PartitionKind::BasicData);
        let divided = kept.iter().filter(|(_, p)| data(p)).count() > 1;
        out.candidates = kept
            .iter()
            .map(|(index, partition)| {
                let number = index.saturating_add(1);
                Candidate {
                    range: Extent::new(partition.offset, partition.len),
                    folder: if alone || (data(partition) && !divided) {
                        None
                    } else if partition.kind == PartitionKind::EfiSystem {
                        Some(format!("Volume {number} (EFI)"))
                    } else {
                        Some(format!("Volume {number}"))
                    },
                }
            })
            .collect();
        out
    }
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
        length(&self.regions)
    }
}

/// What the deep scan has to search, in the order of the source: the free
/// space of every volume, and everything no cluster of a volume covers. No
/// byte is searched twice, even when volumes overlap.
///
/// Crafted volumes can make this long; `None` when `go_on` says to stop.
pub(crate) fn searches(
    size: u64,
    volumes: &[Volume],
    go_on: &mut dyn FnMut() -> bool,
) -> Option<Vec<Search>> {
    let mut out: Vec<Search> = outside(size, volumes.iter().map(Volume::clusters))
        .into_iter()
        .map(|range| Search {
            range,
            regions: vec![range],
            block_size: 512,
            data_offset: range.offset,
        })
        .collect();
    // The free space of the volumes so far, for those that follow.
    let mut taken: Vec<Extent> = Vec::new();
    for (index, volume) in volumes.iter().enumerate() {
        if index > 0 && !go_on() {
            return None;
        }
        let mut regions: Vec<Extent> = volume
            .info
            .unallocated
            .iter()
            .map(|extent| volume.on_source(*extent))
            .filter(|extent| extent.len > 0)
            .collect();
        let overlaps = |others: &[Volume]| others.iter().any(|o| overlap(o.range, volume.range));
        let (earlier, rest) = volumes.split_at_checked(index).unwrap_or_default();
        if overlaps(earlier) {
            regions = cut(&regions, &taken);
        }
        if overlaps(rest.get(1..).unwrap_or_default()) {
            taken.extend_from_slice(&regions);
            taken = merged(taken);
        }
        out.push(Search {
            range: volume.range,
            regions,
            block_size: volume.info.cluster_size.max(512),
            data_offset: volume.range.offset.saturating_add(volume.info.data_offset),
        });
    }
    out.sort_by_key(|search| search.range.offset);
    Some(out)
}

/// How many bytes nobody looked at when there was no deep scan, although
/// files may be there: partitions whose filesystem is not known, and large
/// space behind a filesystem or outside every partition. The whole source
/// when no filesystem was recognised at all.
///
/// Reserved partitions do not count, nor does what lies before the clusters
/// of a volume: every volume has its own tables there.
pub(crate) fn unsearched(size: u64, table: &Table, volumes: &[Volume]) -> u64 {
    if volumes.is_empty() {
        return size;
    }
    let ranges = || volumes.iter().map(|volume| volume.range);
    let covered = volumes.iter().map(|volume| {
        let clusters = volume.clusters();
        let end = clusters.offset.saturating_add(clusters.len);
        let start = volume.range.offset;
        Extent::new(start, end.saturating_sub(start))
    });
    let rest = outside(size, covered.chain(table.reserved.iter().copied()));

    let unknown = table.named.iter().copied();
    let unknown: Vec<Extent> = unknown.filter(|p| ranges().all(|r| r != *p)).collect();
    let not_unknown = outside(size, unknown.iter().copied());
    let mut total = length(&without(&rest, not_unknown));

    let known = without(&rest, unknown);
    let cluster = volumes.iter().map(|v| v.info.cluster_size).max();
    let tail = cluster.unwrap_or(0).max(TAIL_WORTH_MENTIONING);
    let gaps = without(&known, ranges().collect());
    let tails = without(&known, outside(size, ranges()));
    for (pieces, least) in [(gaps, WORTH_MENTIONING), (tails, tail)] {
        for piece in pieces.iter().filter(|piece| piece.len >= least) {
            total = total.saturating_add(piece.len);
        }
    }
    total
}

/// The source without the parts `taken`.
fn outside(size: u64, taken: impl Iterator<Item = Extent>) -> Vec<Extent> {
    without(&[Extent::new(0, size)], taken.collect())
}

fn length(extents: &[Extent]) -> u64 {
    extents
        .iter()
        .fold(0u64, |sum, extent| sum.saturating_add(extent.len))
}

fn overlap(a: Extent, b: Extent) -> bool {
    let end = |e: Extent| e.offset.saturating_add(e.len);
    a.offset < end(b) && b.offset < end(a)
}
