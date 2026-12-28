//! The decoder of vidia must accept every packet and show the picture that the encoder predicts the next one from.

use super::Vp8Encoder;
use crate::{
    encoders::{
        common::EncoderConfig,
        testing::{SIZES, Subject},
    },
    media::VideoCodec,
};

fn subject() -> Subject<Vp8Encoder, impl Fn(EncoderConfig) -> Vp8Encoder, impl Fn(&mut Vp8Encoder) -> Vec<u8>> {
    Subject {
        codec: VideoCodec::Vp8,
        make: Vp8Encoder::new,
        reconstruction: |encoder| {
            let before = encoder.before.as_ref().unwrap();
            before.picture.cropped(encoder.config.width, encoder.config.height)
        },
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
fn every_quality() {
    subject().check_qualities();
}

#[test]
fn bit_rates() {
    subject().check_bit_rates();
}

#[test]
fn threads_change_nothing() {
    subject().check_threads();
}
