//! Volumes, tables and files built in memory, for the tests of whole scans.
#![allow(
    dead_code,
    unreachable_pub,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

pub const SECTOR: usize = 512;
pub const CLUSTERS: usize = 4200;
pub const FAT_SECTORS: usize = 17;
pub const ROOT_ENTRIES: usize = 64;
pub const ROOT: usize = (1 + 2 * FAT_SECTORS) * SECTOR;
pub const DATA: usize = ROOT + ROOT_ENTRIES * 32;
pub const VOLUME_SECTORS: usize = DATA / SECTOR + CLUSTERS;
pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 * (crc & 1));
        }
    }
    !crc
}

/// A real PNG of `side` by `side` grey pixels, different for every `seed`.
pub fn png(side: u32, seed: u32) -> Vec<u8> {
    let chunk = |kind: &[u8; 4], data: &[u8]| {
        let mut checked = kind.to_vec();
        checked.extend_from_slice(data);
        let mut out = (data.len() as u32).to_be_bytes().to_vec();
        out.extend_from_slice(&checked);
        out.extend_from_slice(&crc32(&checked).to_be_bytes());
        out
    };
    let mut raw = Vec::new();
    for row in 0..side {
        raw.push(0);
        raw.extend((0..side).map(|x| (x * 7 + row * 13 + seed) as u8));
    }
    let (mut a, mut b) = (1u32, 0u32);
    for byte in &raw {
        a = (a + u32::from(*byte)) % 65521;
        b = (b + a) % 65521;
    }
    let mut zlib = vec![0x78, 0x01, 0x01];
    zlib.extend_from_slice(&(raw.len() as u16).to_le_bytes());
    zlib.extend_from_slice(&(!(raw.len() as u16)).to_le_bytes());
    zlib.extend_from_slice(&raw);
    zlib.extend_from_slice(&(b << 16 | a).to_be_bytes());
    let mut header = side.to_be_bytes().to_vec();
    header.extend_from_slice(&side.to_be_bytes());
    header.extend_from_slice(&[8, 0, 0, 0, 0]);
    let mut file = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    file.extend(chunk(b"IHDR", &header));
    file.extend(chunk(b"IDAT", &zlib));
    file.extend(chunk(b"IEND", &[]));
    file
}

/// What one volume holds, all of it PNG files.
pub struct Files {
    /// `KEPT.PNG`, still there.
    pub kept: Vec<u8>,
    /// `GONE.PNG`, deleted.
    pub gone: Vec<u8>,
    /// In free space, in no directory.
    pub lost: Vec<u8>,
}

pub fn files(seed: u32) -> Files {
    Files {
        kept: png(24, seed),
        gone: png(40, seed),
        lost: png(60, seed),
    }
}

/// A FAT16 volume with one sector per cluster that holds `files`.
pub fn fat16(files: &Files) -> Vec<u8> {
    fat16_in_clusters(files, 1)
}

/// The size of a [`fat16_in_clusters`] volume in sectors.
pub fn fat16_sectors(per_cluster: usize) -> usize {
    DATA / SECTOR + CLUSTERS * per_cluster
}

/// A FAT16 volume with `per_cluster` sectors per cluster that holds `files`.
pub fn fat16_in_clusters(files: &Files, per_cluster: usize) -> Vec<u8> {
    let sectors = fat16_sectors(per_cluster);
    let cluster = per_cluster * SECTOR;
    let mut img = vec![0u8; sectors * SECTOR];
    img[..3].copy_from_slice(&[0xEB, 0x3C, 0x90]);
    img[3..11].copy_from_slice(b"MSDOS5.0");
    img[11..13].copy_from_slice(&(SECTOR as u16).to_le_bytes());
    img[13] = per_cluster as u8;
    img[14] = 1;
    img[16] = 2;
    img[17] = ROOT_ENTRIES as u8;
    img[19..21].copy_from_slice(&(sectors as u16).to_le_bytes());
    img[21] = 0xF8;
    img[22] = FAT_SECTORS as u8;
    img[38] = 0x29;
    img[43..54].copy_from_slice(b"NO NAME    ");
    img[54..62].copy_from_slice(b"FAT16   ");
    img[510..512].copy_from_slice(&[0x55, 0xAA]);
    let mut fat = vec![0u16; CLUSTERS + 2];
    fat[0] = 0xFFF8;
    fat[1] = 0xFFFF;
    let mut next = 2usize;
    for (slot, (data, name)) in [
        (&files.kept, Some(b"KEPT    PNG")),
        (&files.gone, Some(b"\xE5ONE    PNG")),
        (&files.lost, None),
    ]
    .into_iter()
    .enumerate()
    {
        let at = DATA + (next - 2) * cluster;
        img[at..at + data.len()].copy_from_slice(data);
        let count = data.len().div_ceil(cluster);
        if let Some(name) = name {
            let entry = &mut img[ROOT + slot * 32..ROOT + (slot + 1) * 32];
            entry[..11].copy_from_slice(name);
            entry[11] = 0x20;
            entry[24..26].copy_from_slice(&0x585Du16.to_le_bytes());
            entry[26..28].copy_from_slice(&(next as u16).to_le_bytes());
            entry[28..32].copy_from_slice(&(data.len() as u32).to_le_bytes());
            if name[0] != 0xE5 {
                for (at, link) in fat.iter_mut().enumerate().skip(next).take(count) {
                    *link = (at + 1) as u16;
                }
                fat[next + count - 1] = 0xFFFF;
            }
        }
        // A free cluster between the files keeps them apart.
        next += count + 1;
    }
    for copy in 0..2 {
        let at = (1 + copy * FAT_SECTORS) * SECTOR;
        for (i, value) in fat.iter().enumerate() {
            img[at + i * 2..at + i * 2 + 2].copy_from_slice(&value.to_le_bytes());
        }
    }
    img
}

/// Writes a table sector: type, first sector, sector count.
pub fn put_table(disk: &mut [u8], lba: usize, slots: &[(u8, usize, usize)]) {
    let sector = &mut disk[lba * SECTOR..(lba + 1) * SECTOR];
    for (i, (kind, start, sectors)) in slots.iter().enumerate() {
        let entry = &mut sector[446 + i * 16..462 + i * 16];
        entry[4] = *kind;
        entry[8..12].copy_from_slice(&(*start as u32).to_le_bytes());
        entry[12..16].copy_from_slice(&(*sectors as u32).to_le_bytes());
    }
    sector[510..512].copy_from_slice(&[0x55, 0xAA]);
}

pub const BASIC_DATA: [u8; 16] = [
    0xA2, 0xA0, 0xD0, 0xEB, 0xE5, 0xB9, 0x33, 0x44, 0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7,
];
pub const EFI: [u8; 16] = [
    0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B,
];

/// Writes a GPT for sectors of `size` bytes, whose entry array starts at
/// sector `array`, behind a protective MBR. There is no backup copy.
pub fn put_gpt(disk: &mut [u8], size: usize, array: usize, slots: &[([u8; 16], usize, usize)]) {
    put_table(disk, 0, &[(0xEE, 1, disk.len() / size - 1)]);
    let mut entries = vec![0u8; slots.len() * 128];
    for (entry, (kind, start, sectors)) in entries.chunks_exact_mut(128).zip(slots) {
        entry[..16].copy_from_slice(kind);
        entry[32..40].copy_from_slice(&(*start as u64).to_le_bytes());
        entry[40..48].copy_from_slice(&((start + sectors - 1) as u64).to_le_bytes());
    }
    disk[array * size..array * size + entries.len()].copy_from_slice(&entries);
    let header = &mut disk[size..size + 92];
    header.fill(0);
    header[..8].copy_from_slice(b"EFI PART");
    header[12] = 92;
    header[24] = 1;
    header[72..80].copy_from_slice(&(array as u64).to_le_bytes());
    header[80..84].copy_from_slice(&(slots.len() as u32).to_le_bytes());
    header[84] = 128;
    header[88..92].copy_from_slice(&crc32(&entries).to_le_bytes());
    let crc = crc32(header);
    header[16..20].copy_from_slice(&crc.to_le_bytes());
}

pub fn bx(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out
}

pub fn full(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    bx(kind, &[&[0, 0, 0, 0], body].concat())
}

pub fn be32(n: usize) -> [u8; 4] {
    (n as u32).to_be_bytes()
}

/// A small H.264 recording without sound: one NAL unit per frame, one
/// frame per chunk, the index at the end.
pub fn video(seed: u64, frames: usize) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let samples: Vec<Vec<u8>> = (0..frames)
        .map(|i| {
            let len = 80 + (next() % 400) as usize;
            let mut nal = vec![if i == 0 { 0x65 } else { 0x41 }];
            nal.extend((0..len).map(|_| (next() % 255 + 1) as u8));
            [&be32(nal.len())[..], &nal].concat()
        })
        .collect();
    let ftyp = bx(b"ftyp", b"isom\0\0\x02\0isomavc1");
    let mut offsets = Vec::new();
    let mut media = Vec::new();
    for sample in &samples {
        offsets.push(ftyp.len() + 8 + media.len());
        media.extend_from_slice(sample);
    }
    let mut entry = vec![0u8; 78];
    entry[7] = 1;
    entry.extend(bx(b"avcC", &[1, 0x64, 0, 0x1F, 0xFF, 0xE0, 0]));
    let stsd = full(b"stsd", &[&be32(1)[..], &bx(b"avc1", &entry)].concat());
    let stts = full(b"stts", &[be32(1), be32(frames), be32(1000)].concat());
    let stsc = full(b"stsc", &[be32(1), be32(1), be32(1), be32(1)].concat());
    let mut stsz = [be32(0), be32(frames)].concat();
    let mut stco = be32(frames).to_vec();
    for (sample, offset) in samples.iter().zip(&offsets) {
        stsz.extend(be32(sample.len()));
        stco.extend(be32(*offset));
    }
    let stbl = bx(
        b"stbl",
        &[stsd, stts, stsc, full(b"stsz", &stsz), full(b"stco", &stco)].concat(),
    );
    let mdia = bx(
        b"mdia",
        &[
            full(b"mdhd", &[0; 20]),
            full(b"hdlr", &[&[0u8; 4][..], b"vide", &[0; 13]].concat()),
            bx(b"minf", &stbl),
        ]
        .concat(),
    );
    let trak = bx(b"trak", &[full(b"tkhd", &[0; 80]), mdia].concat());
    let moov = bx(b"moov", &[full(b"mvhd", &[0; 96]), trak].concat());
    [ftyp, bx(b"mdat", &media), moov].concat()
}

/// Two files that were written at the same time: in turns of three clusters,
/// each with its index, which is the end of a [`video`], in one go.
pub fn in_turns(a: &[u8], b: &[u8], cluster: usize) -> Vec<u8> {
    let index = |file: &[u8]| file.windows(4).rposition(|w| w == b"moov").unwrap() - 4;
    let mut out: Vec<u8> = Vec::new();
    let (mut pa, mut pb) = (0, 0);
    while pa < a.len() || pb < b.len() {
        for (file, pos) in [(a, &mut pa), (b, &mut pb)] {
            let mut end = (*pos + 3 * cluster).min(file.len());
            if end > index(file) {
                end = file.len();
            }
            out.extend_from_slice(&file[*pos..end]);
            out.resize(out.len().div_ceil(cluster) * cluster, 0x77);
            *pos = end;
        }
    }
    out
}
