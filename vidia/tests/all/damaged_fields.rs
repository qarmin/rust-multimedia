//! Single wrong bytes in what describes the pictures and the sound of a file.
#![cfg(all(feature = "repair", feature = "containers", feature = "codecs"))]

use vidia::{
    Cancel, Limits, VideoReader,
    check::{CheckOptions, Verdict, check},
    media::Frame,
    repair::{Outcome, Reference, RepairOptions, repair},
};

use super::repair::{fixed, read};

const MASKS: [u8; 3] = [0x01, 0x80, 0xFF];

/// Pictures of a file in the order in which they are shown.
fn shown(data: &[u8]) -> Vec<Frame> {
    let mut reader = VideoReader::open(data, Limits::default(), &Cancel::default()).unwrap();
    std::iter::from_fn(|| reader.next_frame().unwrap())
        .map(|(_, frame)| frame)
        .collect()
}

/// Repairs the file with every mask at every place and expects all of it back.
fn costs_nothing(data: &[u8], pictures: u64, fields: &[(&str, usize)]) {
    let whole = shown(data);
    for &(name, at) in fields {
        for mask in MASKS {
            let mut broken = data.to_vec();
            broken[at] ^= mask;
            let result = fixed(&broken);
            assert_eq!(
                (result.frames_kept, result.sound_lost),
                (pictures, Some(0)),
                "{name} {mask:#x}"
            );
            let repaired = result.output.to_bytes();
            let verdict = check(&repaired, &CheckOptions::default()).unwrap().verdict;
            assert_eq!(verdict, Verdict::Intact, "{name} {mask:#x}");
            assert!(shown(&repaired) == whole, "{name} {mask:#x}");
        }
    }
}

fn place(data: &[u8], name: &[u8]) -> usize {
    data.windows(name.len()).position(|found| found == name).unwrap()
}

#[test]
fn of_the_movie_box() {
    let data = read("mp4/audio_moov_last.mp4");
    let place = |name| place(&data, name);
    // the last one gives the first picture the time of another
    let fields = [
        ("name of a track", place(b"trak")),
        ("size of the media", place(b"mdia") - 2),
        ("handler", place(b"hdlr") + 12),
        ("name of the codec", place(b"stsd") + 17),
        ("chunks", place(b"stsc") + 27),
        ("time scale", place(b"mdhd") + 17),
        ("order of the pictures", place(b"ctts") + 14),
    ];
    costs_nothing(&data, 25, &fields);
}

#[test]
fn of_matroska_with_checksums() {
    const CLUSTER: &[u8] = &[0x1F, 0x43, 0xB6, 0x75];
    let data = read("mkv/audio.mkv");
    let tracks = place(&data, &[0x16, 0x54, 0xAE, 0x6B]);
    let cluster = place(&data, CLUSTER);
    let second = cluster + 4 + place(&data[cluster + 4..], CLUSTER);
    let fields = [
        ("name of the first element", 0),
        ("type of the file", place(&data, b"matroska") + 3),
        ("name of the tracks", tracks + 1),
        ("size of the tracks", tracks + 5),
        ("size of their checksum", tracks + 7),
        ("name of the codec", place(&data, b"V_MPEG4")),
        ("name of the first cluster", cluster),
        ("size of the first cluster", cluster + 4),
        ("name of the second cluster", second + 2),
        ("size of the second cluster", second + 4),
    ];
    costs_nothing(&data, 25, &fields);
}

#[test]
fn of_matroska_without_checksums() {
    let data = read("vp9/alt_ref.webm");
    let entry = place(&data, &[0xD7, 0x81, 1, 0x73, 0xC5]);
    let block = place(&data, &[0xA3, 0x44, 0xAD, 0x81]);
    let fields = [
        ("size of a number", entry + 1),
        ("number of the track", entry + 2),
        ("name of the codec", place(&data, b"V_VP9")),
        ("name of a block", block),
        ("size of a block", block + 1),
        ("track of a block", block + 3),
    ];
    costs_nothing(&data, 30, &fields);
}

/// The few pictures that are left of a short file have large gaps between them.
#[test]
fn gaps_are_no_wrong_times() {
    let data = read("hevc/lossless.mp4");
    let options = RepairOptions {
        reference: Some(Reference::new(&data, Limits::default()).unwrap()),
        only_known_settings: true,
        ..RepairOptions::default()
    };
    let block = data.len() / 10;
    for start in (block..data.len() - 2 * block).step_by(block) {
        let without = [&data[..start], &data[start + block..]].concat();
        let Outcome::Repaired(result) = repair(&without, &options).unwrap() else {
            continue;
        };
        let report = check(&result.output.to_bytes(), &CheckOptions::default()).unwrap();
        assert_eq!(report.verdict, Verdict::Intact, "{start} {:?}", report.problems);
    }
}
