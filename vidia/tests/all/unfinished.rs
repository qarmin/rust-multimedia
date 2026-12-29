//! Recordings whose program ended before it wrote the length into the header.
#![cfg(all(feature = "repair", feature = "containers", feature = "codecs"))]

use std::{fs, time::Duration};

use vidia::{
    Cancel, Limits,
    check::{CheckOptions, Depth, ProblemKind, Verdict, check},
    containers,
    media::MediaInfo,
    repair::{Outcome, RepairOptions, repair},
};

use crate::support::{UNFINISHED, corpus};

const MKV: &str = "mkv/audio.mkv";
const MKV_DURATION: &[u8] = &[0x44, 0x89, 0x88];
/// The name of the description, its size and the start of its checksum.
const MKV_INFO: &[u8] = &[0x15, 0x49, 0xa9, 0x66, 0xa6, CHECKSUM];
const MKV_CUES: &[u8] = &[0x1c, 0x53, 0xbb, 0x6b];
const MKV_SEGMENT: &[u8] = &[0x18, 0x53, 0x80, 0x67];
const VOID: u8 = 0xec;
const CHECKSUM: u8 = 0xbf;
const UNKNOWN_SIZE: [u8; 8] = [1, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff];
/// All samples here are that long.
const LENGTH: Duration = Duration::from_secs(1);

fn read(name: &str) -> Vec<u8> {
    fs::read(corpus().join(name)).unwrap()
}

/// Where the first of these bytes ends.
fn behind(file: &[u8], bytes: &[u8]) -> usize {
    file.windows(bytes.len()).position(|window| window == bytes).unwrap() + bytes.len()
}

fn put(file: &mut [u8], at: usize, bytes: &[u8]) {
    file[at..at + bytes.len()].copy_from_slice(bytes);
}

/// A finished file with another length in its header.
fn mkv_with_length(name: &str, milliseconds: f64) -> Vec<u8> {
    let mut file = read(name);
    let info = behind(&file, MKV_INFO);
    file[info - 1] = VOID;
    let at = behind(&file, MKV_DURATION);
    put(&mut file, at, &milliseconds.to_be_bytes());
    file
}

/// As a program leaves it that is killed while it writes.
fn killed_mkv(name: &str, milliseconds: f64) -> Vec<u8> {
    let mut file = mkv_with_length(name, milliseconds);
    let cues = file.windows(4).rposition(|window| window == MKV_CUES).unwrap();
    file.truncate(cues);
    let at = behind(&file, MKV_SEGMENT);
    put(&mut file, at, &UNKNOWN_SIZE);
    file
}

fn flv_with_length(seconds: f64) -> Vec<u8> {
    let mut file = read("flv/audio_aac.flv");
    let at = behind(&file, b"duration\0");
    put(&mut file, at, &seconds.to_be_bytes());
    file
}

/// Without counts and index, with the sizes of an empty file and without the speed of the sound, as `GStreamer` leaves it.
fn killed_avi() -> Vec<u8> {
    const COUNT_IN_MAIN: usize = 4 + 16;
    let mut file = read("avi/audio_mp3.avi");
    let index = file.windows(4).rposition(|window| window == b"idx1").unwrap();
    file.truncate(index);
    let movie = behind(&file, b"movi");
    put(&mut file, 4, &(movie as u32 - 8).to_le_bytes());
    put(&mut file, movie - 8, &4_u32.to_le_bytes());
    let main = behind(&file, b"avih");
    put(&mut file, main + COUNT_IN_MAIN, &[0; 4]);
    for (kind, fields) in [(b"vids", 28..36), (b"auds", 20..36)] {
        let header = behind(&file, kind) - 4;
        file[header + fields.start..header + fields.end].fill(0);
    }
    file
}

fn unfinished_files() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("live", read(UNFINISHED)),
        ("zero", mkv_with_length(MKV, 0.0)),
        ("no number", mkv_with_length(MKV, f64::NAN)),
        ("killed at zero", killed_mkv(MKV, 0.0)),
        ("killed", killed_mkv(MKV, 33_300.0)),
        ("flv", flv_with_length(33.3)),
        ("avi", killed_avi()),
    ]
}

/// The description, and track, time and data of all packets, each track by itself.
fn content(data: &[u8]) -> (MediaInfo, Vec<(u32, i64, Vec<u8>)>) {
    let mut demuxer = containers::open(data, Limits::default(), &Cancel::default()).unwrap();
    let info = demuxer.info().clone();
    let mut packets = Vec::new();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        let track = info.tracks.iter().find(|track| track.id == packet.track).unwrap();
        let base = track.time_base;
        let milliseconds = (base.seconds(packet.pts.unwrap()) * 1000.0).round() as i64;
        packets.push((packet.track, milliseconds, packet.data.into_owned()));
    }
    packets.sort_by_key(|&(track, ..)| track);
    (info, packets)
}

#[test]
fn a_recording_without_the_right_length_is_damaged() {
    for (name, file) in unfinished_files() {
        for depth in [Depth::Structure, Depth::Full] {
            let options = CheckOptions {
                depth,
                ..CheckOptions::default()
            };
            let report = check(&file, &options).unwrap();
            assert_eq!(report.verdict, Verdict::Damaged, "{name}");
            let mut kinds: Vec<_> = report.problems.iter().map(|problem| problem.kind).collect();
            if name == "avi" {
                // the missing index is announced in the header
                kinds.retain(|&kind| kind != ProblemKind::Structure);
            }
            assert_eq!(kinds, [ProblemKind::Length], "{name}: {report:?}");
        }
    }
}

#[test]
fn a_length_that_is_nearly_right_is_no_damage() {
    let files = [
        mkv_with_length(MKV, 900.0),
        mkv_with_length(MKV, 33_300.0),
        killed_mkv(MKV, 1000.0),
        flv_with_length(0.0),
        flv_with_length(1.5),
    ];
    for file in files {
        let report = check(&file, &CheckOptions::default()).unwrap();
        assert_eq!(report.verdict, Verdict::Intact, "{report:?}");
    }
}

#[test]
fn a_repaired_recording_has_its_length_and_all_packets() {
    for (name, file) in unfinished_files() {
        let result = match repair(&file, &RepairOptions::default()).unwrap() {
            Outcome::Repaired(result) => result.output.to_bytes().into_owned(),
            other => panic!("{name}: {other:?}"),
        };
        let (info, packets) = content(&result);
        assert!(
            info.duration.unwrap().abs_diff(LENGTH) < Duration::from_millis(100),
            "{name}: {info:?}"
        );
        assert_eq!(packets, content(&file).1, "{name}");
        let again = repair(&result, &RepairOptions::default()).unwrap();
        assert!(matches!(again, Outcome::Intact), "{name}: {again:?}");
    }
}

#[test]
fn an_avi_file_gets_back_the_speed_of_its_sound() {
    let old = content(&read("avi/audio_mp3.avi"));
    let file = killed_avi();
    let Outcome::Repaired(result) = repair(&file, &RepairOptions::default()).unwrap() else {
        panic!("not repaired");
    };
    let new = content(&result.output.to_bytes());
    assert_eq!(new.1, old.1);
    let base = |info: &MediaInfo| info.tracks[1].time_base.seconds(1);
    assert!((base(&new.0) - base(&old.0)).abs() < 1e-9);
}

/// The sound begins earlier than the only picture, at whose time the file ends.
#[test]
fn a_recording_of_one_picture_gets_a_length() {
    /// Kind, size and track, time and flags.
    const BLOCK_HEADER: usize = 1 + 2 + 4;
    const BLOCK: u8 = 0xa3;
    let mut file = killed_mkv("mkv/audio_opus.mkv", 0.0);
    let places = {
        let mut demuxer = containers::open(&file, Limits::default(), &Cancel::default()).unwrap();
        [(); 3].map(|()| {
            let packet = demuxer.next_packet().unwrap().unwrap();
            packet.offset as usize..packet.offset as usize + packet.data.len()
        })
    };
    let [_, second_picture, sound] = places;
    let block = &mut file[second_picture.start - BLOCK_HEADER];
    assert_eq!(std::mem::replace(block, VOID), BLOCK);
    file.truncate(sound.end);
    let Outcome::Repaired(result) = repair(&file, &RepairOptions::default()).unwrap() else {
        panic!("not repaired");
    };
    let new = result.output.to_bytes();
    let report = check(&new, &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Intact, "{report:?}");
    let (info, packets) = content(&new);
    assert_eq!(packets.len(), 2);
    assert_eq!(info.duration, Some(Duration::from_millis(40)));
}

#[cfg(feature = "mpegts")]
#[test]
fn half_a_frame_at_the_end_of_a_transport_stream_is_left_out() {
    const TS_PACKET: usize = 188;
    let sound = |file: &[u8]| {
        let mut demuxer = containers::open(file, Limits::default(), &Cancel::default()).unwrap();
        let mut tracks = demuxer.info().tracks.iter();
        let track = tracks.find(|track| track.video().is_none()).unwrap().id;
        let packets = std::iter::from_fn(|| demuxer.next_packet().transpose());
        let of_track = packets.flatten().filter(|packet| packet.track == track);
        of_track
            .map(|packet| (packet.offset as usize, packet.data.into_owned()))
            .collect::<Vec<_>>()
    };
    let file = read("mpegts/h264_open_gop.ts");
    let whole = sound(&file);
    let (offset, data) = &whole[whole.len() / 2];
    let cut = &file[..(offset / TS_PACKET + 1) * TS_PACKET];
    let half = sound(cut).pop().unwrap().1;
    let frame = frame_length(data);
    assert!(half.len() > frame && half.len() < frame + frame_length(&data[frame..]));

    let Outcome::Repaired(result) = repair(cut, &RepairOptions::default()).unwrap() else {
        panic!("not repaired");
    };
    let mut repaired = Vec::new();
    result.output.write_to(&mut repaired).unwrap();
    let kept = sound(&repaired);
    assert_eq!(kept.len(), whole.len() / 2 + 1);
    assert_eq!(kept.last().unwrap().1, data[..frame]);
}

/// Of the header of ADTS.
#[cfg(feature = "mpegts")]
fn frame_length(data: &[u8]) -> usize {
    usize::from(data[3] & 3) << 11 | usize::from(data[4]) << 3 | usize::from(data[5] >> 5)
}
