//! The decoder of widoe must show what the encoder reconstructed, to the last sample.

use super::{AnyEncoder, Av1Encoder};
use crate::{
    encoders::{
        common::{EncoderConfig, Quality, Rate, Speed, VideoEncoder},
        testing::{SCENES, SIZES, Subject, deepened, scenes},
    },
    media::VideoCodec,
};

fn subject() -> Subject<Av1Encoder, impl Fn(EncoderConfig) -> Av1Encoder, impl Fn(&mut Av1Encoder) -> Vec<u8>> {
    Subject {
        codec: VideoCodec::Av1,
        make: |config| Av1Encoder::new(config),
        reconstruction: |encoder| any!(&mut encoder.encoder, encoder => encoder.next_shown()).unwrap_or_default(),
    }
}

#[test]
fn every_scene_and_size() {
    subject().check_all(&SIZES);
}

#[test]
fn wide_and_high() {
    subject().check_wide();
}

#[test]
fn frame_rates() {
    subject().check_frame_rates();
}

#[test]
fn every_quality() {
    subject().check_qualities();
}

#[test]
fn every_speed() {
    subject().check_speeds();
}

#[test]
fn bit_rates() {
    subject().check_bit_rates();
}

#[test]
fn colors() {
    subject().check_colors(true);
}

#[test]
fn threads_change_nothing() {
    subject().check_threads();
}

/// Several rows of superblocks with incomplete ones, whose probabilities depend on all superblocks before them.
#[test]
fn incomplete_superblocks() {
    let mut config = EncoderConfig::new(228, 300, 25);
    config.rate = Quality::nearest(80).into();
    subject().check(config, "parts", scenes::parts, 3);
}

fn deep(config: EncoderConfig) -> EncoderConfig {
    EncoderConfig {
        bit_depth: 10,
        ..config
    }
}

#[test]
fn ten_bits() {
    for (name, scene) in SCENES {
        for speed in Speed::ALL {
            for quality in [1, 30, 60, 90, 100] {
                let mut config = deep(EncoderConfig::new(131, 66, 25));
                config.rate = Quality::nearest(quality).into();
                config.speed = speed;
                config.keyframe_interval = 6;
                subject().check(config, name, scene, 8);
            }
        }
        for bitrate in [1, 100_000, u32::MAX] {
            let mut config = deep(EncoderConfig::new(50, 34, 25));
            config.rate = Rate::Bitrate(bitrate);
            subject().check(config, name, scene, 8);
        }
    }
}

#[test]
fn depths_are_not_mixed() {
    let shallow = scenes::moving(48, 32, 0);
    let mut picture = deepened(&shallow, 10);
    let config = EncoderConfig::new(48, 32, 25);
    assert!(Av1Encoder::new(config).send_deep(&picture).is_err());
    let mut encoder = Av1Encoder::new(deep(config));
    assert!(encoder.send(&shallow).is_err());
    encoder.send_deep(&picture).unwrap();
    picture.planes[1][3] = 1024;
    assert!(encoder.send_deep(&picture).is_err());
}
