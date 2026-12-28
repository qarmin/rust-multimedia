//! The decoder of vidia must show what the encoder reconstructed, to the last sample.

use super::{AnyEncoder, Vp9Encoder};
use crate::{
    encoders::{
        common::{EncoderConfig, Quality, Rate, Speed, VideoEncoder},
        testing::{SCENES, SIZES, Subject, deepened, scenes},
    },
    media::VideoCodec,
};

fn subject() -> Subject<Vp9Encoder, impl Fn(EncoderConfig) -> Vp9Encoder, impl Fn(&mut Vp9Encoder) -> Vec<u8>> {
    Subject {
        codec: VideoCodec::Vp9,
        make: |config| Vp9Encoder::new(config).unwrap(),
        reconstruction: |encoder| any!(&mut encoder.frames, encoder => encoder.next_shown()).unwrap_or_default(),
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
fn threads_change_nothing() {
    subject().check_threads();
}

#[test]
fn colors() {
    subject().check_colors(true);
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

/// Coefficients beyond the range of 8 bits and several tiles.
#[test]
fn ten_bits_at_every_quality_and_wide() {
    for quality in 1..=100 {
        let mut config = deep(EncoderConfig::new(34, 18, 25));
        config.rate = Quality::nearest(quality).into();
        subject().check(config, "noise", scenes::noise_and_flat, 4);
        subject().check(config, "checkerboard", scenes::checkerboard, 4);
    }
    subject().check(deep(EncoderConfig::new(1300, 16, 25)), "moving", scenes::moving, 3);
}

#[test]
fn other_depths_and_large_samples_are_refused() {
    let picture = scenes::moving(32, 32, 0);
    let mut encoder = Vp9Encoder::new(EncoderConfig::new(32, 32, 25)).unwrap();
    encoder.send_deep(&deepened(&picture, 10)).unwrap_err();
    let mut encoder = Vp9Encoder::new(deep(EncoderConfig::new(32, 32, 25))).unwrap();
    encoder.send(&picture).unwrap_err();
    let mut brighter = deepened(&picture, 10);
    encoder.send_deep(&brighter).unwrap();
    brighter.planes[1][5] = 1024;
    encoder.send_deep(&brighter).unwrap_err();
}

#[test]
fn settings_for_mp4_tell_depth_and_colors() {
    let config = EncoderConfig::new(32, 32, 25);
    let mut picture = scenes::moving(32, 32, 0);
    (picture.color_codes, picture.full_range) = ([9, 16, 9], true);
    let mut encoder = Vp9Encoder::new(config).unwrap();
    encoder.send(&picture).unwrap();
    assert_eq!(encoder.codec_config(), [0, 41, 0x83, 9, 16, 9, 0, 0]);
    let mut encoder = Vp9Encoder::new(deep(config)).unwrap();
    encoder.send_deep(&deepened(&picture, 10)).unwrap();
    assert_eq!(encoder.codec_config(), [2, 41, 0xA3, 9, 16, 9, 0, 0]);
}
