//! Whole pictures behind a damaged one that others need.
#![cfg(all(feature = "repair", feature = "containers", feature = "codecs"))]

use vidia::{Cancel, Limits, containers};

use crate::repair::{assert_faithful, fixed, read};

const DAMAGED_BYTES: usize = 6;

#[test]
fn pictures_that_do_not_use_what_is_lost_are_kept() {
    for (name, damaged, kept) in [
        ("h264/high_8x8dct_cabac.mp4", 9, 11),
        ("h264/many_references.mp4", 14, 48),
        ("similar/second.mp4", 27, 89),
        ("similar/second_square.avi", 5, 87),
        ("similar/first_half.mp4", 52, 89),
        ("similar/first_mirrored.mkv", 7, 78),
    ] {
        let original = read(name);
        let mut demuxer = containers::open(&original, Limits::default(), &Cancel::default()).unwrap();
        let tracks = &demuxer.info().tracks;
        let video = tracks.iter().find(|track| track.video().is_some()).unwrap().id;
        let packets = std::iter::from_fn(|| demuxer.next_packet().unwrap());
        let packet = packets.filter(|packet| packet.track == video).nth(damaged).unwrap();
        assert!(!packet.key, "{name}");
        let middle = packet.offset as usize + packet.data.len() / 2;
        let mut data = original.clone();
        for byte in &mut data[middle..middle + DAMAGED_BYTES] {
            *byte = !*byte;
        }
        let result = fixed(&data);
        assert_faithful(name, &original, &result);
        assert!(result.verified, "{name}");
        assert_eq!(result.frames_kept, kept, "{name}");
        assert!(
            result.frames_flawed > 0 && result.frames_lost >= result.frames_flawed,
            "{name}"
        );
    }
}
