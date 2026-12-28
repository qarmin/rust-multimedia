//! Every sample of this decoder in `tests/corpus` against ffmpeg.

use crate::{
    Limits,
    decoders::{
        av1::{Av1Decoder, Av1Follower, Av1Planner},
        testing::{Maker, Planning},
    },
    media::VideoCodec,
};

#[test]
fn samples_match_ffmpeg() {
    crate::decoders::testing::check_codecs(&[VideoCodec::Av1]);
}

#[test]
fn damage_gives_the_same_on_threads() {
    crate::decoders::testing::check_damage_on_threads(VideoCodec::Av1);
}

#[test]
fn frames_that_nobody_needs_change_nothing() {
    const SPARED: f64 = 0.2;
    let maker = Maker {
        follower: |track| Box::new(Av1Follower::new(&track.codec_config)),
        decoder: |track| Box::new(Av1Decoder::new(&track.codec_config, Limits::default()).unwrap()),
    };
    crate::decoders::testing::check_needs(VideoCodec::Av1, maker, SPARED);
}

#[test]
fn hardware_would_show_the_same_pictures() {
    let planning = Planning {
        planner: |track| Av1Planner::new(&track.codec_config, Limits::default()),
        decoder: |track| Box::new(Av1Decoder::new(&track.codec_config, Limits::default()).unwrap()),
        surfaces: |job| (job.surface, job.stored.into_iter().flatten().collect()),
    };
    crate::decoders::testing::check_planner(VideoCodec::Av1, &planning);
}
