//! Finding where AAC frames end.
//!
//! Inside an MP4, AAC frames follow each other without any marker, and their
//! sizes are only in the index. Without the index, the one way to know where
//! a frame ends is to read it: this module follows the syntax of an AAC-LC
//! `raw_data_block` (ISO/IEC 14496-3, 4.4.2.1) to its end without computing
//! any sound. The Huffman codes are complete, so they never fail by
//! themselves; what makes a wrong place fail are the reserved bits, the
//! limits on bands, and the channel elements, which are the same in every
//! frame of a recording.

use crate::bits::Bits;

/// The largest frame per channel: 6144 bits.
const MAX_CHANNEL_BYTES: usize = 768;

const LONG_96: &[u16] = &[
    0, 4, 8, 12, 16, 20, 24, 28, 32, 36, 40, 44, 48, 52, 56, 64, 72, 80, 88, 96, 108, 120, 132,
    144, 156, 172, 188, 212, 240, 276, 320, 384, 448, 512, 576, 640, 704, 768, 832, 896, 960, 1024,
];
const LONG_64: &[u16] = &[
    0, 4, 8, 12, 16, 20, 24, 28, 32, 36, 40, 44, 48, 52, 56, 64, 72, 80, 88, 100, 112, 124, 140,
    156, 172, 192, 216, 240, 268, 304, 344, 384, 424, 464, 504, 544, 584, 624, 664, 704, 744, 784,
    824, 864, 904, 944, 984, 1024,
];
const LONG_48: &[u16] = &[
    0, 4, 8, 12, 16, 20, 24, 28, 32, 36, 40, 48, 56, 64, 72, 80, 88, 96, 108, 120, 132, 144, 160,
    176, 196, 216, 240, 264, 292, 320, 352, 384, 416, 448, 480, 512, 544, 576, 608, 640, 672, 704,
    736, 768, 800, 832, 864, 896, 928, 1024,
];
const LONG_32: &[u16] = &[
    0, 4, 8, 12, 16, 20, 24, 28, 32, 36, 40, 48, 56, 64, 72, 80, 88, 96, 108, 120, 132, 144, 160,
    176, 196, 216, 240, 264, 292, 320, 352, 384, 416, 448, 480, 512, 544, 576, 608, 640, 672, 704,
    736, 768, 800, 832, 864, 896, 928, 960, 992, 1024,
];
const LONG_24: &[u16] = &[
    0, 4, 8, 12, 16, 20, 24, 28, 32, 36, 40, 44, 52, 60, 68, 76, 84, 92, 100, 108, 116, 124, 136,
    148, 160, 172, 188, 204, 220, 240, 260, 284, 308, 336, 364, 396, 432, 468, 508, 552, 600, 652,
    704, 768, 832, 896, 960, 1024,
];
const LONG_16: &[u16] = &[
    0, 8, 16, 24, 32, 40, 48, 56, 64, 72, 80, 88, 100, 112, 124, 136, 148, 160, 172, 184, 196, 212,
    228, 244, 260, 280, 300, 320, 344, 368, 396, 424, 456, 492, 532, 572, 616, 664, 716, 772, 832,
    896, 960, 1024,
];
const LONG_8: &[u16] = &[
    0, 12, 24, 36, 48, 60, 72, 84, 96, 108, 120, 132, 144, 156, 172, 188, 204, 220, 236, 252, 268,
    288, 308, 328, 348, 372, 396, 420, 448, 476, 508, 544, 580, 620, 664, 712, 764, 820, 880, 944,
    1024,
];
const SHORT_96: &[u16] = &[0, 4, 8, 12, 16, 20, 24, 32, 40, 48, 64, 92, 128];
const SHORT_48: &[u16] = &[0, 4, 8, 12, 16, 20, 28, 36, 44, 56, 68, 80, 96, 112, 128];
const SHORT_24: &[u16] = &[
    0, 4, 8, 12, 16, 20, 24, 28, 36, 44, 52, 64, 76, 92, 108, 128,
];
const SHORT_16: &[u16] = &[
    0, 4, 8, 12, 16, 20, 24, 28, 32, 40, 48, 60, 72, 88, 108, 128,
];
const SHORT_8: &[u16] = &[
    0, 4, 8, 12, 16, 20, 24, 28, 36, 44, 52, 60, 72, 88, 108, 128,
];

/// A Huffman code book, as far as lengths need it. All AAC books are
/// canonical, so the number of codes of each length describes them whole.
struct Book {
    /// How many codes have 1, 2, 3... bits.
    counts: &'static [u16],
    /// For each code in order, what follows it: the digit is the number of
    /// sign bits; `a` is one sign and one escape, `b` two signs and one
    /// escape, `c` two signs and two escapes. Empty for the books that hold
    /// the signs in the code.
    extra: &'static [u8],
}

/// The spectral books 1 to 11 (Tables 4.A.2 to 4.A.12).
const SPECTRAL: [Book; 11] = [
    Book {
        counts: &[1, 0, 0, 0, 8, 0, 24, 0, 24, 8, 16],
        extra: b"",
    },
    Book {
        counts: &[0, 0, 1, 1, 7, 24, 15, 19, 14],
        extra: b"",
    },
    Book {
        counts: &[1, 0, 0, 4, 2, 6, 3, 5, 15, 15, 8, 9, 3, 3, 5, 2],
        extra: b"01111222223234331122323233122122433432324433233322324334423333334444223343444323\
                 3",
    },
    Book {
        counts: &[0, 0, 0, 10, 6, 0, 9, 21, 8, 14, 11, 2],
        extra: b"43333120222212114444333333333333222222222222111144444433333333343334442222224333\
                 3",
    },
    Book {
        counts: &[1, 0, 0, 4, 4, 0, 4, 12, 12, 12, 18, 10, 4],
        extra: b"",
    },
    Book {
        counts: &[0, 0, 0, 9, 0, 16, 13, 8, 23, 8, 4],
        extra: b"",
    },
    Book {
        counts: &[1, 0, 2, 1, 0, 4, 5, 10, 14, 15, 8, 4],
        extra: b"0112221122211222222221122212122222222211222222222222112222222222",
    },
    Book {
        counts: &[0, 0, 1, 5, 7, 10, 14, 15, 8, 4],
        extra: b"2212120112222222221122222222221212222222121222222222221212222112",
    },
    Book {
        counts: &[1, 0, 2, 1, 0, 4, 3, 8, 11, 20, 31, 38, 32, 14, 4],
        extra: b"01122211222112222222211222222212122222222122222222122212222122221122222222222221\
                 22212222222222222222222212212222222122222222222222212212222122222222222222222222\
                 222222222",
    },
    Book {
        counts: &[0, 0, 0, 3, 8, 14, 17, 25, 31, 41, 22, 8],
        extra: b"22221122222112222022112222222222221212222222222221212222222222222222221222221222\
                 22222222222222121222222212222221222222222222222221212122222222222222212122212221\
                 222222122",
    },
    Book {
        counts: &[0, 0, 0, 2, 6, 7, 16, 59, 55, 95, 43, 6],
        extra: b"02c11222222121222222211222222222222222bbbbb2b121b2bbbb22222bb22bbb22b2bbb2b22bb2\
                 221bb222212bb22b2b2222222b221222222122222222222222122222222222a222222a2122222222\
                 22222222222222222222221222222222222222222122222222222222222222222222211222222222\
                 2222222222222222212212122212222211222212212112112",
    },
];

/// The scale factor book (Table 4.A.1).
const SCALE: Book = Book {
    counts: &[1, 0, 1, 3, 2, 4, 3, 5, 4, 6, 6, 6, 5, 8, 4, 7, 3, 7, 46],
    extra: b"",
};

impl Book {
    /// Reads one code and returns its place in the book.
    fn read(&self, bits: &mut Bits<'_>) -> Option<u32> {
        let (mut code, mut first, mut index) = (0u32, 0u32, 0u32);
        for &count in self.counts {
            let count = u32::from(count);
            code |= bits.bit()?;
            let place = code.checked_sub(first)?;
            if place < count {
                return index.checked_add(place);
            }
            index = index.checked_add(count)?;
            first = first.checked_add(count)? << 1;
            code <<= 1;
        }
        None
    }

    /// Reads one code of a spectral book with its signs and escapes.
    fn read_spectral(&self, bits: &mut Bits<'_>) -> Option<()> {
        let index = usize::try_from(self.read(bits)?).ok()?;
        let (signs, escapes) = match self.extra.get(index) {
            None => (0, 0),
            Some(b'a') => (1, 1),
            Some(b'b') => (2, 1),
            Some(b'c') => (2, 2),
            Some(digit) => (usize::from(digit & 7), 0),
        };
        bits.skip(signs)?;
        for _ in 0..escapes {
            let mut ones = 0usize;
            while bits.flag()? {
                ones = ones.checked_add(1).filter(|&n| n <= 8)?;
            }
            bits.skip(ones.checked_add(4)?)?;
        }
        Some(())
    }
}

/// The windows of a frame.
struct Windows {
    /// How many windows each group has. One group for a long window.
    groups: Vec<usize>,
    /// The highest band in use, per group.
    max_sfb: usize,
    short: bool,
}

/// What a recording's AAC frames look like, from its configuration.
#[derive(Debug, Clone)]
pub(crate) struct Aac {
    long: &'static [u16],
    short: &'static [u16],
    channels: usize,
}

/// One AAC frame.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Frame {
    pub(crate) len: usize,
    /// The channel elements in it, as (type, tag) pairs.
    pub(crate) shape: Vec<(u32, u32)>,
}

impl Aac {
    /// Reads an `AudioSpecificConfig`. `None` for anything but AAC-LC with
    /// 1024 samples a frame, alone or as the core of HE-AAC.
    pub(crate) fn new(config: &[u8]) -> Option<Self> {
        let mut bits = Bits::new(config);
        let mut object = bits.take(5)?;
        let rate = bits.take(4)?;
        let channels = bits.take(4)?;
        if object == 5 || object == 29 {
            if bits.take(4)? == 15 {
                bits.skip(24)?;
            }
            object = bits.take(5)?;
        }
        let short_frames = bits.flag()?;
        if object != 2 || short_frames {
            return None;
        }
        let (long, short) = match rate {
            0 | 1 => (LONG_96, SHORT_96),
            2 => (LONG_64, SHORT_96),
            3 | 4 => (LONG_48, SHORT_48),
            5 => (LONG_32, SHORT_48),
            6 | 7 => (LONG_24, SHORT_24),
            8..=10 => (LONG_16, SHORT_16),
            11 | 12 => (LONG_8, SHORT_8),
            _ => return None,
        };
        let channels = match channels {
            1..=6 => usize::try_from(channels).ok()?,
            7 => 8,
            _ => return None,
        };
        Some(Self {
            long,
            short,
            channels,
        })
    }

    /// The most bytes a frame can have.
    pub(crate) fn max_len(&self) -> usize {
        self.channels.saturating_mul(MAX_CHANNEL_BYTES)
    }

    /// The frame that starts at the start of `data`, when there is one, and
    /// how many bytes were read to know.
    pub(crate) fn frame(&self, data: &[u8]) -> (Option<Frame>, usize) {
        let data = data.get(..self.max_len()).unwrap_or(data);
        let mut bits = Bits::new(data);
        let frame = self.read(&mut bits);
        (frame, bits.bytes())
    }

    /// `raw_data_block`.
    fn read(&self, bits: &mut Bits<'_>) -> Option<Frame> {
        let mut shape = Vec::new();
        loop {
            let id = bits.take(3)?;
            match id {
                // One channel, or the low frequency channel.
                0 | 3 => {
                    shape.push((id, bits.take(4)?));
                    self.channel(bits, None)?;
                }
                // Two channels.
                1 => {
                    shape.push((id, bits.take(4)?));
                    let common = if bits.flag()? {
                        let windows = self.windows(bits)?;
                        match bits.take(2)? {
                            1 => {
                                bits.skip(windows.groups.len().checked_mul(windows.max_sfb)?)?;
                            }
                            3 => return None,
                            _ => {}
                        }
                        Some(windows)
                    } else {
                        None
                    };
                    self.channel(bits, common.as_ref())?;
                    self.channel(bits, common.as_ref())?;
                }
                // Data the decoder ignores.
                4 => {
                    bits.skip(4)?;
                    let align = bits.flag()?;
                    let mut count = bits.take(8)?;
                    if count == 255 {
                        count = count.checked_add(bits.take(8)?)?;
                    }
                    if align {
                        bits.align();
                    }
                    bits.skip(usize::try_from(count).ok()?.checked_mul(8)?)?;
                }
                // Filling, also used for the HE-AAC extension.
                6 => {
                    let mut count = bits.take(4)?;
                    if count == 15 {
                        count = count.checked_add(bits.take(8)?)?.checked_sub(1)?;
                    }
                    bits.skip(usize::try_from(count).ok()?.checked_mul(8)?)?;
                }
                7 => break,
                // Coupling channels and program configurations inside a
                // frame: no camera writes them.
                _ => return None,
            }
            if shape.len() > self.channels {
                return None;
            }
        }
        (!shape.is_empty()).then(|| Frame {
            len: bits.bytes(),
            shape,
        })
    }

    /// `ics_info`.
    fn windows(&self, bits: &mut Bits<'_>) -> Option<Windows> {
        if bits.flag()? {
            return None;
        }
        let sequence = bits.take(2)?;
        bits.skip(1)?;
        let short = sequence == 2;
        let max_sfb = usize::try_from(bits.take(if short { 4 } else { 6 })?).ok()?;
        let mut groups = vec![1usize];
        if short {
            for _ in 0..7 {
                if bits.flag()? {
                    let last = groups.last_mut()?;
                    *last = last.checked_add(1)?;
                } else {
                    groups.push(1);
                }
            }
        } else if bits.flag()? {
            // Prediction is not part of AAC-LC.
            return None;
        }
        let bands = if short { self.short } else { self.long };
        (max_sfb < bands.len()).then_some(Windows {
            groups,
            max_sfb,
            short,
        })
    }

    /// `individual_channel_stream`.
    fn channel(&self, bits: &mut Bits<'_>, common: Option<&Windows>) -> Option<()> {
        bits.skip(8)?;
        let own;
        let windows = match common {
            Some(windows) => windows,
            None => {
                own = self.windows(bits)?;
                &own
            }
        };
        let bands = if windows.short { self.short } else { self.long };

        // section_data: (book, number of lines, number of bands).
        let (len_bits, len_escape) = if windows.short { (3, 7) } else { (5, 31) };
        let mut sections: Vec<(u32, usize, usize)> = Vec::new();
        for &group in &windows.groups {
            let mut band = 0usize;
            while band < windows.max_sfb {
                let book = bits.take(4)?;
                if book == 12 {
                    return None;
                }
                let mut end = band;
                loop {
                    let step = bits.take(len_bits)?;
                    end = end.checked_add(usize::try_from(step).ok()?)?;
                    if step != len_escape {
                        break;
                    }
                }
                if end > windows.max_sfb || end == band {
                    return None;
                }
                let lines = bands.get(end)?.checked_sub(*bands.get(band)?)?;
                sections.push((
                    book,
                    usize::from(lines).checked_mul(group)?,
                    end.checked_sub(band)?,
                ));
                band = end;
            }
        }

        // scale_factor_data.
        let mut noise = false;
        for &(book, _, bands) in &sections {
            if book == 0 {
                continue;
            }
            for _ in 0..bands {
                if book == 13 && !noise {
                    noise = true;
                    bits.skip(9)?;
                } else {
                    SCALE.read(bits)?;
                }
            }
        }

        // pulse_data.
        if bits.flag()? {
            if windows.short {
                return None;
            }
            let pulses = usize::try_from(bits.take(2)?).ok()?.checked_add(1)?;
            bits.skip(pulses.checked_mul(9)?.checked_add(6)?)?;
        }
        // tns_data.
        if bits.flag()? {
            let (count, filter, length, order) = if windows.short {
                (8, 1, 4, 3)
            } else {
                (1, 2, 6, 5)
            };
            for _ in 0..count {
                let filters = bits.take(filter)?;
                if filters == 0 {
                    continue;
                }
                let resolution = bits.take(1)?;
                for _ in 0..filters {
                    bits.take(length)?;
                    let order = bits.take(order)?;
                    if order == 0 {
                        continue;
                    }
                    bits.skip(1)?;
                    let width = resolution.checked_add(3)?.checked_sub(bits.take(1)?)?;
                    bits.skip(usize::try_from(order.checked_mul(width)?).ok()?)?;
                }
            }
        }
        // Gain control is not part of AAC-LC.
        if bits.flag()? {
            return None;
        }

        // spectral_data.
        for &(book, lines, _) in &sections {
            let Some(table) = usize::try_from(book)
                .ok()
                .and_then(|book| SPECTRAL.get(book.checked_sub(1)?))
            else {
                continue;
            };
            let codes = if book <= 4 { lines >> 2 } else { lines >> 1 };
            for _ in 0..codes {
                table.read_spectral(bits)?;
            }
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_books_are_complete() {
        for book in SPECTRAL.iter().chain([&SCALE]) {
            let mut left = 1i64;
            let mut codes = 0usize;
            for &count in book.counts {
                left = left * 2 - i64::from(count);
                assert!(left >= 0);
                codes += usize::from(count);
            }
            assert_eq!(left, 0);
            assert!(book.extra.is_empty() || book.extra.len() == codes);
        }
    }

    #[test]
    fn the_configuration_must_be_aac_lc() {
        // AAC-LC, 48 kHz, two channels.
        assert_eq!(Aac::new(&[0x11, 0x90]).unwrap().channels, 2);
        // AAC Main.
        assert!(Aac::new(&[0x09, 0x90]).is_none());
        assert!(Aac::new(&[]).is_none());
        // HE-AAC over a 24 kHz AAC-LC core.
        assert!(Aac::new(&[0x2B, 0x11, 0x88, 0x00]).is_some());
    }

    #[test]
    fn real_frames_end_where_the_encoder_ended_them() {
        // Sweeps, clicks and noise made with `aevalsrc`, encoded by the
        // encoders of FFmpeg and Apple at 32 to 192 kbit/s, 44.1 and 48 kHz.
        let frames = include_bytes!("../tests/made/frames.aac");
        let sizes = [
            309, 343, 448, 449, 443, 445, 525, 152, 93, 95, 86, 72, 328, 346, 340, 297,
        ];
        let aac = Aac::new(&[0x11, 0x90]).unwrap();
        let mut at = 0;
        for size in sizes {
            let frame = aac.frame(&frames[at..]).0.unwrap();
            assert_eq!((frame.len, frame.shape), (size, vec![(1, 0)]));
            assert_eq!(aac.frame(&frames[at..at + size - 1]).0, None);
            at += size;
        }
        assert_eq!(at, frames.len());
    }

    #[test]
    fn nothing_and_noise_are_not_frames() {
        let aac = Aac::new(&[0x11, 0x90]).unwrap();
        assert_eq!(aac.frame(&[]).0, None);
        assert_eq!(aac.frame(&[0; 4096]).0, None);
        assert_eq!(aac.frame(&[0xFF; 4096]).0, None);
    }
}
