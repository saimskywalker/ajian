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

#[derive(Debug, Clone)]
pub struct Spec {
    pub codec: Codec,
    pub audio: Audio,
    pub width: u32,
    pub height: u32,
    pub frames: usize,
    /// Every second frame is a B-frame, stored after the frame it needs.
    pub b_frames: bool,
    /// The late start that reordering causes is not taken back by an edit.
    pub no_edits: bool,
    /// For so many milliseconds there is no sound at first.
    pub sound_late: u32,
    pub slices: u32,
    /// Parameter sets before every keyframe.
    pub sets_inside: bool,
    /// Those sets come with another one for half the size, under a number
    /// that no frame uses.
    pub spare_set: bool,
    /// The number of the picture parameter set the frames use. Only 0 is in
    /// the index; others come with `sets_inside`.
    pub pps_id: u32,
    /// Every frame ends with a unit of a high type, and every group with an
    /// end of sequence.
    pub trailing_units: bool,
    /// Offsets are 64 bits long.
    pub long_offsets: bool,
    pub frame_num_bits: u32,
    /// Frames from one key frame to the next.
    pub group: usize,
    /// The picture parameter sets of an H.264 recording say that pictures
    /// are coded another way, which the slices then keep to.
    pub plain_coding: bool,
    /// The key frames of an H.265 recording do not start the numbers again.
    pub open_groups: bool,
    /// Bits without a meaning in the slices of an H.265 recording.
    pub extra_bits: usize,
    /// Frames in a video chunk.
    pub per_chunk: usize,
    /// The profile that an H.264 recording names.
    pub profile: u32,
    /// Bytes of a third, unknown track after every video chunk.
    pub other: usize,
    /// How much more some chunks of that track have, up to this.
    pub other_varies: usize,
    /// Only every so many chunks of video have one.
    pub other_every: usize,
    pub other_place: Place,
    /// Every third gap has only the unknown track, all others only sound.
    pub other_alone: bool,
    /// Frames last 1000 or 1300 ticks in turn.
    pub uneven: bool,
    pub seed: u64,
}

/// Where the unknown track lies between the video chunks.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Place {
    BeforeSound,
    AfterSound,
    Around,
}

pub const SPEC: Spec = Spec {
    codec: Codec::Avc,
    audio: Audio::Aac,
    width: 1920,
    height: 1088,
    frames: 60,
    b_frames: false,
    no_edits: false,
    sound_late: 0,
    slices: 1,
    sets_inside: false,
    spare_set: false,
    pps_id: 0,
    trailing_units: false,
    long_offsets: false,
    frame_num_bits: 4,
    profile: 77,
    group: 12,
    plain_coding: false,
    open_groups: false,
    extra_bits: 0,
    per_chunk: PER_CHUNK,
    other: 0,
    other_varies: 0,
    other_every: 1,
    other_place: Place::BeforeSound,
    other_alone: false,
    uneven: false,
    seed: 1,
};

const TICKS: u32 = 1000;
const TIMESCALE: u32 = 30_000;
const AAC_PER_CHUNK: usize = 3;
const PCM_PER_CHUNK: usize = 1600;
/// Frames in a video chunk.
pub const PER_CHUNK: usize = 2;

fn avc_sps(spec: &Spec, id: u32) -> Vec<u8> {
    let mut b = Bits::default();
    b.u(8, spec.profile)
        .u(8, 0)
        .u(8, 40)
        .ue(id)
        .ue(spec.frame_num_bits - 4);
    b.ue(0).ue(2).ue(1).u(1, 0);
    b.ue(spec.width / 16 - 1).ue(spec.height / 16 - 1);
    b.u(1, 1).u(1, 1).u(1, 0).u(1, 0).u(1, 1).align(false);
    nal(&[0x67], &b.bytes())
}

fn avc_pps(spec: &Spec, id: u32) -> Vec<u8> {
    let mut b = Bits::default();
    b.ue(id)
        .ue(0)
        .u(1, u32::from(!spec.plain_coding))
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

fn hevc_sps(spec: &Spec, id: u32) -> Vec<u8> {
    let mut b = Bits::default();
    b.u(4, 0).u(3, 0).u(1, 1);
    b.u(8, 1)
        .u(32, 0x6000_0000)
        .u(32, 0x9000_0000)
        .u(16, 0)
        .u(8, 120);
    b.ue(id)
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

fn hevc_pps(spec: &Spec, id: u32) -> Vec<u8> {
    let mut b = Bits::default();
    b.ue(id)
        .ue(0)
        .u(1, 0)
        .u(1, 0)
        .u(3, spec.extra_bits as u32)
        .u(8, 0x55)
        .align(true);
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
                b.ue(if key { 7 } else { 5 + u32::from(b_frame) })
                    .ue(spec.pps_id);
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
                if !key && !spec.plain_coding {
                    b.ue(0);
                }
                b.se(3).ue(0).se(0).se(0);
                if !spec.plain_coding {
                    b.align(true);
                }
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
                b.ue(spec.pps_id);
                if slice > 0 {
                    let blocks = spec.width.div_ceil(64) * spec.height.div_ceil(64);
                    b.u((blocks - 1).ilog2() + 1, blocks / spec.slices * slice);
                }
                for _ in 0..spec.extra_bits {
                    b.u(1, 0);
                }
                b.ue(if key { 2 } else { u32::from(!b_frame) });
                let first = if spec.open_groups {
                    number / spec.group * spec.group
                } else {
                    0
                };
                if !key || spec.open_groups {
                    b.u(8, (first as u32 + shown) % 256);
                }
                b.u(1, 1).align(false);
                vec![
                    if key && spec.open_groups {
                        21 << 1
                    } else if key {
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

/// `times` in turn for `count` samples.
fn stts(count: usize, times: &[u32]) -> Vec<u8> {
    if let [each] = times {
        return words(&[0, 1, count as u32, *each]);
    }
    let mut list = vec![0, count as u32];
    list.extend((0..count).flat_map(|i| [1, times[i % times.len()]]));
    words(&list)
}

fn stbl(
    stsd: Vec<u8>,
    samples: &[(usize, usize)],
    per_chunk: usize,
    times: &[u32],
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
            bx(b"stts", &stts(samples.len(), times)),
            extra.to_vec(),
            bx(b"stsc", &words(&runs)),
            bx(b"stsz", &sizes),
            bx(b"stco", &words(&offsets)),
        ]
        .concat(),
    )
}

/// The same boxes with `co64` in place of `stco`.
fn with_long_offsets(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < data.len() {
        let word = |at: usize| u32::from_be_bytes(data[at..at + 4].try_into().unwrap());
        let size = word(at) as usize;
        let body = &data[at + 8..at + size];
        out.extend(match &data[at + 4..at + 8] {
            b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" => {
                let kind: [u8; 4] = data[at + 4..at + 8].try_into().unwrap();
                bx(&kind, &with_long_offsets(body))
            }
            b"stco" => {
                let entries = body[8..].chunks(4).flat_map(|c| [&[0; 4][..], c].concat());
                bx(
                    b"co64",
                    &[&body[..8], &entries.collect::<Vec<_>>()].concat(),
                )
            }
            _ => data[at..at + size].to_vec(),
        });
        at += size;
    }
    out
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
    // Groups of frames, usually 12: I, then P and B in turn when there are B-frames.
    let mut frame_num = 0;
    let sets: Vec<Vec<u8>> = match spec.codec {
        Codec::Avc => vec![
            avc_sps(spec, 0),
            avc_pps(spec, 0),
            avc_pps(spec, spec.pps_id),
        ],
        Codec::Hevc => vec![
            hevc_sps(spec, 0),
            hevc_pps(spec, 0),
            hevc_pps(spec, spec.pps_id),
        ],
    };
    for number in 0..spec.frames {
        let place = number % spec.group;
        let key = place == 0;
        let last = place + 1 == spec.group || number + 1 == spec.frames;
        let b_frame = spec.b_frames && !key && place.is_multiple_of(2);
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
        if key && spec.spare_set {
            let half = Spec {
                width: spec.width / 2,
                height: spec.height / 2,
                ..spec.clone()
            };
            media.extend(match spec.codec {
                Codec::Avc => avc_sps(&half, 1),
                Codec::Hevc => hevc_sps(&half, 1),
            });
        }
        if key && spec.sets_inside {
            media.extend([&sets[0][..], &sets[2]].concat());
        }
        media.extend(frame(spec, number, key, b_frame, frame_num, shown as u32));
        if spec.trailing_units {
            let (unit, end) = match spec.codec {
                Codec::Avc => (nal(&[24], &[7; 20]), nal(&[10], &[])),
                Codec::Hevc => (nal(&[62 << 1, 1], &[7; 20]), nal(&[36 << 1, 1], &[])),
            };
            media.extend(unit);
            if place + 1 == spec.group {
                media.extend(end);
            }
        }
        // The next picture counts on from the last one others refer to.
        if !b_frame {
            frame_num += 1;
        }
        video.push((at, start + media.len() - at));
        if (number + 1) % spec.per_chunk == 0 || number + 1 == spec.frames {
            let chunk = number / spec.per_chunk;
            let mut unknown = |media: &mut Vec<u8>, salt: u64| {
                let here = if spec.other_alone {
                    chunk % 3 == 1
                } else {
                    chunk.is_multiple_of(spec.other_every)
                };
                if spec.other == 0 || !here {
                    return;
                }
                let more = (chunk * 7919 + salt as usize * 101) % (spec.other_varies + 1);
                let seed = spec.seed + 77 + number as u64 + (salt << 20);
                other.push((start + media.len(), spec.other + more));
                media.extend(noise(spec.other + more, seed));
            };
            if spec.other_place != Place::AfterSound {
                unknown(&mut media, 0);
            }
            match spec.audio {
                Audio::None => {}
                _ if spec.other_alone && chunk % 3 == 1 => {}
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
            if spec.other_place != Place::BeforeSound {
                unknown(&mut media, 1);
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
    let times: &[u32] = if spec.uneven {
        &[TICKS, TICKS * 13 / 10]
    } else {
        &[TICKS]
    };
    let length = (0..spec.frames).map(|i| times[i % times.len()]).sum();
    let mut traks = trak(
        1,
        b"vide",
        TIMESCALE,
        length,
        (spec.width, spec.height),
        if spec.b_frames && !spec.no_edits {
            TICKS
        } else {
            0
        },
        stbl(entry, &video, spec.per_chunk, times, &extra),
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
            let table = stbl(entry, &sound, AAC_PER_CHUNK, &[1024], &[]);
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
            let table = stbl(entry, &sound, PCM_PER_CHUNK, &[1], &[]);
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
            let table = stbl(entry, &sound, 1, &[1600], &[]);
            traks.extend(trak(2, b"soun", 48_000, length, (0, 0), 0, table));
        }
    }
    if spec.other > 0 {
        let entry = sample_entry(b"gpmd", vec![0; 8], &[]);
        let table = stbl(entry, &other, 1, &[TICKS], &[]);
        traks.extend(trak(3, b"meta", TIMESCALE, length, (0, 0), 0, table));
    }
    if spec.sound_late > 0 {
        let hdlr = traks.windows(4).position(|w| w == b"soun").unwrap();
        let tkhd = traks[..hdlr].windows(4).rposition(|w| w == b"tkhd");
        let (tkhd, elst) = (
            tkhd.unwrap() - 4,
            [0, 2, spec.sound_late, u32::MAX, 0x10000],
        );
        let elst = [words(&elst), words(&[length / 30, 0, 0x10000])].concat();
        let edts = bx(b"edts", &bx(b"elst", &elst));
        let be32 = |at: usize| u32::from_be_bytes(traks[at..at + 4].try_into().unwrap());
        let (size, end) = (be32(tkhd - 8), tkhd + be32(tkhd) as usize);
        traks[tkhd - 8..tkhd - 4].copy_from_slice(&(size + edts.len() as u32).to_be_bytes());
        traks.splice(end..end, edts);
    }
    let mut mvhd = words(&[0, 0, 0, 1000, length / 30, 0x10000]);
    mvhd.resize(96, 0);
    mvhd.extend(words(&[4]));
    let mut moov = bx(b"moov", &[bx(b"mvhd", &mvhd), traks].concat());
    if spec.long_offsets {
        moov = with_long_offsets(&moov);
    }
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

/// Media in which a long frame seems to start at every sixth byte, so that a
/// search uses up the work allowed.
pub fn nested(len: usize) -> Vec<u8> {
    let mut data = noise(len, 4);
    for (i, byte) in data.iter_mut().enumerate() {
        *byte = [0, 0, 0x40, 0, 0x65, *byte | 1][i % 6];
    }
    data
}

/// H.264 media made to be slow: long rows of picture parameter sets, each
/// followed by a picture of many tiny slices that need one of them.
pub fn many_sets(len: usize) -> Vec<u8> {
    let mut data = Vec::new();
    let sets: Vec<Vec<u8>> = (0..1000).map(|n| avc_pps(&SPEC, 1 + n % 255)).collect();
    while data.len() < len {
        data.extend(sets.concat());
        for address in 0..1000 {
            let mut b = Bits::default();
            b.ue(address).ue(5).ue(1).u(4, 1).u(6, 2);
            b.u(1, 0).u(1, 0).u(1, 0).ue(0).se(3).ue(0).se(0).se(0);
            b.align(true).u(8, 0x55).u(8, 0x80);
            data.extend(nal(&[0x41], &b.bytes()));
        }
    }
    data
}

/// H.264 media, and how many key frames it has. Each has many slices and
/// comes after a gap that ends in many units which may stand before a
/// picture.
pub fn long_looks(spec: &Spec) -> (Vec<u8>, u32) {
    let first = make(spec);
    let mut data = first.data[first.video[0].0..][..first.video[0].1].to_vec();
    let mut key = Vec::new();
    for address in 0..1900 {
        let mut b = Bits::default();
        b.ue(address).ue(7).ue(0).u(spec.frame_num_bits, 0);
        b.ue(0).u(6, 0).u(2, 0).se(3).ue(0).se(0).se(0).align(true);
        key.extend(nal(&[0x65], &[&b.bytes()[..], &[0x55; 250]].concat()));
    }
    let keys = 6;
    for _ in 0..keys {
        // No gap of the reference ends within the last unit.
        let units = nal(&[9], &[0xF0]).repeat(75);
        let last = nal(&[6], &[0xAA; 40]);
        data.extend(noise(1207 - units.len() - last.len(), 3));
        data.extend([units, last, key.clone()].concat());
    }
    // Room for the work.
    data.resize(data.len() + (4 << 20), 0);
    (data, keys)
}
