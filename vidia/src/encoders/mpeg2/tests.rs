//! The decoder of vidia must show what the encoder reconstructed, to the last sample.

use super::Mpeg2Encoder;
use crate::{
    encoders::{
        common::EncoderConfig,
        testing::{SIZES, Subject, moving},
    },
    media::VideoCodec,
};

fn subject(
    reorder: bool,
) -> Subject<Mpeg2Encoder, impl Fn(EncoderConfig) -> Mpeg2Encoder, impl Fn(&mut Mpeg2Encoder) -> Vec<u8>> {
    Subject {
        codec: VideoCodec::Mpeg2,
        make: move |mut config: EncoderConfig| {
            config.reorder = reorder;
            Mpeg2Encoder::new(config).unwrap()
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
fn taller_than_start_codes_can_count() {
    for reorder in WAYS {
        for height in [2800, 2801, 4100] {
            subject(reorder).check(EncoderConfig::new(16, height, 25), "moving", moving, 3);
        }
    }
}

#[test]
fn sizes_that_the_header_cannot_tell_are_refused() {
    for (width, height) in [(4096, 16), (16, 8192), (16_384, 16)] {
        assert!(Mpeg2Encoder::new(EncoderConfig::new(width, height, 25)).is_err());
    }
    Mpeg2Encoder::new(EncoderConfig::new(4095, 16, 25)).unwrap();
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
        subject(reorder).check_colors(false);
    }
}

#[test]
fn threads_change_nothing() {
    for reorder in WAYS {
        subject(reorder).check_threads();
    }
}
