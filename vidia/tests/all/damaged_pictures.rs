//! Damaged pictures in a repaired file, and the gaps between them.
#![cfg(all(feature = "repair", feature = "containers", feature = "codecs"))]

use std::{ops::Range, time::Duration};

use vidia::{
    Cancel, Limits, containers,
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

fn repaired<'a>(data: &'a [u8], options: &RepairOptions) -> Repaired<'a> {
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

fn places(data: &[u8]) -> Vec<(bool, Range<usize>)> {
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
fn a_file_without_any_whole_picture_is_better_than_none() {
    let mut data = read("h264/main_cabac_b.mp4");
    let places = places(&data);
    for (_, place) in places.iter().filter(|(key, _)| *key) {
        spoil(&mut data, place);
    }
    let result = repaired(&data, &RepairOptions::default());
    assert!(result.frames_kept == 0 && result.frames_flawed > 0 && !result.verified);
    assert!(matches!(repair(&data, &whole()).unwrap(), Outcome::Unrecoverable(_)));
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
