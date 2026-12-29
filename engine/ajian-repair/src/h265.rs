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
    pub(crate) pps: Vec<Pps>,
}

impl Sets {
    /// Reads the slice segment in `nal`, header included, already unescaped,
    /// up to the picture's place in the display order.
    pub(crate) fn slice(&self, nal: &[u8], extra: &[Pps]) -> Option<Picture> {
        let kind = u32::from(*nal.first()?) >> 1 & 0x3F;
        let layer = nal.get(1)? & 7;
        let random_access = (16..=23).contains(&kind);
        let idr = matches!(kind, 19 | 20);
        let mut bits = Bits::new(nal.get(2..)?);
        let first = bits.flag()?;
        if random_access {
            bits.skip(1)?;
        }
        let pps = bits.ue(63)?;
        let pps = extra
            .iter()
            .rev()
            .chain(self.pps.iter())
            .find(|known| known.id == pps)?;
        let sps = self.sps.iter().find(|known| known.id == pps.sps)?;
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
}
