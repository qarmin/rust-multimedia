//! Every sample of this decoder in `tests/corpus` against ffmpeg.

use std::fs;

use crate::{
    decoders::{
        common::{
            VideoDecoder as _, interrupt,
            limits::{Cancel, Limits},
            media::Packet,
        },
        hevc::{HevcDecoder, HevcFollower, HevcPlanner},
        testing::{Maker, Planning},
    },
    media::VideoCodec,
};

#[test]
fn threads_change_nothing_about_damaged_samples() {
    crate::decoders::testing::check_damage_on_threads(VideoCodec::Hevc);
}

#[test]
fn samples_match_ffmpeg() {
    crate::decoders::testing::check_codecs(&[VideoCodec::Hevc]);
}

/// The threads of the decoder know the flag as well, and nobody waits for a picture that was given up.
#[test]
fn an_unwanted_picture_is_given_up() {
    let path = crate::decoders::testing::corpus().join("bare/main.hevc");
    let stream = fs::read(path).unwrap();
    let packet = Packet {
        track: 0,
        offset: 0,
        pts: None,
        dts: None,
        key: true,
        new_config: None,
        data: stream.into(),
    };
    for threads in [1, 4] {
        let cancel = Cancel::default();
        interrupt::watching(&cancel, || {
            let mut decoder = HevcDecoder::new(&[], Limits::default()).unwrap();
            decoder.set_threads(threads);
            cancel.cancel();
            let sent = decoder.send(&packet);
            assert!(sent.and(decoder.flush()).is_err());
        });
    }
}

#[test]
fn pictures_that_nobody_needs_change_nothing() {
    const SPARED: f64 = 0.2;
    let maker = Maker {
        follower: |track| Box::new(HevcFollower::new(&track.codec_config, Limits::default()).unwrap()),
        decoder: |track| Box::new(HevcDecoder::new(&track.codec_config, Limits::default()).unwrap()),
    };
    crate::decoders::testing::check_needs(VideoCodec::Hevc, maker, SPARED);
}

#[test]
fn hardware_would_show_the_same_pictures() {
    let planning = Planning {
        planner: |track| HevcPlanner::new(&track.codec_config, Limits::default()).unwrap(),
        decoder: |track| Box::new(HevcDecoder::new(&track.codec_config, Limits::default()).unwrap()),
        surfaces: |job| {
            let references = job.references.iter().map(|frame| frame.surface);
            (job.surface, references.collect())
        },
    };
    crate::decoders::testing::check_planner(VideoCodec::Hevc, &planning);
}
