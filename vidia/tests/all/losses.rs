//! Pictures that damage takes away without a trace in the pictures around them.
#![cfg(all(feature = "repair", feature = "containers", feature = "codecs"))]

use vidia::{
    Cancel, Limits, Threads, containers,
    repair::{Outcome, RepairOptions, repair},
};

use crate::repair::{assert_faithful, fixed, read};

const SECTOR: usize = 512;

fn wiped(original: &[u8], start: usize, length: usize) -> Vec<u8> {
    let mut data = original.to_vec();
    let end = (start + length).min(data.len());
    data[start..end].fill(0);
    data
}

#[test]
fn no_picture_shows_what_wiped_sectors_took() {
    const PLACES: usize = 13;
    for name in [
        "flv/audio_aac.flv",
        "mpegps/mpeg2.vob",
        "mpegps/mpeg1.mpg",
        "avi/audio_mp3.avi",
        "asf/mpeg4.asf",
        "asf/h264.wmv",
        "vp8/good.webm",
        "vp9/profile0.webm",
        "ogg/theora.ogv",
        "mpeg2/leading.mkv",
        "mpeg2/interlaced.mkv",
        "mkv/clusters.mkv",
        "mpegts/mpeg2.m2ts",
    ] {
        let original = read(name);
        for place in 1..PLACES {
            let start = original.len() * place / PLACES / SECTOR * SECTOR;
            for sectors in [1, 12] {
                let data = wiped(&original, start, sectors * SECTOR);
                let options = RepairOptions {
                    threads: Threads::new(4),
                    only_whole: true,
                    ..RepairOptions::default()
                };
                if let Outcome::Repaired(result) = repair(&data, &options).unwrap() {
                    assert_faithful(&format!("{name} {start} {sectors}"), &original, &result);
                }
            }
        }
    }
}

#[test]
fn packets_of_asf_are_found_behind_missing_and_added_bytes() {
    const PIECE: usize = 300;
    const MOST_LOST: u64 = 13;
    let original = read("asf/mpeg4.asf");
    let place = original.len() / 2;
    let whole = 25;
    let missing = [&original[..place], &original[place + PIECE..]].concat();
    let added = [&original[..place], &[0x55; PIECE], &original[place..]].concat();
    for (name, data) in [("missing", missing), ("added", added)] {
        let result = fixed(&data);
        assert!(
            result.frames_kept + MOST_LOST >= whole,
            "{name}: {}",
            result.frames_kept
        );
        assert_faithful(name, &original, &result);
    }
}

/// Packets of the first track, by the place and the bytes of each.
fn packets_of(data: &[u8]) -> Vec<(u64, Vec<u8>)> {
    let mut demuxer = containers::open(data, Limits::default(), &Cancel::default()).unwrap();
    let track = demuxer.info().tracks[0].id;
    let mut packets = Vec::new();
    loop {
        match demuxer.next_packet() {
            Ok(Some(packet)) if packet.track == track => packets.push((packet.offset, packet.data.into_owned())),
            Ok(Some(_)) | Err(_) => {}
            Ok(None) => return packets,
        }
    }
}

#[test]
fn the_last_packet_of_asf_is_read_as_far_as_it_goes() {
    const STEP: usize = 997;
    let original = read("asf/mpeg4.asf");
    let whole = packets_of(&original);
    for cut in (original.len() / 3..original.len()).step_by(STEP) {
        let started = whole.iter().filter(|(place, _)| (*place as usize) < cut).count();
        let found = packets_of(&original[..cut]);
        assert!(found.len() + 1 >= started, "{cut}: {} of {started}", found.len());
        assert_eq!(found, whole[..found.len()]);
    }
}

#[test]
fn the_end_of_asf_is_read_when_more_is_missing_than_its_header_is_long() {
    const PIECE: usize = 5000;
    let original = read("asf/mpeg4.asf");
    let place = original.len() / 2;
    let data = [&original[..place], &original[place + PIECE..]].concat();
    let last = packets_of(&original).pop().map(|(_, data)| data);
    assert_eq!(packets_of(&data).pop().map(|(_, data)| data), last);
}

#[test]
fn tags_of_flv_are_found_behind_the_header_of_a_transfer() {
    let original = read("flv/audio_aac.flv");
    let data = [b"HTTP/1.1 200 OK\r\nContent-Type: video/x-flv\r\n\r\n", &original[..]].concat();
    let result = fixed(&data);
    assert_eq!((result.frames_lost, result.sound_lost), (0, Some(0)));
    assert!(result.frames_kept > 0 && result.other_packets > 0);
    assert_faithful("flv", &original, &result);
}

#[test]
fn pictures_of_flv_come_back_without_the_settings_in_front_of_them() {
    const START: usize = 1024;
    let original = read("flv/audio_aac.flv");
    let data = wiped(&original, 0, START);
    let result = fixed(&data);
    assert!(result.frames_kept > 0 && result.has_guessed_settings);
    assert_faithful("flv", &original, &result);
}
