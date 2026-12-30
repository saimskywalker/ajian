//! H.265 parameter sets and the start of slice headers (ITU-T H.265, 7.3).

use crate::bits::Bits;
use crate::nal::{Order, Picture};

/// What a sequence parameter set says, as far as repair needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sps {
    pub(crate) id: u32,
    pub(crate) chroma: u32,
    separate_planes: bool,
    pub(crate) depth: u32,
    order_bits: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// Coding tree blocks in a picture.
    blocks: u32,
}

impl Sps {
    /// Whether both say the same, whatever their numbers.
    pub(crate) fn same(&self, other: &Self) -> bool {
        let renamed = Self {
            id: self.id,
            ..other.clone()
        };
        *self == renamed
    }

    /// Reads the NAL unit `nal`, header included, already unescaped.
    pub(crate) fn read(nal: &[u8]) -> Option<Self> {
        let mut bits = Bits::new(nal.get(2..)?);
        bits.skip(4)?;
        let layers = bits.take(3)?;
        bits.skip(1)?;
        // profile_tier_level.
        bits.skip(96)?;
        let mut present = Vec::new();
        for _ in 0..layers {
            present.push((bits.flag()?, bits.flag()?));
        }
        if layers > 0 {
            for _ in layers..8 {
                bits.skip(2)?;
            }
        }
        for (profile, level) in present {
            bits.skip(if profile { 88 } else { 0 })?;
            bits.skip(if level { 8 } else { 0 })?;
        }
        let id = bits.ue(15)?;
        let chroma = bits.ue(3)?;
        let separate_planes = chroma == 3 && bits.flag()?;
        let (across, down) = (bits.ue(16384)?, bits.ue(16384)?);
        let (mut width, mut height) = (across, down);
        if bits.flag()? {
            let x = if matches!(chroma, 1 | 2) { 2 } else { 1 };
            let y = if chroma == 1 { 2 } else { 1 };
            let mut cut = || bits.ue(16384)?.checked_add(bits.ue(16384)?);
            width = width.checked_sub(cut()?.checked_mul(x)?)?;
            height = height.checked_sub(cut()?.checked_mul(y)?)?;
        }
        let depth = bits.ue(8)?;
        bits.ue(8)?;
        let order_bits = bits.ue(12)?.checked_add(4)?;
        let every = bits.flag()?;
        for _ in 0..if every { layers.checked_add(1)? } else { 1 } {
            for _ in 0..3 {
                bits.ue(u32::MAX)?;
            }
        }
        let smallest = bits.ue(3)?.checked_add(3)?;
        let block = 1u32.checked_shl(smallest.checked_add(bits.ue(3)?)?.min(6))?;
        Some(Self {
            id,
            chroma,
            separate_planes,
            depth,
            order_bits,
            width,
            height,
            blocks: across
                .div_ceil(block)
                .checked_mul(down.div_ceil(block))
                .filter(|&blocks| blocks > 0)?,
        })
    }
}

/// What a picture parameter set says, as far as repair needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pps {
    pub(crate) id: u32,
    sps: u32,
    dependent: bool,
    output_flag: bool,
    extra_bits: u32,
}

impl Pps {
    /// Reads the NAL unit `nal`, header included, already unescaped.
    pub(crate) fn read(nal: &[u8]) -> Option<Self> {
        let mut bits = Bits::new(nal.get(2..)?);
        Some(Self {
            id: bits.ue(63)?,
            sps: bits.ue(15)?,
            dependent: bits.flag()?,
            output_flag: bits.flag()?,
            extra_bits: bits.take(3)?,
        })
    }
}

/// The parameter sets in force.
#[derive(Debug, Clone, Default)]
pub(crate) struct Sets {
    pub(crate) sps: Vec<Sps>,
    /// Those in the index.
    pub(crate) pps: Vec<Pps>,
    /// Those that came with pictures of the recording. They come before the
    /// ones in the index with the same number.
    taken: Vec<Pps>,
    /// Those that came with a picture after damage, which may be of another
    /// recording. They are tried last.
    doubtful: Vec<Pps>,
}

impl Sets {
    /// Takes over a set that came with a picture.
    pub(crate) fn take(&mut self, new: &Pps, doubtful: bool) {
        if doubtful && self.taken.contains(new) {
            return;
        }
        self.doubtful.retain(|old| old.id != new.id);
        if doubtful {
            self.doubtful.push(new.clone());
        } else {
            self.taken.retain(|old| old.id != new.id);
            self.taken.push(new.clone());
        }
    }

    /// Those that may be of another recording.
    pub(crate) fn doubtful(&self) -> &[Pps] {
        &self.doubtful
    }

    /// Goes back to those of an earlier time.
    pub(crate) fn doubt(&mut self, before: Vec<Pps>) {
        self.doubtful = before;
    }

    /// How many sets a slice may have to be compared with.
    pub(crate) fn count(&self) -> usize {
        let lists = [&self.pps, &self.taken, &self.doubtful];
        lists.iter().fold(0, |n, list| n.saturating_add(list.len()))
    }

    /// Reads the slice in `nal`, header included, already unescaped. `extra`
    /// holds picture parameter sets that came with the same picture, and
    /// stands above all others.
    pub(crate) fn slice(&self, nal: &[u8], extra: &[Pps]) -> Option<Picture> {
        self.slice_with(nal, extra, &self.sps)
    }

    /// The same with other sequence parameter sets.
    pub(crate) fn slice_with(&self, nal: &[u8], extra: &[Pps], sps: &[Sps]) -> Option<Picture> {
        let id = pps_id(nal)?;
        let read = |pps: &Pps| {
            let sps = sps.iter().find(|known| known.id == pps.sps)?;
            read_slice(nal, pps, sps)
        };
        if let Some(pps) = extra.iter().find(|known| known.id == id) {
            return read(pps);
        }
        let known = self.taken.iter().chain(&self.pps).chain(&self.doubtful);
        known.filter(|known| known.id == id).find_map(read)
    }
}

/// The picture parameter set that the slice segment in `nal` needs.
fn pps_id(nal: &[u8]) -> Option<u32> {
    let kind = u32::from(*nal.first()?) >> 1 & 0x3F;
    let mut bits = Bits::new(nal.get(2..)?);
    bits.skip(if (16..=23).contains(&kind) { 2 } else { 1 })?;
    bits.ue(63)
}

/// Reads the slice segment in `nal` up to the picture's place in the display
/// order.
fn read_slice(nal: &[u8], pps: &Pps, sps: &Sps) -> Option<Picture> {
    let kind = u32::from(*nal.first()?) >> 1 & 0x3F;
    let layer = nal.get(1)? & 7;
    let random_access = (16..=23).contains(&kind);
    let idr = matches!(kind, 19 | 20);
    let mut bits = Bits::new(nal.get(2..)?);
    let first = bits.flag()?;
    if random_access {
        bits.skip(1)?;
    }
    bits.ue(63)?;
    let (mut address, mut dependent) = (0, false);
    if !first {
        dependent = pps.dependent && bits.flag()?;
        let width = sps.blocks.saturating_sub(1).checked_ilog2();
        let width = width.map_or(0, |log| log.saturating_add(1));
        address = bits.take(width)?;
        if address == 0 || address >= sps.blocks {
            return None;
        }
    }
    let mut order = Order::Unknown;
    if !dependent {
        bits.skip(usize::try_from(pps.extra_bits).ok()?)?;
        // 0 is B, 1 is P, 2 is I.
        let slice = bits.ue(2)?;
        if random_access && slice != 2 {
            return None;
        }
        if pps.output_flag {
            bits.skip(1)?;
        }
        if sps.separate_planes {
            bits.skip(2)?;
        }
        order = Order::Low {
            value: if idr { 0 } else { bits.take(sps.order_bits)? },
            bits: sps.order_bits,
        };
    }
    bits.skip(1)?;
    // Pictures that others in the lowest layer build on: not a sub-layer
    // non-reference picture, and not a leading picture.
    let anchor = layer == 1 && !matches!(kind, 0 | 2 | 4 | 6..=9 | 10 | 12 | 14);
    Some(Picture {
        address,
        sync: random_access,
        restarts_before: idr || (16..=18).contains(&kind),
        restarts_after: false,
        order,
        frame_num: None,
        reference: anchor,
        field: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sets_from_after_damage_are_tried_last() {
        let sps = |id, order_bits| Sps {
            id,
            chroma: 1,
            separate_planes: false,
            depth: 0,
            order_bits,
            width: 640,
            height: 360,
            blocks: 60,
        };
        // The number of bits tells which sets were used.
        let pps = |sps| Pps {
            id: 0,
            sps,
            dependent: false,
            output_flag: false,
            extra_bits: 0,
        };
        let mut sets = Sets {
            sps: vec![sps(0, 4), sps(1, 5), sps(2, 6)],
            pps: vec![pps(0)],
            ..Sets::default()
        };
        // A P slice: the first one, its set and type, and then its number.
        let nal = [0x02, 1, 0b1101_0101, 0xFF, 0xFF];
        let used = |sets: &Sets, extra: &[Pps]| match sets.slice(&nal, extra)?.order {
            Order::Low { bits, .. } => Some(bits),
            _ => None,
        };
        assert_eq!(used(&sets, &[]), Some(4));
        sets.take(&pps(1), true);
        assert_eq!(used(&sets, &[]), Some(4));
        sets.take(&pps(1), false);
        assert_eq!(used(&sets, &[]), Some(5));
        sets.take(&pps(2), true);
        assert_eq!(used(&sets, &[]), Some(5));
        assert_eq!(used(&sets, &[pps(2)]), Some(6));
        sets.pps.clear();
        sets.taken.clear();
        assert_eq!(used(&sets, &[]), Some(6));
    }
}
