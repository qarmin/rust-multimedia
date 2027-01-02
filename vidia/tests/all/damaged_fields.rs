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
            let Outcome::Repaired(result) = repair(&broken, &RepairOptions::default()).unwrap() else {
                panic!("{name} {mask:#x}");
            };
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
        ("name of VP9 that becomes VP8", place(&data, b"V_VP9") + 4),
    ];
    costs_nothing(&data, 30, &fields);
}

#[test]
fn of_movie_fragments() {
    let data = read("mp4/fragmented.mp4");
    let second = {
        let first = place(&data, b"moof") + 4;
        first + place(&data[first..], b"moof") - 4
    };
    let inside = |name: &[u8]| second + place(&data[second..], name);
    let (header, time, run) = (inside(b"tfhd"), inside(b"tfdt"), inside(b"trun"));
    let sound = header + place(&data[header..], b"traf");
    let sound_run = sound + place(&data[sound..], b"trun");
    let fields = [
        ("size of a fragment", second + 3),
        ("name of a fragment", second + 4),
        ("size of its header", second + 11),
        ("size of a track", header - 9),
        ("name of a track", header - 7),
        ("size of the header of a track", header - 1),
        ("name of the header of a track", header + 1),
        ("form of the header of a track", header + 7),
        ("number of a track", header + 11),
        ("duration of a sample", header + 14),
        ("name of a time", time + 2),
        ("form of a time", time + 4),
        ("time", time + 9),
        ("name of a run", run),
        ("form of a run", run + 6),
        ("number of samples", run + 11),
        ("place of a run", run + 15),
        ("size of a picture", run + 31),
        ("name of the sound", sound),
        ("number of samples of sound", sound_run + 11),
        ("size of a frame of sound", sound_run + 27),
    ];
    costs_nothing(&data, 25, &fields);
}

#[test]
fn of_avi() {
    let data = read("avi/audio_mp3.avi");
    let place = |name| place(&data, name);
    let (pictures, sound) = (place(b"strl"), place(b"auds") - 20);
    let format = place(b"strf");
    let index = place(b"idx1") + 8;
    let chunk = |name: &[u8]| {
        let movi = data.len() / 2;
        movi + data[movi..].windows(4).position(|found| found == name).unwrap()
    };
    let fields = [
        ("name of the header", place(b"hdrl")),
        ("size of the header", 16),
        ("name of the first list of a stream", pictures - 8),
        ("size of the first list of a stream", pictures - 4),
        ("kind of the first list of a stream", pictures),
        ("name of the header of a stream", pictures + 4),
        ("size of the header of a stream", pictures + 8),
        ("type of a stream", pictures + 12),
        ("name of the format", format),
        ("size of the format", format + 4),
        ("size in the format", format + 8),
        ("codec", format + 24),
        ("size of the room for an index", place(b"JUNK") + 5),
        ("name of the second list of a stream", sound),
        ("size of the second list of a stream", sound + 5),
        ("format of the sound", sound + 84),
        ("stream of a picture", chunk(b"00dc") + 1),
        ("letters of a picture", chunk(b"00dc") + 2),
        ("letters of a chunk of sound", chunk(b"01wb") + 3),
        ("size of a picture", chunk(b"00dc") + 5),
        ("place of the first chunk in the index", index + 8),
        ("stream of an entry of the index", index + 16 * 9 + 1),
        ("size of an entry of the index", index + 16 * 20 + 13),
        ("size of the last entry of the index", data.len() - 3),
    ];
    costs_nothing(&data, 25, &fields);
}

/// Where the tags of a kind begin.
fn tags(data: &[u8], kind: u8) -> Vec<usize> {
    const FILE_HEADER: usize = 13;
    const HEADER: usize = 11;
    const TAIL: usize = 4;
    let next = |&start: &usize| {
        let size = u32::from_be_bytes([0, data[start + 1], data[start + 2], data[start + 3]]) as usize;
        Some(start + HEADER + size + TAIL).filter(|&next| next < data.len())
    };
    let starts = std::iter::successors(Some(FILE_HEADER), next);
    starts.filter(|&start| data[start] == kind).collect()
}

#[test]
fn of_flash() {
    let data = read("flv/audio_aac.flv");
    let (sound, video) = (tags(&data, 8), tags(&data, 9));
    let fields = [
        ("place of the first tag", 7),
        ("kind of the settings of the pictures", video[0]),
        ("codec of the settings of the pictures", video[0] + 11),
        ("settings that become a picture", video[0] + 12),
        ("version of the settings", video[0] + 16),
        ("length in the settings", video[0] + 22),
        ("mark of the settings of the sound", sound[0] + 11),
        ("kind of a packet of sound", sound[5]),
        ("size of a packet of sound", sound[5] + 3),
        ("stream of a packet of sound", sound[5] + 9),
        ("mark of a packet of sound", sound[5] + 11),
        ("sound that becomes settings", sound[1] + 12),
        ("mark of the last packet of sound", sound[sound.len() - 1] + 11),
        ("size behind a picture", video[7] - 2),
        ("kind of a picture", video[6]),
        ("size of a picture", video[6] + 2),
        ("codec of a picture", video[6] + 11),
        ("picture that becomes settings", video[6] + 12),
    ];
    costs_nothing(&data, 25, &fields);
}

#[test]
fn times_of_flash_are_those_of_the_neighbours() {
    let times = |data: &[u8]| {
        let mut demuxer = vidia::containers::open(data, Limits::default(), &Cancel::default()).unwrap();
        let packets = std::iter::from_fn(|| demuxer.next_packet().unwrap());
        packets.map(|packet| (packet.track, packet.pts)).collect::<Vec<_>>()
    };
    let data = read("flv/audio_aac.flv");
    let whole = times(&data);
    for tag in [tags(&data, 8)[9], tags(&data, 9)[9]] {
        for (field, mask) in [(5, 0x01), (5, 0xFF), (4, 0x01), (7, 0x80), (7, 0xFF)] {
            let mut broken = data.clone();
            broken[tag + field] ^= mask;
            let verdict = check(&broken, &CheckOptions::default()).unwrap().verdict;
            assert_eq!(verdict, Verdict::Damaged, "{field} {mask:#x}");
            assert!(times(&fixed(&broken).output.to_bytes()) == whole, "{field} {mask:#x}");
        }
    }
}

/// The few pictures that are left of a short file have large gaps between them.
#[test]
fn gaps_are_no_wrong_times() {
    let data = read("hevc/lossless.mp4");
    let options = RepairOptions {
        references: vec![Reference::new(&data, Limits::default()).unwrap()],
        only_known_settings: true,
        only_whole: true,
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
