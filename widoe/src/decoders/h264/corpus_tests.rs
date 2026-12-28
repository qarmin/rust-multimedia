//! Every sample of this decoder in `tests/corpus` against ffmpeg.

#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "a panic is how a test fails"
)]

use std::{fs, iter};

use crate::{
    Limits, codecs, containers,
    decoders::{
        h264::{H264Decoder, H264Follower, H264Planner},
        testing::{Maker, Planning},
    },
    media::{Frame, VideoCodec},
};

/// Decodes a file from one of its packets on, without any error.
fn decode_from(file: &[u8], first_packet: usize) -> Vec<Frame> {
    let mut demuxer = containers::open(file, Limits::default(), &crate::Cancel::default()).unwrap();
    let mut decoder = codecs::open(&demuxer.info().tracks[0], Limits::default(), &crate::Cancel::default()).unwrap();
    let mut frames = Vec::new();
    let packets = iter::from_fn(|| demuxer.next_packet().unwrap());
    for packet in packets.skip(first_packet) {
        decoder.send(&packet).unwrap();
        frames.extend(iter::from_fn(|| decoder.receive()));
    }
    decoder.flush().unwrap();
    frames.extend(iter::from_fn(|| decoder.receive()));
    frames
}

#[test]
fn threads_change_nothing_about_damaged_samples() {
    crate::decoders::testing::check_damage_on_threads(VideoCodec::H264);
}

#[test]
fn samples_match_ffmpeg() {
    crate::decoders::testing::check_codecs(&[VideoCodec::H264]);
}

#[test]
fn recording_that_begins_between_key_pictures_is_no_damage() {
    let file = fs::read(crate::decoders::testing::corpus().join("h264/zerolatency_refresh.mp4")).unwrap();
    let all = decode_from(&file, 0);
    let cut = decode_from(&file, 1);
    assert_eq!(cut.len(), all.len() - 1);
    assert!(cut[0].damaged && cut[0].planes != all[1].planes);
    for (frame, expected) in cut.iter().zip(&all[1..]) {
        assert!(
            frame.damaged || frame.planes == expected.planes,
            "incomplete without a mark"
        );
    }
    assert!(!cut.last().unwrap().damaged, "the refresh is not over");
}

#[test]
fn pictures_that_nobody_needs_change_nothing() {
    const SPARED: f64 = 0.2;
    let maker = Maker {
        follower: |track| Box::new(H264Follower::new(&track.codec_config, Limits::default()).unwrap()),
        decoder: |track| Box::new(H264Decoder::new(&track.codec_config, Limits::default()).unwrap()),
    };
    crate::decoders::testing::check_needs(VideoCodec::H264, maker, SPARED);
}

#[test]
fn hardware_would_show_the_same_pictures() {
    let planning = Planning {
        planner: |track| H264Planner::new(&track.codec_config, Limits::default()).unwrap(),
        decoder: |track| Box::new(H264Decoder::new(&track.codec_config, Limits::default()).unwrap()),
        surfaces: |job| {
            let references = job.references.iter().map(|frame| frame.surface);
            (job.surface, references.collect())
        },
    };
    crate::decoders::testing::check_planner(VideoCodec::H264, &planning);
}
