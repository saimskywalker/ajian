//! H.264 parameter sets and slice headers (ITU-T H.264, 7.3).
//!
//! A slice header is read to its end. Every field has a range, and with
//! CABAC the header is followed by one bits up to the next byte, so a header
//! read with the wrong parameter sets rarely comes out sound.

use crate::bits::Bits;
use crate::nal::{Order, Picture};

/// What a sequence parameter set says, as far as repair needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sps {
    pub(crate) id: u32,
    pub(crate) profile: u32,
    pub(crate) chroma: u32,
    separate_planes: bool,
    pub(crate) depth: u32,
    frame_num_bits: u32,
    order_type: u32,
    order_bits: u32,
    order_delta_zero: bool,
    frames_only: bool,
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// Macroblocks in a frame.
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
        let mut bits = Bits::new(nal.get(1..)?);
        let profile = bits.take(8)?;
        bits.skip(16)?;
        let id = bits.ue(31)?;
        let (mut chroma, mut separate_planes, mut depth) = (1, false, 0);
        if matches!(
            profile,
            100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
        ) {
            chroma = bits.ue(3)?;
            if chroma == 3 {
                separate_planes = bits.flag()?;
            }
            depth = bits.ue(6)?;
            bits.ue(6)?;
            bits.skip(1)?;
            if bits.flag()? {
                for list in 0..if chroma == 3 { 12 } else { 8 } {
                    if bits.flag()? {
                        skip_scaling_list(&mut bits, if list < 6 { 16 } else { 64 })?;
                    }
                }
            }
        }
        let frame_num_bits = bits.ue(12)?.checked_add(4)?;
        let order_type = bits.ue(2)?;
        let (mut order_bits, mut order_delta_zero) = (0, false);
        if order_type == 0 {
            order_bits = bits.ue(12)?.checked_add(4)?;
        } else if order_type == 1 {
            order_delta_zero = bits.flag()?;
            bits.se()?;
            bits.se()?;
            for _ in 0..bits.ue(255)? {
                bits.se()?;
            }
        }
        bits.ue(16)?;
        bits.skip(1)?;
        let across = bits.ue(1023)?.checked_add(1)?;
        let units = bits.ue(1023)?.checked_add(1)?;
        let frames_only = bits.flag()?;
        let down = if frames_only {
            units
        } else {
            bits.skip(1)?;
            units.checked_mul(2)?
        };
        bits.skip(1)?;
        let (mut width, mut height) = (across.checked_mul(16)?, down.checked_mul(16)?);
        if bits.flag()? {
            let x = if matches!(chroma, 1 | 2) { 2 } else { 1 };
            let y = if chroma == 1 { 2u32 } else { 1 };
            let y = if frames_only { y } else { y.checked_mul(2)? };
            let mut cut = || bits.ue(16384)?.checked_add(bits.ue(16384)?);
            width = width.checked_sub(cut()?.checked_mul(x)?)?;
            height = height.checked_sub(cut()?.checked_mul(y)?)?;
        }
        Some(Self {
            id,
            profile,
            chroma,
            separate_planes,
            depth,
            frame_num_bits,
            order_type,
            order_bits,
            order_delta_zero,
            frames_only,
            width,
            height,
            blocks: across.checked_mul(down)?,
        })
    }

    /// Whether the display order of pictures can be read from slices.
    pub(crate) fn order_known(&self) -> bool {
        self.order_type != 1
    }
}

fn skip_scaling_list(bits: &mut Bits<'_>, size: u32) -> Option<()> {
    let (mut last, mut next) = (8i32, 8i32);
    for _ in 0..size {
        if next != 0 {
            next = last.checked_add(bits.se()?)?.rem_euclid(256);
        }
        if next != 0 {
            last = next;
        }
    }
    Some(())
}

/// What a picture parameter set says, as far as repair needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pps {
    pub(crate) id: u32,
    sps: u32,
    cabac: bool,
    order_in_slice: bool,
    refs: [u32; 2],
    weighted: bool,
    weighted_b: u32,
    qp: i32,
    deblocking: bool,
    redundant: bool,
}

impl Pps {
    /// Reads the NAL unit `nal`, header included, already unescaped.
    pub(crate) fn read(nal: &[u8]) -> Option<Self> {
        let mut bits = Bits::new(nal.get(1..)?);
        let id = bits.ue(255)?;
        let sps = bits.ue(31)?;
        let cabac = bits.flag()?;
        let order_in_slice = bits.flag()?;
        // Slice groups: not in any profile a camera uses.
        bits.ue(0)?;
        let refs = [bits.ue(31)?.checked_add(1)?, bits.ue(31)?.checked_add(1)?];
        let weighted = bits.flag()?;
        let weighted_b = bits.take(2)?;
        let qp = bits.se()?.checked_add(26)?;
        bits.se()?;
        bits.se()?;
        let deblocking = bits.flag()?;
        bits.skip(1)?;
        let redundant = bits.flag()?;
        Some(Self {
            id,
            sps,
            cabac,
            order_in_slice,
            refs,
            weighted,
            weighted_b,
            qp,
            deblocking,
            redundant,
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

/// The picture parameter set that the slice in `nal` needs.
fn pps_id(nal: &[u8]) -> Option<u32> {
    let mut bits = Bits::new(nal.get(1..)?);
    bits.ue(u32::MAX)?;
    bits.ue(9)?;
    bits.ue(255)
}

/// Reads the slice in `nal` to the end of its header.
fn read_slice(nal: &[u8], pps: &Pps, sps: &Sps) -> Option<Picture> {
    let header = u32::from(*nal.first()?);
    let idr = header & 0x1F == 5;
    let reference = header >> 5 & 3 != 0;
    let mut bits = Bits::new(nal.get(1..)?);
    let address = bits.ue(u32::MAX)?;
    let kind = bits.ue(9)?.checked_rem(5)?;
    bits.ue(255)?;
    // 0 is P, 1 is B, 2 is I; the switching slices are streaming only.
    if address >= sps.blocks || kind > 2 || (idr && (kind != 2 || !reference)) {
        return None;
    }
    if sps.separate_planes {
        bits.skip(2)?;
    }
    let frame_num = bits.take(sps.frame_num_bits)?;
    let mut field = None;
    if !sps.frames_only && bits.flag()? {
        field = Some(bits.flag()?);
    }
    if idr {
        bits.ue(65535)?;
        if frame_num != 0 {
            return None;
        }
    }
    let mut order = Order::Unknown;
    match sps.order_type {
        0 => {
            order = Order::Low {
                value: bits.take(sps.order_bits)?,
                bits: sps.order_bits,
            };
            if pps.order_in_slice && field.is_none() {
                bits.se()?;
            }
        }
        1 if !sps.order_delta_zero => {
            bits.se()?;
            if pps.order_in_slice && field.is_none() {
                bits.se()?;
            }
        }
        2 => order = Order::AsStored,
        _ => {}
    }
    if pps.redundant {
        bits.ue(127)?;
    }
    if kind == 1 {
        bits.skip(1)?;
    }
    let mut refs = pps.refs;
    if kind != 2 && bits.flag()? {
        for list in refs.iter_mut().take(if kind == 1 { 2 } else { 1 }) {
            *list = bits.ue(31)?.checked_add(1)?;
        }
    }
    let lists = match kind {
        0 => refs.get(..1)?,
        1 => &refs,
        _ => &[],
    };
    for _ in lists {
        if bits.flag()? {
            let mut left = 66u32;
            while bits.ue(3)? != 3 {
                bits.ue(u32::MAX)?;
                left = left.checked_sub(1)?;
            }
        }
    }
    if (pps.weighted && kind == 0) || (pps.weighted_b == 1 && kind == 1) {
        let color = sps.chroma != 0 && !sps.separate_planes;
        bits.ue(7)?;
        if color {
            bits.ue(7)?;
        }
        for &count in lists {
            for _ in 0..count {
                for values in if color { &[2, 4][..] } else { &[2] } {
                    if bits.flag()? {
                        for _ in 0..*values {
                            bits.se().filter(|v| (-128..=127).contains(v))?;
                        }
                    }
                }
            }
        }
    }
    let mut restarts = false;
    if reference {
        if idr {
            bits.skip(2)?;
        } else if bits.flag()? {
            let mut left = 66u32;
            loop {
                match bits.ue(6)? {
                    0 => break,
                    3 => {
                        bits.ue(65535)?;
                        bits.ue(65535)?;
                    }
                    5 => restarts = true,
                    _ => {
                        bits.ue(65535)?;
                    }
                }
                left = left.checked_sub(1)?;
            }
        }
    }
    if pps.cabac && kind != 2 {
        bits.ue(2)?;
    }
    let qp = pps.qp.checked_add(bits.se()?)?;
    let lowest = i32::try_from(sps.depth).ok()?.checked_mul(-6)?;
    if !(lowest..=51).contains(&qp) {
        return None;
    }
    if pps.deblocking && bits.ue(2)? != 1 {
        for _ in 0..2 {
            bits.se().filter(|v| (-6..=6).contains(v))?;
        }
    }
    if pps.cabac {
        while !bits.aligned() {
            if !bits.flag()? {
                return None;
            }
        }
    }
    // The slice must hold something.
    bits.skip(1)?;
    Some(Picture {
        address,
        sync: idr,
        restarts_before: idr,
        restarts_after: restarts,
        order,
        frame_num: Some((frame_num, sps.frame_num_bits)),
        reference,
        field,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sets_from_after_damage_are_tried_last() {
        let sps = |id, frame_num_bits| Sps {
            id,
            profile: 66,
            chroma: 1,
            separate_planes: false,
            depth: 0,
            frame_num_bits,
            order_type: 2,
            order_bits: 0,
            order_delta_zero: false,
            frames_only: true,
            width: 640,
            height: 368,
            blocks: 920,
        };
        // The number of bits tells which sets were used.
        let pps = |sps| Pps {
            id: 0,
            sps,
            cabac: false,
            order_in_slice: false,
            refs: [1, 1],
            weighted: false,
            weighted_b: 0,
            qp: 26,
            deblocking: false,
            redundant: false,
        };
        let mut sets = Sets {
            sps: vec![sps(0, 4), sps(1, 5), sps(2, 6)],
            pps: vec![pps(0)],
            ..Sets::default()
        };
        // An I slice: its place, type and set, and then bits that make sense
        // with a picture number of any of these lengths.
        let nal = [0x41, 0b1011_1000, 0b0000_1111, 0xFF, 0xFF];
        let used = |sets: &Sets, extra: &[Pps]| {
            let picture = sets.slice(&nal, extra);
            picture.and_then(|picture| Some(picture.frame_num?.1))
        };
        assert_eq!(used(&sets, &[]), Some(4));
        sets.take(&pps(1), true);
        assert_eq!(used(&sets, &[]), Some(4));
        sets.take(&pps(1), false);
        assert_eq!(used(&sets, &[]), Some(5));
        sets.take(&pps(2), true);
        assert_eq!(used(&sets, &[]), Some(5));
        // What came with the picture itself stands above all.
        assert_eq!(used(&sets, &[pps(2)]), Some(6));
        // Where the usual ones do not help, the others do.
        sets.pps.clear();
        sets.taken.clear();
        assert_eq!(used(&sets, &[]), Some(6));
    }
}
