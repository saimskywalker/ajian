//! Recordings made from nothing: H.264 and H.265 frames with real headers
//! and noise for pictures, AAC frames with silence, uncompressed sound, and
//! the boxes around them.

#![allow(dead_code, unreachable_pub)]

/// Writes bits as the codecs pack them.
#[derive(Default)]
pub struct Bits {
    bits: Vec<bool>,
}

impl Bits {
    pub fn u(&mut self, n: u32, value: u32) -> &mut Self {
        for i in (0..n).rev() {
            self.bits.push(value >> i & 1 == 1);
        }
        self
    }

    pub fn ue(&mut self, value: u32) -> &mut Self {
        let len = (value + 1).ilog2();
        self.u(len, 0).u(len + 1, value + 1)
    }

    pub fn se(&mut self, value: i32) -> &mut Self {
        self.ue(if value > 0 {
            value as u32 * 2 - 1
        } else {
            value.unsigned_abs() * 2
        })
    }

    pub fn align(&mut self, with: bool) -> &mut Self {
        while !self.bits.len().is_multiple_of(8) {
            self.bits.push(with);
        }
        self
    }

    pub fn bytes(&self) -> Vec<u8> {
        self.bits
            .chunks(8)
            .map(|c| (0..8).fold(0, |b, i| b << 1 | u8::from(c.get(i) == Some(&true))))
            .collect()
    }
}

pub fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect()
}

/// A NAL unit after its length, with emulation prevention bytes.
fn nal(header: &[u8], body: &[u8]) -> Vec<u8> {
    let mut out = header.to_vec();
    let mut zeros = 0;
    for &byte in body {
        if zeros == 2 && byte <= 3 {
            out.push(3);
            zeros = 0;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        out.push(byte);
    }
    [&(out.len() as u32).to_be_bytes()[..], &out].concat()
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Codec {
    Avc,
    Hevc,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Audio {
    None,
    Aac,
    Pcm,
    /// A codec whose frames cannot be found.
    Opus,
}

#[derive(Clone)]
pub struct Spec {
    pub codec: Codec,
    pub audio: Audio,
    pub width: u32,
    pub height: u32,
    pub frames: usize,
    /// Every second frame is a B-frame, stored after the frame it needs.
    pub b_frames: bool,
    pub slices: u32,
    /// Parameter sets before every keyframe.
    pub sets_inside: bool,
    pub frame_num_bits: u32,
    /// Bytes of a third, unknown track after every video chunk.
    pub other: usize,
    pub seed: u64,
}

pub const SPEC: Spec = Spec {
    codec: Codec::Avc,
    audio: Audio::Aac,
    width: 1920,
    height: 1088,
    frames: 60,
    b_frames: false,
    slices: 1,
    sets_inside: false,
    frame_num_bits: 4,
    other: 0,
    seed: 1,
};

const TICKS: u32 = 1000;
const TIMESCALE: u32 = 30_000;
const AAC_PER_CHUNK: usize = 3;
const PCM_PER_CHUNK: usize = 1600;
/// Frames in a video chunk.
pub const PER_CHUNK: usize = 2;

fn avc_sps(spec: &Spec) -> Vec<u8> {
    let mut b = Bits::default();
    b.u(8, 77)
        .u(8, 0)
        .u(8, 40)
        .ue(0)
        .ue(spec.frame_num_bits - 4);
    b.ue(0).ue(2).ue(1).u(1, 0);
    b.ue(spec.width / 16 - 1).ue(spec.height / 16 - 1);
    b.u(1, 1).u(1, 1).u(1, 0).u(1, 0).u(1, 1).align(false);
    nal(&[0x67], &b.bytes())
}

fn avc_pps() -> Vec<u8> {
    let mut b = Bits::default();
    b.ue(0)
        .ue(0)
        .u(1, 1)
        .u(1, 0)
        .ue(0)
        .ue(0)
        .ue(0)
        .u(1, 0)
        .u(2, 0);
    b.se(0)
        .se(0)
        .se(0)
        .u(1, 1)
        .u(1, 0)
        .u(1, 0)
        .u(1, 1)
        .align(false);
    nal(&[0x68], &b.bytes())
}

fn hevc_sps(spec: &Spec) -> Vec<u8> {
    let mut b = Bits::default();
    b.u(4, 0).u(3, 0).u(1, 1);
    b.u(8, 1)
        .u(32, 0x6000_0000)
        .u(32, 0x9000_0000)
        .u(16, 0)
        .u(8, 120);
    b.ue(0)
        .ue(1)
        .ue(spec.width)
        .ue(spec.height)
        .u(1, 0)
        .ue(0)
        .ue(0);
    b.ue(4).u(1, 1).ue(4).ue(2).ue(0).ue(0).ue(3).ue(0).ue(3);
    b.u(8, 0x55).align(true);
    nal(&[0x42, 1], &b.bytes())
}

fn hevc_pps() -> Vec<u8> {
    let mut b = Bits::default();
    b.ue(0).ue(0).u(1, 0).u(1, 0).u(3, 0).u(8, 0x55).align(true);
    nal(&[0x44, 1], &b.bytes())
}

/// One video frame: `number` in the order stored, `shown` in the order
/// shown within its group.
fn frame(
    spec: &Spec,
    number: usize,
    key: bool,
    b_frame: bool,
    frame_num: u32,
    shown: u32,
) -> Vec<u8> {
    let mut out = Vec::new();
    let len = if key { 9000 } else { 1500 } + number * 7 % 400;
    for slice in 0..spec.slices {
        let picture = noise(
            len,
            spec.seed << 32 | (number as u64) << 8 | u64::from(slice),
        );
        let mut b = Bits::default();
        let header = match spec.codec {
            Codec::Avc => {
                let blocks = (spec.width / 16) * (spec.height / 16);
                b.ue(blocks / spec.slices * slice);
                b.ue(if key { 7 } else { 5 + u32::from(b_frame) }).ue(0);
                b.u(spec.frame_num_bits, frame_num % (1 << spec.frame_num_bits));
                if key {
                    b.ue(0);
                }
                b.u(6, shown * 2 % 64);
                if b_frame {
                    b.u(1, 1);
                }
                if !key {
                    b.u(1, 0).u(1, 0);
                }
                if b_frame {
                    b.u(1, 0);
                }
                if key {
                    b.u(2, 0);
                } else if !b_frame {
                    b.u(1, 0);
                }
                if !key {
                    b.ue(0);
                }
                b.se(3).ue(0).se(0).se(0).align(true);
                vec![if key {
                    0x65
                } else if b_frame {
                    0x01
                } else {
                    0x41
                }]
            }
            Codec::Hevc => {
                b.u(1, u32::from(slice == 0));
                if key {
                    b.u(1, 0);
                }
                b.ue(0);
                if slice > 0 {
                    let blocks = spec.width.div_ceil(64) * spec.height.div_ceil(64);
                    b.u((blocks - 1).ilog2() + 1, blocks / spec.slices * slice);
                }
                b.ue(if key { 2 } else { u32::from(!b_frame) });
                if !key {
                    b.u(8, shown % 256);
                }
                b.u(1, 1).align(false);
                vec![
                    if key {
                        19 << 1
                    } else if b_frame {
                        0
                    } else {
                        1 << 1
                    },
                    1,
                ]
            }
        };
        let body = [&b.bytes()[..], &picture, &[0x80]].concat();
        out.extend(nal(&header, &body));
    }
    out
}

/// An AAC frame of two channels without sound: `fill` bytes of padding make
/// frames of different sizes.
pub fn aac_frame(fill: u32, seed: u64) -> Vec<u8> {
    let mut b = Bits::default();
    b.u(3, 1).u(4, 0).u(1, 1);
    b.u(1, 0).u(2, 0).u(1, 0).u(6, 0).u(1, 0).u(2, 0);
    for _ in 0..2 {
        b.u(8, 100).u(3, 0);
    }
    b.u(3, 6).u(4, 15).u(8, fill - 14);
    for byte in noise(fill as usize, seed) {
        b.u(8, u32::from(byte));
    }
    b.u(3, 7).align(false);
    b.bytes()
}

pub fn bx(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    [&(body.len() as u32 + 8).to_be_bytes()[..], kind, body].concat()
}

pub fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_be_bytes()).collect()
}

/// A recording and where everything in it is.
#[derive(Clone)]
pub struct Made {
    pub data: Vec<u8>,
    /// The whole `moov` box.
    pub moov: Vec<u8>,
    /// Where the media starts and ends.
    pub media: (usize, usize),
    pub video: Vec<(usize, usize)>,
    pub sound: Vec<(usize, usize)>,
    /// How much later than decoded each frame is shown, in frames.
    pub delays: Vec<u32>,
}

fn stbl(
    stsd: Vec<u8>,
    samples: &[(usize, usize)],
    per_chunk: usize,
    each: u32,
    extra: &[u8],
) -> Vec<u8> {
    let fixed = samples.windows(2).all(|p| p[0].1 == p[1].1);
    let sizes = if fixed {
        words(&[0, samples[0].1 as u32, samples.len() as u32])
    } else {
        let mut list = vec![0, 0, samples.len() as u32];
        list.extend(samples.iter().map(|s| s.1 as u32));
        words(&list)
    };
    let mut offsets = vec![0, samples.len().div_ceil(per_chunk) as u32];
    offsets.extend(samples.chunks(per_chunk).map(|c| c[0].0 as u32));
    let mut runs = vec![0, 1, 1, per_chunk as u32, 1];
    let rest = samples.len() % per_chunk;
    if rest > 0 {
        let chunks = samples.len() / per_chunk;
        runs[1] = 2;
        runs.extend([chunks as u32 + 1, rest as u32, 1]);
        if chunks == 0 {
            runs = vec![0, 1, 1, rest as u32, 1];
        }
    }
    bx(
        b"stbl",
        &[
            stsd,
            bx(b"stts", &words(&[0, 1, samples.len() as u32, each])),
            extra.to_vec(),
            bx(b"stsc", &words(&runs)),
            bx(b"stsz", &sizes),
            bx(b"stco", &words(&offsets)),
        ]
        .concat(),
    )
}

fn trak(
    id: u32,
    kind: &[u8; 4],
    scale: u32,
    length: u32,
    size: (u32, u32),
    delay: u32,
    stbl: Vec<u8>,
) -> Vec<u8> {
    let mut tkhd = words(&[7, 0, 0, id, 0, length / (scale / 1000), 0, 0, 0, 0]);
    tkhd.extend(words(&[0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x4000_0000]));
    tkhd.extend(words(&[size.0 << 16, size.1 << 16]));
    let hdlr = [&words(&[0, 0])[..], kind, &[0; 13]].concat();
    let dref = bx(
        b"dref",
        &[words(&[0, 1]), bx(b"url ", &words(&[1]))].concat(),
    );
    let minf = bx(b"minf", &[bx(b"dinf", &dref), stbl].concat());
    let mdhd = bx(b"mdhd", &words(&[0, 0, 0, scale, length, 0]));
    let mdia = bx(b"mdia", &[mdhd, bx(b"hdlr", &hdlr), minf].concat());
    let mut edts = Vec::new();
    if delay > 0 {
        let elst = words(&[0, 1, length / (scale / 1000), delay, 0x10000]);
        edts = bx(b"edts", &bx(b"elst", &elst));
    }
    bx(b"trak", &[bx(b"tkhd", &tkhd), edts, mdia].concat())
}

fn sample_entry(kind: &[u8; 4], fields: Vec<u8>, config: &[u8]) -> Vec<u8> {
    let entry = bx(kind, &[&fields[..], config].concat());
    bx(b"stsd", &[words(&[0, 1]), entry].concat())
}

fn audio_fields() -> Vec<u8> {
    let mut fields = words(&[0, 1, 0, 0]);
    fields.extend(words(&[2 << 16 | 16, 0, 48_000 << 16]));
    fields
}

pub fn make(spec: &Spec) -> Made {
    let ftyp = bx(b"ftyp", b"isom\0\0\x02\0isomiso2");
    let mut media = Vec::new();
    let start = ftyp.len() + 8;
    let (mut video, mut sound, mut other) = (Vec::new(), Vec::new(), Vec::new());
    let mut sync = Vec::new();
    let mut delays = Vec::new();
    // Groups of 12 frames: I, then P and B in turn when there are B-frames.
    let mut frame_num = 0;
    let sets: Vec<Vec<u8>> = match spec.codec {
        Codec::Avc => vec![avc_sps(spec), avc_pps()],
        Codec::Hevc => vec![hevc_sps(spec), hevc_pps()],
    };
    for number in 0..spec.frames {
        let place = number % 12;
        let key = place == 0;
        let last = place == 11 || number + 1 == spec.frames;
        let b_frame = spec.b_frames && !key && place % 2 == 0;
        let shown = match (spec.b_frames, key) {
            (true, false) if b_frame => place - 1,
            (true, false) if !last => place + 1,
            _ => place,
        };
        delays.push((shown + 1 - place) as u32);
        if key {
            frame_num = 0;
            sync.push(number as u32 + 1);
        }
        let at = start + media.len();
        if key && spec.sets_inside {
            media.extend(sets.concat());
        }
        media.extend(frame(spec, number, key, b_frame, frame_num, shown as u32));
        // The next picture counts on from the last one others refer to.
        if !b_frame {
            frame_num += 1;
        }
        video.push((at, start + media.len() - at));
        if (number + 1) % PER_CHUNK == 0 || number + 1 == spec.frames {
            if spec.other > 0 {
                other.push((start + media.len(), spec.other));
                media.extend(noise(spec.other, spec.seed + 77 + number as u64));
            }
            match spec.audio {
                Audio::None => {}
                Audio::Aac => {
                    for i in 0..AAC_PER_CHUNK {
                        let seed = (number * 8 + i) as u64;
                        let frame = aac_frame(200 + (number * 13 + i * 31) as u32 % 60, seed);
                        sound.push((start + media.len(), frame.len()));
                        media.extend(frame);
                    }
                }
                Audio::Pcm => {
                    for i in 0..PCM_PER_CHUNK {
                        sound.push((start + media.len() + i * 4, 4));
                    }
                    media.extend(noise(PCM_PER_CHUNK * 4, spec.seed + number as u64));
                }
                Audio::Opus => {
                    sound.push((start + media.len(), 333));
                    media.extend(noise(333, spec.seed + number as u64));
                }
            }
        }
    }
    let config = |nal: &[u8]| nal[2..].to_vec();
    let mut fields = words(&[0, 1, 0, 0, 0, 0]);
    fields.extend(words(&[
        spec.width << 16 | spec.height,
        0x48_0000,
        0x48_0000,
        0,
    ]));
    fields.resize(78, 0);
    let entry = match spec.codec {
        Codec::Avc => {
            let avcc = [
                &[1, 77, 0, 40, 0xFF, 0xE1][..],
                &config(&sets[0]),
                &[1],
                &config(&sets[1]),
            ];
            sample_entry(b"avc1", fields, &bx(b"avcC", &avcc.concat()))
        }
        Codec::Hevc => {
            let mut hvcc = vec![1; 21];
            hvcc.extend([3, 2, 33, 0, 1]);
            hvcc.extend(config(&sets[0]));
            hvcc.extend([34, 0, 1]);
            hvcc.extend(config(&sets[1]));
            sample_entry(b"hvc1", fields, &bx(b"hvcC", &hvcc))
        }
    };
    let mut extra = bx(
        b"stss",
        &words(&[&[0, sync.len() as u32][..], &sync].concat()),
    );
    if spec.b_frames {
        let mut list = vec![0, delays.len() as u32];
        list.extend(delays.iter().flat_map(|d| [1, d * TICKS]));
        extra.extend(bx(b"ctts", &words(&list)));
    }
    let length = spec.frames as u32 * TICKS;
    let mut traks = trak(
        1,
        b"vide",
        TIMESCALE,
        length,
        (spec.width, spec.height),
        if spec.b_frames { TICKS } else { 0 },
        stbl(entry, &video, PER_CHUNK, TICKS, &extra),
    );
    match spec.audio {
        Audio::None => {}
        Audio::Aac => {
            let mut esds = words(&[0]);
            esds.extend([
                3, 25, 0, 2, 0, 4, 17, 0x40, 0x15, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ]);
            esds.extend([5, 2, 0x11, 0x90, 6, 1, 2]);
            let entry = sample_entry(b"mp4a", audio_fields(), &bx(b"esds", &esds));
            let table = stbl(entry, &sound, AAC_PER_CHUNK, 1024, &[]);
            traks.extend(trak(
                2,
                b"soun",
                48_000,
                sound.len() as u32 * 1024,
                (0, 0),
                0,
                table,
            ));
        }
        Audio::Pcm => {
            let entry = sample_entry(b"sowt", audio_fields(), &[]);
            let table = stbl(entry, &sound, PCM_PER_CHUNK, 1, &[]);
            traks.extend(trak(
                2,
                b"soun",
                48_000,
                sound.len() as u32,
                (0, 0),
                0,
                table,
            ));
        }
        Audio::Opus => {
            let entry = sample_entry(b"Opus", audio_fields(), &[]);
            let table = stbl(entry, &sound, 1, 1600, &[]);
            traks.extend(trak(2, b"soun", 48_000, length, (0, 0), 0, table));
        }
    }
    if spec.other > 0 {
        let entry = sample_entry(b"gpmd", vec![0; 8], &[]);
        let table = stbl(entry, &other, 1, TICKS, &[]);
        traks.extend(trak(3, b"meta", TIMESCALE, length, (0, 0), 0, table));
    }
    let mut mvhd = words(&[0, 0, 0, 1000, length / 30, 0x10000]);
    mvhd.resize(96, 0);
    mvhd.extend(words(&[4]));
    let moov = bx(b"moov", &[bx(b"mvhd", &mvhd), traks].concat());
    let end = start + media.len();
    let data = [ftyp, bx(b"mdat", &media), moov.clone()].concat();
    Made {
        data,
        moov,
        media: (start, end),
        video,
        sound,
        delays,
    }
}

impl Made {
    /// The recording without its index, as if the camera lost power after
    /// `len` bytes of media: the size of `mdat` was never written.
    pub fn cut(&self, len: usize) -> Vec<u8> {
        let mut data = self.data[..self.media.0 + len].to_vec();
        data[self.media.0 - 8..self.media.0 - 4].fill(0);
        data
    }

    /// The recording without its index but with all media.
    pub fn headless(&self) -> Vec<u8> {
        self.cut(self.media.1 - self.media.0)
    }
}
