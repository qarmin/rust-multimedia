use std::{fs, path::Path};

use super::{
    super::boxes::{Boxes, FourCc, Mp4Box, kind},
    MendedMovie, mend,
};

fn sample(name: &str) -> Vec<u8> {
    fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus").join(name)).unwrap()
}

fn movie_of(data: &[u8]) -> Mp4Box<'_> {
    let mut boxes = Boxes::new(data, 0).map_while(Result::ok);
    boxes.find(|found| found.kind == kind::MOOV).unwrap()
}

/// Offset in the file of a box.
fn place_of(data: &[u8], path: &[FourCc]) -> usize {
    let found = path
        .iter()
        .fold(movie_of(data), |parent, &name| parent.child(name).unwrap());
    found.offset as usize
}

fn mended(data: &[u8]) -> Option<MendedMovie> {
    mend(data, &movie_of(data))
}

/// Damages one byte of the box and expects the same movie as before.
fn is_undone(original: &[u8], path: &[FourCc], at: usize, mask: u8) -> bool {
    let mut data = original.to_vec();
    let start = place_of(original, path);
    data[start + at] ^= mask;
    let whole = movie_of(original).payload;
    mended(&data).is_some_and(|movie| movie.as_box().payload == whole)
}

const TABLES: [FourCc; 4] = [kind::TRAK, kind::MDIA, kind::MINF, kind::STBL];

#[test]
fn a_healthy_movie_is_left_alone() {
    for name in [
        "mp4/audio_moov_last.mp4",
        "mp4/quicktime_pcm.mov",
        "mp4/fragmented.mp4",
        "hevc/main.mp4",
    ] {
        assert!(mended(&sample(name)).is_none(), "{name}");
    }
}

#[test]
fn names_and_sizes_of_boxes_come_back() {
    let data = sample("mp4/audio_moov_last.mp4");
    let mut failed = Vec::new();
    for depth in 1..=TABLES.len() {
        let path = &TABLES[..depth];
        let last = path[depth - 1];
        for at in 0..8 {
            for mask in [0x01, 0x80, 0xFF] {
                if !is_undone(&data, path, at, mask) {
                    failed.push((String::from_utf8_lossy(&last).into_owned(), at, mask));
                }
            }
        }
    }
    assert_eq!(failed, []);
}

#[test]
fn fields_that_the_rest_tells_come_back() {
    const TIMES: [FourCc; 2] = [kind::TRAK, kind::TKHD];
    const MEDIA: [FourCc; 3] = [kind::TRAK, kind::MDIA, kind::MDHD];
    const HANDLER: [FourCc; 3] = [kind::TRAK, kind::MDIA, kind::HDLR];
    const EDITS: [FourCc; 3] = [kind::TRAK, kind::EDTS, kind::ELST];
    let in_tables = |name: FourCc| [kind::TRAK, kind::MDIA, kind::MINF, kind::STBL, name];
    let data = sample("mp4/audio_moov_last.mp4");
    let cases: [(&str, &[FourCc], usize, u8); 15] = [
        ("version of the header", &TIMES, 8, 1),
        ("version of the time scale", &MEDIA, 8, 1),
        ("time scale", &MEDIA, 21, 0x40),
        ("scale of the movie", &[kind::MVHD], 22, 1),
        ("handler", &HANDLER, 16, 1),
        ("number of descriptions", &in_tables(kind::STSD), 15, 1),
        ("size of the description", &in_tables(kind::STSD), 18, 1),
        ("name of the codec", &in_tables(kind::STSD), 20, 1),
        ("name of the settings", &in_tables(kind::STSD), 106, 1),
        ("number of sizes", &in_tables(kind::STSZ), 19, 1),
        ("size of all samples", &in_tables(kind::STSZ), 15, 1),
        ("duration", &in_tables(kind::STTS), 21, 1),
        ("chunks", &in_tables(kind::STSC), 31, 3),
        ("description of the chunks", &in_tables(kind::STSC), 25, 1),
        ("start of the edit", &EDITS, 21, 1),
    ];
    let failed: Vec<_> = cases
        .iter()
        .filter(|(_, path, at, mask)| !is_undone(&data, path, *at, *mask))
        .map(|(name, ..)| *name)
        .collect();
    assert_eq!(failed, [""; 0]);
    // the stream of the sound, the second track
    let esds = data.windows(4).position(|name| name == b"esds").unwrap() + 4;
    let whole = movie_of(&data).payload;
    for at in [4, 5, 8, 12, 16, 30, 31, 34, 40] {
        let mut data = data.clone();
        data[esds + at] ^= 1;
        assert!(
            mended(&data).is_some_and(|movie| movie.as_box().payload == whole),
            "{at}"
        );
    }
}

#[test]
fn what_leads_to_fragments_comes_back() {
    const FIRST: &[FourCc] = &[kind::MVEX, kind::TREX];
    const TIMES: &[FourCc] = &[kind::TRAK, kind::MDIA, kind::MINF, kind::STBL, kind::STTS];
    let data = sample("mp4/fragmented.mp4");
    let mut failed = Vec::new();
    // sizes and names, the track, its description and the number of entries of an empty table
    let places = (0..8)
        .map(|at| (&FIRST[..1], at))
        .chain((0..8).chain(12..20).map(|at| (FIRST, at)))
        .chain((12..16).map(|at| (TIMES, at)));
    for (path, at) in places {
        for mask in [0x01, 0x80, 0xFF] {
            if !is_undone(&data, path, at, mask) {
                failed.push((path.len(), at, mask));
            }
        }
    }
    assert_eq!(failed, []);
}
