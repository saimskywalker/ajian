//! The scan puts back videos whose clusters interleave, as two recordings
//! written at the same time leave them.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use ajian_core::{Flow, ScanOptions, scan};
use ajian_io::{MemSource, ReadAt};
use ajian_model::FoundItem;

fn bx(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out
}

fn full(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    bx(kind, &[&[0, 0, 0, 0], body].concat())
}

fn be32(n: usize) -> [u8; 4] {
    (n as u32).to_be_bytes()
}

/// A small H.264 recording without sound: one NAL unit per frame, one
/// frame per chunk, the index at the end.
fn video(seed: u64, frames: usize) -> Vec<u8> {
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

fn read(source: &MemSource, item: &FoundItem) -> Vec<u8> {
    let mut out = Vec::new();
    for extent in &item.extents {
        let mut buf = vec![0u8; extent.len as usize];
        source.read_exact_at(extent.offset, &mut buf).unwrap();
        out.extend(buf);
    }
    out.truncate(item.size as usize);
    out
}

#[test]
fn two_recordings_written_at_once_come_back_whole() {
    let a = video(1, 300);
    let b = video(2, 260);
    // Raw data in 512-byte clusters: some other data, then the two files in
    // turns of three clusters, each index written in one go at the end.
    let mut disk = vec![0x5Au8; 4096];
    let (mut pa, mut pb) = (0, 0);
    let moov_a = a.len() - (a.windows(4).rposition(|w| w == b"moov").unwrap() - 4);
    let moov_b = b.len() - (b.windows(4).rposition(|w| w == b"moov").unwrap() - 4);
    while pa < a.len() || pb < b.len() {
        for (file, pos, moov) in [(&a, &mut pa, moov_a), (&b, &mut pb, moov_b)] {
            if *pos >= file.len() {
                continue;
            }
            let mut end = (*pos + 3 * 512).min(file.len());
            if end > file.len() - moov {
                end = file.len();
            }
            disk.extend_from_slice(&file[*pos..end]);
            disk.resize(disk.len().div_ceil(512) * 512, 0x77);
            *pos = end;
        }
    }
    disk.resize(disk.len() + 8192, 0x5A);
    let source = MemSource::new(disk);

    let mut found = Vec::new();
    scan(
        &source,
        ScanOptions::default(),
        &mut |_| Flow::Continue,
        &mut |item| found.push(item),
    )
    .unwrap();

    let videos: Vec<&FoundItem> = found
        .iter()
        .filter(|item| item.format.as_deref() == Some("mp4"))
        .collect();
    assert_eq!(videos.len(), 2);
    for (item, original) in videos.iter().zip([&a, &b]) {
        assert_eq!(item.size, original.len() as u64);
        assert!(read(&source, item) == *original);
        assert!(item.extents.len() > 10);
        assert!(!item.extents_certain);
    }
}

#[test]
fn a_video_whose_index_is_gone_stays_cut_off() {
    let mut a = video(3, 200);
    let moov = a.windows(4).rposition(|w| w == b"moov").unwrap() - 4;
    a.truncate(moov);
    let mut disk = vec![0x5Au8; 4096];
    disk.extend_from_slice(&a);
    disk.resize(disk.len() + 8192, 0x5A);
    let source = MemSource::new(disk);
    let mut found = Vec::new();
    scan(
        &source,
        ScanOptions::default(),
        &mut |_| Flow::Continue,
        &mut |item| found.push(item),
    )
    .unwrap();
    let videos: Vec<&FoundItem> = found
        .iter()
        .filter(|item| item.format.as_deref() == Some("mp4"))
        .collect();
    assert_eq!(videos.len(), 1);
    assert!(videos[0].size <= a.len() as u64);
    assert!(!videos[0].extents_certain);
}
