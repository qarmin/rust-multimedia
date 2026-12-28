//! The reconstruction of the encoder must be what the decoder of this crate shows, picture after picture.

use std::time::Duration;

use super::{H264Encoder, LAST_PICTURE_SET, LAST_SEQUENCE_SET, SetNumbers, decide::Habits, picture::Picture};
use crate::{
    Limits, codecs,
    encoders::{
        common::{BT601, BT709, EncodedPacket, EncoderConfig, Frame, Look, Quality, VideoEncoder},
        testing::{EVEN_SIZES, Subject},
    },
    media::{Matrix, Orientation, Packet, Plane, TimeBase, Track, TrackKind, VideoCodec, VideoTrack},
};

/// Textures that move in different directions in different parts, so that partitions of every kind pay off.
fn split_picture(width: u32, height: u32, index: usize) -> Frame {
    let texture = |x: usize, y: usize| ((x * 37 + y * 101 + (x * y) % 29 * 11) % 251) as u8;
    let mut pixels = Vec::new();
    for y in 0..height as usize {
        for x in 0..width as usize {
            let (dx, dy) = match (x * 2 >= width as usize, y * 2 >= height as usize) {
                (false, false) => (index * 2, 0),
                (true, false) => (0, index),
                (false, true) => (index, index),
                (true, true) => (0, 0),
            };
            let value = texture((x + 400 - dx) % 61, (y + 400 - dy) % 47);
            pixels.extend([value, value / 2 + 30, 255 - value]);
        }
    }
    Frame::from_rgb(width, height, &pixels)
}

/// Smooth slopes that change direction, where plane prediction beats the three simple modes.
fn gradient_picture(width: u32, height: u32, index: usize) -> Frame {
    let mut pixels = Vec::new();
    for y in 0..height as usize {
        for x in 0..width as usize {
            let luma = (30 + x * 2 + y * 3 + index * 4) % 220;
            pixels.extend([luma as u8, (60 + y * 2 + index) as u8, ((1220 - x * 3) % 256) as u8]);
        }
    }
    Frame::from_rgb(width, height, &pixels)
}

/// Pseudo random samples, which need the largest levels and the escape codes of both entropy coders.
fn noise_picture(width: u32, height: u32, index: usize) -> Frame {
    let mut state = 0x9E37_79B9_u32.wrapping_add(index as u32 * 7919);
    let mut pixels = Vec::new();
    for _ in 0..width as usize * height as usize * 3 {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        pixels.push((state >> 24) as u8);
    }
    Frame::from_rgb(width, height, &pixels)
}

fn flat_picture(width: u32, height: u32, index: usize) -> Frame {
    let pixels = vec![if index.is_multiple_of(2) { 0 } else { 255 }; width as usize * height as usize * 3];
    Frame::from_rgb(width, height, &pixels)
}

fn picture(width: u32, height: u32, index: usize) -> Frame {
    let mut pixels = Vec::new();
    for y in 0..height as usize {
        for x in 0..width as usize {
            let moving = (x + index * 2) % 23 < 9 && (y + index) % 17 < 8;
            let noise = ((x * 31 + y * 17 + index * 5) % 13) as u8;
            let value = if moving { 200 } else { 40 + (x + y) as u8 / 2 };
            pixels.extend([value.wrapping_add(noise), value / 2, 255 - value / 3]);
        }
    }
    Frame::from_rgb(width, height, &pixels)
}

fn visible(picture: &Picture, plane: usize, width: usize, height: usize) -> Vec<u8> {
    let stride = picture.stride(plane);
    (0..height)
        .flat_map(|y| picture.planes[plane][y * stride..y * stride + width].to_vec())
        .collect()
}

fn track(encoder: &H264Encoder) -> Track {
    Track {
        id: 1,
        kind: TrackKind::Video(VideoTrack {
            codec: VideoCodec::H264,
            width: encoder.config.width,
            height: encoder.config.height,
            orientation: Orientation::UPRIGHT,
            pixel_aspect: None,
            color: Default::default(),
            hdr: Default::default(),
            scanning: None,
        }),
        time_base: TimeBase::new(1, 25),
        duration: Some(Duration::ZERO),
        packet_count: None,
        byte_count: None,
        nominal_frame_rate: None,
        codec_config: encoder.codec_config(),
    }
}

fn packet_of(packet: EncodedPacket) -> Packet<'static> {
    Packet {
        track: 1,
        offset: 0,
        pts: Some(packet.pts),
        dts: Some(packet.dts),
        key: packet.key,
        new_config: None,
        data: packet.data.into(),
    }
}

fn check(
    width: u32,
    height: u32,
    quality: u8,
    scene: fn(u32, u32, usize) -> Frame,
    cabac: bool,
    wobble: bool,
    prefer_8x8: bool,
    prefer_far: bool,
) {
    let mut config = EncoderConfig::new(width, height, 25);
    config.rate = Quality::nearest(quality).into();
    config.keyframe_interval = 5;
    config.for_old_players = !cabac;
    let mut encoder = H264Encoder::new(config).unwrap();
    encoder.wobble = wobble;
    encoder.habits = Habits {
        large_transform: prefer_8x8,
        far_reference: prefer_far,
    };
    let track = track(&encoder);
    let mut decoder = codecs::open(&track, Limits::default(), &crate::Cancel::default()).unwrap();
    let mut expected = Vec::new();
    for index in 0..12 {
        encoder.send(&scene(width, height, index)).unwrap();
        let packet = encoder.receive().unwrap();
        decoder.send(&packet_of(packet)).unwrap();
        expected.push(encoder.shown.pop_front().unwrap());
    }
    decoder.flush().unwrap();
    let (width, height) = (width as usize, height as usize);
    for (index, reconstruction) in expected.iter().enumerate() {
        let decoded = decoder.receive().expect("a picture per packet");
        let Plane::U8(luma) = &decoded.planes[0] else {
            panic!("8 bit")
        };
        let wanted = visible(reconstruction, 0, width, height);
        let first = luma.iter().zip(&wanted).position(|(a, b)| a != b);
        assert!(
            first.is_none(),
            "luma of picture {index} of {width}x{height} at quality {quality}: first difference at sample {first:?}"
        );
        let Plane::U8(chroma) = &decoded.planes[1] else {
            panic!("8 bit")
        };
        let wanted = visible(reconstruction, 1, width / 2, height / 2);
        let first = chroma.iter().zip(&wanted).position(|(a, b)| a != b);
        assert!(
            first.is_none(),
            "chroma of picture {index} of {width}x{height} at quality {quality}: first difference at sample {first:?}"
        );
    }
}

#[test]
fn baseline_without_cabac() {
    for quality in [1, 10, 40, 75, 100] {
        for scene in [picture, split_picture, gradient_picture, noise_picture, flat_picture] {
            check(70, 50, quality, scene, false, false, false, false);
        }
    }
}

#[test]
fn decoder_follows_changes_of_the_quantiser() {
    for (width, height) in [(70, 50), (130, 66)] {
        for quality in [10, 50, 90] {
            for cabac in [true, false] {
                for scene in [picture, split_picture, gradient_picture, noise_picture] {
                    check(width, height, quality, scene, cabac, true, false, false);
                }
            }
        }
    }
}

#[test]
fn decoder_shows_the_8x8_transform() {
    for (width, height) in [(70, 50), (130, 66), (16, 16)] {
        for quality in [1, 20, 50, 75, 100] {
            for scene in [picture, split_picture, gradient_picture, noise_picture] {
                check(width, height, quality, scene, true, false, true, false);
                check(width, height, quality, scene, true, true, true, false);
            }
        }
    }
}

#[test]
fn decoder_follows_the_choice_of_a_reference() {
    for (width, height) in [(70, 50), (130, 66), (16, 16)] {
        for quality in [10, 50, 90] {
            for cabac in [true, false] {
                for scene in [picture, split_picture, gradient_picture, noise_picture] {
                    check(width, height, quality, scene, cabac, false, false, true);
                    check(width, height, quality, scene, cabac, true, true, true);
                }
            }
        }
    }
}

fn visible_planes(encoder: &mut H264Encoder) -> Vec<u8> {
    let (width, height) = (encoder.config.width as usize, encoder.config.height as usize);
    let picture = &encoder.shown.pop_front().unwrap();
    [
        visible(picture, 0, width, height),
        visible(picture, 1, width / 2, height / 2),
        visible(picture, 2, width / 2, height / 2),
    ]
    .concat()
}

fn subject() -> Subject<H264Encoder, impl Fn(EncoderConfig) -> H264Encoder, impl Fn(&mut H264Encoder) -> Vec<u8>> {
    Subject {
        codec: VideoCodec::H264,
        make: |config| H264Encoder::new(config).unwrap(),
        reconstruction: |encoder| visible_planes(encoder),
    }
}

#[test]
fn every_scene_and_size() {
    subject().check_all(&EVEN_SIZES);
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
fn threads_change_nothing() {
    subject().check_threads();
}

#[test]
fn every_speed() {
    subject().check_speeds();
    reordered().check_speeds();
}

#[test]
fn bit_rates() {
    subject().check_bit_rates();
}

fn reordered() -> Subject<H264Encoder, impl Fn(EncoderConfig) -> H264Encoder, impl Fn(&mut H264Encoder) -> Vec<u8>> {
    Subject {
        codec: VideoCodec::H264,
        make: |mut config: EncoderConfig| {
            config.reorder = true;
            H264Encoder::new(config).unwrap()
        },
        reconstruction: visible_planes,
    }
}

#[test]
fn every_scene_and_size_reordered() {
    reordered().check_all(&EVEN_SIZES);
    reordered().check_wide();
}

#[test]
fn groups_with_bit_rates_and_threads() {
    reordered().check_bit_rates();
    reordered().check_threads();
}

/// A random mosaic that moves to the side; every scene has another one.
fn mosaic(width: u32, height: u32, index: usize, scene: usize) -> Frame {
    let mut pixels = Vec::new();
    for y in 0..height as usize {
        for x in 0..width as usize {
            let tile = ((x + 2 * index) / 4 * 7919 + y / 4 * 104_729 + scene * 31) as u32;
            let mixed = tile.wrapping_mul(2_654_435_761);
            let value = (mixed ^ mixed >> 15).wrapping_mul(2_246_822_519) >> 24;
            pixels.extend([value as u8; 3]);
        }
    }
    Frame::from_rgb(width, height, &pixels)
}

fn key_pictures(scene_of: impl Fn(usize) -> usize) -> Vec<i64> {
    const PICTURES: usize = 40;
    let mut config = EncoderConfig::new(128, 96, 25);
    config.reorder = true;
    let mut encoder = H264Encoder::new(config).unwrap();
    for index in 0..PICTURES {
        encoder.send(&mosaic(128, 96, index, scene_of(index))).unwrap();
    }
    encoder.flush().unwrap();
    std::iter::from_fn(|| encoder.receive())
        .filter(|packet| packet.key)
        .map(|packet| packet.pts)
        .collect()
}

#[test]
fn a_new_scene_begins_with_a_key_picture() {
    assert_eq!(key_pictures(|index| usize::from(index >= 17)), [0, 17]);
    // too near to the one before
    assert_eq!(key_pictures(|index| usize::from(index >= 5)), [0]);
    // a flash
    assert_eq!(key_pictures(|index| usize::from(index == 20)), [0]);
}

#[test]
fn colors_of_the_first_picture_are_kept() {
    for (full_range, bt709) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut encoder = H264Encoder::new(EncoderConfig::new(16, 16, 25)).unwrap();
        let picture = Frame {
            full_range,
            color_codes: if bt709 { BT709 } else { BT601 },
            ..picture(16, 16, 0)
        };
        encoder.send(&picture).unwrap();
        let mut decoder = codecs::open(&track(&encoder), Limits::default(), &crate::Cancel::default()).unwrap();
        encoder.flush().unwrap();
        decoder.send(&packet_of(encoder.receive().unwrap())).unwrap();
        decoder.flush().unwrap();
        let color = decoder.receive().unwrap().color;
        let matrix = if bt709 { Matrix::Bt709 } else { Matrix::Bt601 };
        assert_eq!((color.full_range, color.matrix), (full_range, matrix));
    }
}

#[test]
fn a_stream_beside_another_one_has_its_own_numbers() {
    let numbers = SetNumbers {
        sequence: LAST_SEQUENCE_SET,
        picture: LAST_PICTURE_SET,
    };
    let look = Look {
        pixel_aspect: Some((4, 3)),
        full_range: true,
        color_codes: Some([1; 3]),
        kept_back: 2,
    };
    for (cabac, reorder) in [(true, true), (true, false), (false, false)] {
        let mut config = EncoderConfig::new(48, 32, 25);
        config.for_old_players = !cabac;
        config.reorder = reorder;
        let mut encoder = H264Encoder::new(config).unwrap().beside_other(numbers, look).unwrap();
        for index in 0..6 {
            encoder.send(&picture(48, 32, index)).unwrap();
        }
        encoder.flush().unwrap();
        let mut decoder = codecs::open(&track(&encoder), Limits::default(), &crate::Cancel::default()).unwrap();
        while let Some(packet) = encoder.receive() {
            decoder.send(&packet_of(packet)).unwrap();
        }
        decoder.flush().unwrap();
        let frames: Vec<_> = std::iter::from_fn(|| decoder.receive()).collect();
        assert_eq!(frames.len(), 6);
        let first = frames.first().unwrap();
        assert_eq!((first.color.full_range, first.color.matrix), (true, Matrix::Bt709));
        assert_eq!(
            first.pixel_aspect.map(|aspect| (aspect.width(), aspect.height())),
            Some((4, 3))
        );
    }
    let numbers = SetNumbers {
        sequence: LAST_SEQUENCE_SET + 1,
        picture: 0,
    };
    let encoder = H264Encoder::new(EncoderConfig::new(48, 32, 25)).unwrap();
    assert!(encoder.beside_other(numbers, look).is_err());
}
