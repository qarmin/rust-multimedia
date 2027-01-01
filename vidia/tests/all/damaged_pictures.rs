//! Damaged pictures in a repaired file, and the gaps between them.
#![cfg(all(feature = "repair", feature = "containers", feature = "codecs"))]

use std::{fs, ops::Range, path::Path, time::Duration};

use vidia::{
    Cancel, Limits,
    check::{CheckOptions, Verdict, check},
    containers,
    media::Packet,
    repair::{Outcome, RepairOptions, Repaired, repair},
};

use crate::repair::read;

const LONGEST_GAP: f64 = 1.5;
const LONG_GAP: f64 = 3.0;

fn video_of(data: &[u8]) -> (f64, Vec<Packet<'_>>) {
    let mut demuxer = containers::open(data, Limits::default(), &Cancel::default()).unwrap();
    let tracks = &demuxer.info().tracks;
    let video = tracks.iter().find(|track| track.video().is_some()).unwrap();
    let (id, tick) = (video.id, video.time_base.seconds(1));
    let packets = std::iter::from_fn(|| demuxer.next_packet().unwrap());
    (tick, packets.filter(|packet| packet.track == id).collect())
}

fn longest_gap(data: &[u8]) -> f64 {
    let (tick, packets) = video_of(data);
    let mut times: Vec<_> = packets
        .iter()
        .filter(|packet| !packet.data.is_empty())
        .filter_map(|packet| packet.pts.or(packet.dts))
        .collect();
    times.sort_unstable();
    let longest = times.windows(2).map(|pair| pair[1] - pair[0]).max().unwrap();
    longest as f64 * tick
}

pub(crate) fn repaired<'a>(data: &'a [u8], options: &RepairOptions) -> Repaired<'a> {
    match repair(data, options).unwrap() {
        Outcome::Repaired(result) => *result,
        other => panic!("{other:?}"),
    }
}

fn whole() -> RepairOptions {
    RepairOptions {
        only_whole: true,
        ..RepairOptions::default()
    }
}

/// Bytes in the middle of the data of a packet.
fn spoil(data: &mut [u8], packet: &Range<usize>) {
    const DAMAGED: usize = 24;
    let middle = packet.start + packet.len() / 2;
    data[middle..middle + DAMAGED].fill(0x55);
}

pub(crate) fn places(data: &[u8]) -> Vec<(bool, Range<usize>)> {
    let place = |packet: &Packet<'_>| packet.offset as usize..packet.offset as usize + packet.data.len();
    let (_, packets) = video_of(data);
    packets.iter().map(|packet| (packet.key, place(packet))).collect()
}

#[test]
fn damaged_pictures_stay_unless_only_whole_ones_are_wanted() {
    for name in [
        "h264/main_cabac_b.mp4",
        "hevc/open_gop.mp4",
        "similar/first_mirrored.mkv",
    ] {
        let mut data = read(name);
        let places = places(&data);
        spoil(&mut data, &places[places.len() / 2].1);
        let all = repaired(&data, &RepairOptions::default());
        assert_eq!(all.frames_lost, all.frames_flawed, "{name}");
        assert!(all.frames_flawed > 0 && !all.verified, "{name}");
        let output = all.output.to_bytes();
        assert_eq!(video_of(&output).1.len(), places.len(), "{name}");
        let few = repaired(&data, &whole());
        assert_eq!((few.frames_kept, few.verified), (all.frames_kept, true), "{name}");
        assert!(few.output.len() < all.output.len(), "{name}");
    }
}

#[test]
fn only_pictures_that_show_something_are_better_than_none() {
    for (name, count_without_beginning) in [
        ("h264/main_cabac_b.mp4", 0),
        ("hevc/main10.mp4", 0),
        ("hevc/main.mp4", 9),
    ] {
        let original = read(name);
        let places = places(&original);
        assert!(places[0].0, "{name}");
        let first = &places[0].1;
        let shown = |from: usize| {
            let mut data = original.clone();
            data[from..first.end].fill(0x55);
            match repair(&data, &RepairOptions::default()).unwrap() {
                Outcome::Repaired(result) => {
                    assert!(result.frames_flawed > 0 && !result.verified, "{name}");
                    video_of(&result.output.to_bytes()).1.len()
                }
                _ => 0,
            }
        };
        assert_eq!(shown(first.end - first.len() / 20), places.len(), "{name}");
        assert_eq!(shown(first.start + first.len() / 3), count_without_beginning, "{name}");
    }
    let mut data = read("h264/main_cabac_b.mp4");
    let first = places(&data)[0].1.clone();
    data[first.end - first.len() / 20..first.end].fill(0x55);
    assert!(matches!(repair(&data, &whole()).unwrap(), Outcome::Unrecoverable(_)));
}

#[test]
fn groups_of_mpeg_that_show_nothing_are_left_out() {
    for name in [
        "mpeg2/simple.mkv",
        "mpeg2/bidirectional.mp4",
        "mpeg4/simple.avi",
        "mpeg4/quarter_samples.mkv",
        "h263/sorenson.flv",
    ] {
        let original = read(name);
        let places = places(&original);
        let first = &places[0].1;
        let second_key = 1 + places[1..].iter().position(|(key, _)| *key).unwrap();
        let repaired_from = |from: usize| {
            let mut data = original.clone();
            data[from..first.end].fill(0x55);
            let result = repaired(&data, &RepairOptions::default());
            (result.frames_kept, result.frames_flawed)
        };
        let slightly = repaired_from(first.end - first.len() / 20);
        assert!(slightly.1 as usize >= second_key, "{name}");
        let badly = repaired_from(first.start + first.len() / 8);
        assert!(slightly.0 > 0, "{name}");
        assert_eq!(badly, (slightly.0, 0), "{name}");
    }
}

#[test]
fn packets_without_any_picture_are_left_out() {
    let mut data = read("hevc/open_gop.mp4");
    let places = places(&data);
    let lost = places[places.len() / 2].1.clone();
    data[lost].fill(0xFF);
    let result = repaired(&data, &RepairOptions::default());
    assert_eq!(video_of(&result.output.to_bytes()).1.len(), places.len() - 1);
}

#[test]
fn long_gaps_shrink_to_a_second() {
    for name in [
        "similar/second.mp4",
        "similar/first_mirrored.mkv",
        "similar/second_square.avi",
    ] {
        let mut data = read(name);
        let places = places(&data);
        let first = places.len() * 3 / 10;
        let last_key = places.iter().rposition(|(key, _)| *key).unwrap();
        data[places[first].1.start..places[last_key - 1].1.end].fill(0);
        let left = repaired(
            &data,
            &RepairOptions {
                keep_gaps: true,
                ..RepairOptions::default()
            },
        );
        assert_eq!(left.time_taken_out, Duration::ZERO, "{name}");
        assert!(longest_gap(&left.output.to_bytes()) > LONG_GAP, "{name}");
        let shorter = repaired(&data, &RepairOptions::default());
        assert!(shorter.time_taken_out.as_secs_f64() > LONG_GAP - 1.0, "{name}");
        assert!(longest_gap(&shorter.output.to_bytes()) < LONGEST_GAP, "{name}");
        assert_eq!(shorter.frames_kept, left.frames_kept, "{name}");
    }
}

/// Other decoders refuse pictures of HEVC that lack a reference and show in green what is lost, so nothing of it may be left.
#[cfg(feature = "check")]
#[test]
fn damaged_pictures_of_hevc_decode_without_an_error() {
    const HEADER_BYTES: usize = 8;
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/hevc");
    let samples = fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path());
    let mut damaged_keys = 0;
    for path in samples.filter(|path| path.extension().is_some_and(|extension| extension == "mp4")) {
        let original = fs::read(&path).unwrap();
        let places = places(&original);
        for (damaged, is_lost) in [0, 1, places.len() / 2]
            .into_iter()
            .flat_map(|place| [(place, false), (place, true)])
        {
            let name = format!("{} {damaged} {is_lost}", path.display());
            let mut data = original.clone();
            let place = places[damaged].1.clone();
            if is_lost {
                data[place.start + HEADER_BYTES..place.end].fill(0);
            } else {
                spoil(&mut data, &place);
            }
            let Outcome::Repaired(result) = repair(&data, &RepairOptions::default()).unwrap() else {
                assert_eq!(damaged, 0, "{name}");
                continue;
            };
            damaged_keys += usize::from(damaged == 0 && !is_lost);
            assert!(!result.verified || result.frames_flawed == 0, "{name}");
            let report = check(&result.output.to_bytes(), &CheckOptions::default()).unwrap();
            assert_eq!(report.verdict, Verdict::Intact, "{name}: {:?}", report.problems);
        }
    }
    assert!(damaged_keys > 5);
}
