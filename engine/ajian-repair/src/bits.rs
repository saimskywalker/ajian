//! Reading bits, as H.264, H.265 and AAC pack them.

/// Reads bits from the most significant end. Every read past the end is
/// `None`.
pub(crate) struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Bits<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub(crate) fn bit(&mut self) -> Option<u32> {
        let byte = *self.data.get(self.pos >> 3)?;
        let shift = !self.pos & 7;
        self.pos = self.pos.checked_add(1)?;
        Some(u32::from(byte).wrapping_shr(u32::try_from(shift).ok()?) & 1)
    }

    pub(crate) fn flag(&mut self) -> Option<bool> {
        self.bit().map(|bit| bit == 1)
    }

    /// The next `n` bits as a number. `n` is at most 32.
    pub(crate) fn take(&mut self, n: u32) -> Option<u32> {
        let mut value = 0u32;
        for _ in 0..n {
            value = value << 1 | self.bit()?;
        }
        Some(value)
    }

    pub(crate) fn skip(&mut self, n: usize) -> Option<()> {
        let to = self.pos.checked_add(n)?;
        (to <= self.data.len().checked_mul(8)?).then(|| self.pos = to)
    }

    pub(crate) fn align(&mut self) {
        self.pos = self.pos.saturating_add(7) & !7;
    }

    pub(crate) fn aligned(&self) -> bool {
        self.pos & 7 == 0
    }

    /// How many bytes have been read, the last one perhaps in part.
    pub(crate) fn bytes(&self) -> usize {
        self.pos.saturating_add(7) >> 3
    }

    /// An unsigned Exp-Golomb number, `ue(v)`, that may be at most `max`.
    pub(crate) fn ue(&mut self, max: u32) -> Option<u32> {
        let mut zeros = 0u32;
        while self.bit()? == 0 {
            zeros = zeros.checked_add(1).filter(|&z| z < 32)?;
        }
        let rest = self.take(zeros)?;
        let base = 1u32.checked_shl(zeros)?.checked_sub(1)?;
        base.checked_add(rest).filter(|&value| value <= max)
    }

    /// A signed Exp-Golomb number, `se(v)`.
    pub(crate) fn se(&mut self) -> Option<i32> {
        let value = self.ue(u32::MAX)?;
        let half = i32::try_from(value.div_ceil(2)).ok()?;
        if value & 1 == 1 {
            Some(half)
        } else {
            half.checked_neg()
        }
    }
}

/// The start of a NAL unit without its emulation prevention bytes: at most
/// `max` bytes of it.
pub(crate) fn unescape(nal: &[u8], max: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal.len().min(max));
    let mut zeros = 0u32;
    for &byte in nal.iter().take(max) {
        if zeros >= 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        zeros = if byte == 0 {
            zeros.saturating_add(1)
        } else {
            0
        };
        out.push(byte);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exp_golomb() {
        // 1 | 010 | 011 | 00100 | 00101
        let mut bits = Bits::new(&[0b1010_0110, 0b0100_0010, 0b1000_0000]);
        assert_eq!(bits.ue(9), Some(0));
        assert_eq!(bits.ue(9), Some(1));
        assert_eq!(bits.se(), Some(-1));
        assert_eq!(bits.ue(9), Some(3));
        assert_eq!(bits.ue(3), None);
        assert_eq!(Bits::new(&[0; 9]).ue(u32::MAX), None);
    }

    #[test]
    fn reads_stop_at_the_end() {
        let mut bits = Bits::new(&[0xFF]);
        assert_eq!(bits.take(5), Some(31));
        assert_eq!(bits.skip(4), None);
        assert_eq!(bits.bytes(), 1);
        assert_eq!(bits.take(4), None);
    }

    #[test]
    fn emulation_prevention_is_removed() {
        assert_eq!(unescape(&[1, 0, 0, 3, 0, 0, 3, 1], 99), [1, 0, 0, 0, 0, 1]);
        assert_eq!(unescape(&[1, 2, 3, 4], 2), [1, 2]);
    }
}
