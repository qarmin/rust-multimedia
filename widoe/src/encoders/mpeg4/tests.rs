//! The decoder of widoe must show what the encoder reconstructed, to the last sample.

use super::Mpeg4Encoder;
use crate::{
    encoders::{
        common::EncoderConfig,
        testing::{SIZES, Subject},
    },
    media::VideoCodec,
};

fn subject(
    reorder: bool,
) -> Subject<Mpeg4Encoder, impl Fn(EncoderConfig) -> Mpeg4Encoder, impl Fn(&mut Mpeg4Encoder) -> Vec<u8>> {
    Subject {
        codec: VideoCodec::Mpeg4Part2,
        make: move |mut config: EncoderConfig| {
            config.reorder = reorder;
            Mpeg4Encoder::new(config).unwrap()
        },
        reconstruction: |encoder| {
            let shown = encoder.last.as_ref().unwrap();
            shown.picture.cropped(encoder.config.width, encoder.config.height)
        },
    }
}

const WAYS: [bool; 2] = [false, true];

#[test]
fn every_scene_and_size() {
    for reorder in WAYS {
        subject(reorder).check_all(&SIZES);
    }
}

#[test]
fn wide_and_high() {
    for reorder in WAYS {
        subject(reorder).check_wide();
    }
}

#[test]
fn frame_rates() {
    for reorder in WAYS {
        subject(reorder).check_frame_rates();
    }
}

#[test]
fn every_quality() {
    for reorder in WAYS {
        subject(reorder).check_qualities();
    }
}

#[test]
fn bit_rates() {
    for reorder in WAYS {
        subject(reorder).check_bit_rates();
    }
}

#[test]
fn colors() {
    for reorder in WAYS {
        subject(reorder).check_colors(true);
    }
}

#[test]
fn threads_change_nothing() {
    for reorder in WAYS {
        subject(reorder).check_threads();
    }
}
