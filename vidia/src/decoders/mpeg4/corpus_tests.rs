//! Every sample of this decoder in `tests/corpus` against ffmpeg.

#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "a panic is how a test fails"
)]

use std::fs;

use crate::{
    Limits, codecs, containers,
    media::{Frame, Plane, VideoCodec},
};

fn decode(file: &[u8]) -> Vec<Frame> {
    let mut demuxer = containers::open(file, Limits::default(), &crate::Cancel::default()).unwrap();
    let mut decoder = codecs::open(&demuxer.info().tracks[0], Limits::default(), &crate::Cancel::default()).unwrap();
    let mut frames = Vec::new();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        decoder.send(&packet).unwrap();
        frames.extend(std::iter::from_fn(|| decoder.receive()));
    }
    decoder.flush().unwrap();
    frames.extend(std::iter::from_fn(|| decoder.receive()));
    frames
}

#[test]
fn samples_match_ffmpeg() {
    crate::decoders::testing::check_codecs(&[
        VideoCodec::Mpeg4Part2,
        VideoCodec::H263,
        VideoCodec::Sorenson,
        VideoCodec::MsMpeg4V2,
        VideoCodec::MsMpeg4V3,
        VideoCodec::Wmv1,
        VideoCodec::Wmv2,
    ]);
}

#[test]
fn header_with_the_time_resolution_of_another_stream_is_read() {
    /// The last five bits of the 16 bit number and three other ones.
    const RESOLUTION_AT: usize = 9;
    const LAYER: [u8; 4] = [0, 0, 1, 0x20];
    let mut file = fs::read(crate::decoders::testing::corpus().join("mpeg4/simple.avi")).unwrap();
    let expected = decode(&file);
    let layers: Vec<_> = file
        .windows(LAYER.len())
        .enumerate()
        .filter_map(|(at, window)| (window == LAYER).then_some(at + RESOLUTION_AT))
        .collect();
    assert!(!layers.is_empty());
    for at in layers {
        assert_eq!(file[at] >> 3, 25);
        file[at] = 5 << 3 | file[at] & 7;
    }
    assert!(decode(&file).iter().eq(&expected), "the pictures differ");
}

#[test]
fn size_of_the_container_counts_when_only_it_fits_the_pictures() {
    /// The upper eight of 13 bits.
    const WIDTH_AT: usize = 10;
    const LAYER: [u8; 4] = [0, 0, 1, 0x20];
    let mut file = fs::read(crate::decoders::testing::corpus().join("mpeg4/simple.avi")).unwrap();
    let expected = decode(&file);
    let layers: Vec<_> = file
        .windows(LAYER.len())
        .enumerate()
        .filter_map(|(at, window)| (window == LAYER).then_some(at + WIDTH_AT))
        .collect();
    assert!(!layers.is_empty());
    for at in layers {
        assert_eq!(file[at], 5);
        file[at] = 4;
    }
    assert!(decode(&file).iter().eq(&expected), "the pictures differ");
}

#[test]
fn only_zeros_may_follow_the_last_macroblock() {
    for name in ["mpeg4/simple.avi", "h263/sorenson.flv"] {
        let file = fs::read(crate::decoders::testing::corpus().join(name)).unwrap();
        let mut demuxer = containers::open(&file, Limits::default(), &crate::Cancel::default()).unwrap();
        let track = demuxer.info().tracks[0].clone();
        let mut decoder = codecs::open(&track, Limits::default(), &crate::Cancel::default()).unwrap();
        while let Some(mut packet) = demuxer.next_packet().unwrap() {
            packet.data.to_mut().extend([0; 100]);
            decoder.send(&packet).unwrap();
            packet.data.to_mut().push(0x55);
            assert!(decoder.send(&packet).is_err(), "{name}");
        }
    }
}

#[test]
fn video_packets_behind_a_damaged_one_are_read() {
    const MARK_BITS_AT_LEAST: [u8; 2] = [0, 0];
    for name in ["mpeg4/video_packets.mp4", "mpeg4/partitioned.mp4"] {
        let file = fs::read(crate::decoders::testing::corpus().join(name)).unwrap();
        let mut demuxer = containers::open(&file, Limits::default(), &crate::Cancel::default()).unwrap();
        let track = demuxer.info().tracks[0].clone();
        let first = |data: &[u8]| {
            let mut packet = containers::open(&file, Limits::default(), &crate::Cancel::default())
                .unwrap()
                .next_packet()
                .unwrap()
                .unwrap();
            packet.data = data.to_vec().into();
            let mut decoder = codecs::open(&track, Limits::default(), &crate::Cancel::default()).unwrap();
            let result = decoder.send(&packet);
            decoder.flush().unwrap();
            (result.is_ok(), decoder.receive().unwrap())
        };
        let mut data = demuxer.next_packet().unwrap().unwrap().data.to_vec();
        let (is_whole, whole) = first(&data);
        assert!(is_whole);
        // behind the start code of the picture only the markers of video packets have that many zeros
        let second = data
            .windows(2)
            .enumerate()
            .skip(8)
            .find(|(_, window)| *window == MARK_BITS_AT_LEAST);
        let second = second.unwrap().0;
        data[second / 2..second / 2 + 8].fill(0xFF);
        let (is_whole, damaged) = first(&data);
        assert!(!is_whole && damaged.damaged, "{name}");
        let (Plane::U8(whole), Plane::U8(damaged)) = (&whole.planes[0], &damaged.planes[0]) else {
            panic!("depth of {name}");
        };
        let half = whole.len() / 2;
        assert!(whole[..half] != damaged[..half], "{name}");
        assert!(whole[half..] == damaged[half..], "{name}");
    }
}
