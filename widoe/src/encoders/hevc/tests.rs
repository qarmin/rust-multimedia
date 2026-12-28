//! The reconstruction of the encoder must be what the HEVC decoder of widoe shows, picture after picture.

use std::time::Duration;

use super::{HevcEncoder, LAST_PICTURE_SET, LAST_SEQUENCE_SET, LAST_VIDEO_SET, SetNumbers};
use crate::{
    Limits, codecs,
    encoders::{
        common::{BT601, BT709, EncodedPacket, EncoderConfig, Frame, Look, Quality, Rate, Speed, VideoEncoder},
        testing::{EVEN_SIZES, SCENES, Scene, Subject, deepened},
    },
    media::{Matrix, Orientation, Packet, Plane, TimeBase, Track, TrackKind, VideoCodec, VideoTrack},
};

const PICTURES: usize = 8;

fn picture(width: u32, height: u32, index: usize) -> Frame {
    let mut pixels = Vec::new();
    for y in 0..height as usize {
        for x in 0..width as usize {
            let moving = (x + index * 3) % 29 < 11 && (y + index) % 19 < 9;
            let noise = ((x * 31 + y * 17 + index * 5) % 13) as u8;
            let value = if moving { 200 } else { 40 + (x * 2 + y) as u8 / 3 };
            pixels.extend([value.wrapping_add(noise), value / 2, 255 - value / 3]);
        }
    }
    Frame::from_rgb(width, height, &pixels)
}

fn track(config: &EncoderConfig, codec_config: Vec<u8>) -> Track {
    Track {
        id: 1,
        kind: TrackKind::Video(VideoTrack {
            codec: VideoCodec::Hevc,
            width: config.width,
            height: config.height,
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
        codec_config,
    }
}

fn planes_of(frame: &crate::media::Frame) -> Vec<u8> {
    frame
        .planes
        .iter()
        .flat_map(|plane| match plane {
            Plane::U8(samples) => samples.clone(),
            Plane::U16(_) => panic!("8 bit"),
        })
        .collect()
}

fn check(config: EncoderConfig) {
    let mut encoder = HevcEncoder::new(config).unwrap();
    let mut decoder = None;
    let mut expected = Vec::new();
    let mut send = |encoder: &mut HevcEncoder, decoder: &mut Option<Box<dyn codecs::VideoDecoder>>| {
        while let Some(packet) = encoder.receive() {
            let decoder = decoder.get_or_insert_with(|| {
                codecs::open(
                    &track(&config, encoder.codec_config()),
                    Limits::default(),
                    &crate::Cancel::default(),
                )
                .unwrap()
            });
            decoder
                .send(&Packet {
                    track: 1,
                    offset: 0,
                    pts: Some(packet.pts),
                    dts: Some(packet.dts),
                    key: packet.key,
                    new_config: None,
                    data: packet.data.into(),
                })
                .unwrap();
            expected.push((packet.pts, encoder.reconstructions.pop_front().unwrap()));
        }
    };
    for index in 0..PICTURES {
        encoder.send(&picture(config.width, config.height, index)).unwrap();
        send(&mut encoder, &mut decoder);
    }
    encoder.flush().unwrap();
    send(&mut encoder, &mut decoder);
    let mut decoder = decoder.expect("packets were made");
    decoder.flush().unwrap();
    assert_eq!(expected.len(), PICTURES);
    expected.sort_by_key(|(pts, _)| *pts);
    for (index, reconstruction) in &expected {
        let decoded = decoder.receive().expect("a picture per packet");
        assert_eq!(
            planes_of(&decoded),
            *reconstruction,
            "picture {index} of {}x{} at {:?}",
            config.width,
            config.height,
            config.rate
        );
    }
}

#[test]
fn key_pictures_with_threads() {
    for key_distance in [1, 3, 5] {
        let mut config = EncoderConfig::new(48, 32, 25);
        config.keyframe_interval = key_distance;
        config.threads = 3;
        check(config);
        config.reorder = true;
        check(config);
    }
}

#[test]
fn a_new_scene_begins_with_a_key_picture() {
    const SIZE: (u32, u32) = (160, 96);
    const CUT: usize = 6;
    let scene = |index: usize| {
        let mut pixels = Vec::new();
        for y in 0..SIZE.1 as usize {
            for x in 0..SIZE.0 as usize {
                let value = if index < CUT {
                    x + y / 2 + index
                } else {
                    (x / 24 + y / 40) % 2 * 180 + 30
                };
                pixels.extend([value as u8; 3]);
            }
        }
        Frame::from_rgb(SIZE.0, SIZE.1, &pixels)
    };
    for bit_depth in [8, 10] {
        let mut config = EncoderConfig::new(SIZE.0, SIZE.1, 25);
        config.reorder = true;
        config.bit_depth = bit_depth;
        config.keyframe_interval = 9;
        let mut encoder = HevcEncoder::new(config).unwrap();
        for index in 0..20 {
            if bit_depth == 8 {
                encoder.send(&scene(index)).unwrap();
            } else {
                encoder.send_deep(&deepened(&scene(index), bit_depth)).unwrap();
            }
        }
        encoder.flush().unwrap();
        let packets = std::iter::from_fn(|| encoder.receive());
        let keys: Vec<i64> = packets.filter(|packet| packet.key).map(|packet| packet.pts).collect();
        assert_eq!(keys, [0, 6, 15], "{bit_depth} bits");
    }
}

#[test]
fn parameter_sets_are_there_before_the_first_packet() {
    let mut config = EncoderConfig::new(48, 32, 25);
    config.reorder = true;
    let mut encoder = HevcEncoder::new(config).unwrap();
    encoder.send(&picture(48, 32, 0)).unwrap();
    let before = encoder.codec_config();
    assert!(encoder.receive().is_none(), "several groups are coded at once");
    encoder.flush().unwrap();
    assert!(encoder.sets.iter().all(|set| !set.is_empty()));
    assert_eq!(before, encoder.codec_config());
}

#[test]
fn threads_change_nothing() {
    subject().check_threads();
}

#[test]
fn extreme_bit_rates_and_a_picture_wider_than_4096() {
    for bitrate in [1, u32::MAX] {
        let mut config = EncoderConfig::new(32, 32, 25);
        config.rate = Rate::Bitrate(bitrate);
        config.keyframe_interval = 3;
        check(config);
    }
    let mut wide = EncoderConfig::new(4200, 16, 25);
    wide.keyframe_interval = 2;
    check(wide);
}

fn subject() -> Subject<HevcEncoder, impl Fn(EncoderConfig) -> HevcEncoder, impl Fn(&mut HevcEncoder) -> Vec<u8>> {
    Subject {
        codec: VideoCodec::Hevc,
        make: |config| HevcEncoder::new(config).unwrap(),
        reconstruction: |encoder| encoder.reconstructions.pop_front().unwrap(),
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
fn every_speed() {
    subject().check_speeds();
}

#[test]
fn bit_rates() {
    subject().check_bit_rates();
}

#[test]
fn reordered_pictures() {
    let subject = Subject {
        codec: VideoCodec::Hevc,
        make: |mut config: EncoderConfig| {
            config.reorder = true;
            HevcEncoder::new(config).unwrap()
        },
        reconstruction: |encoder: &mut HevcEncoder| encoder.reconstructions.pop_front().unwrap(),
    };
    subject.check_all(&EVEN_SIZES);
    subject.check_bit_rates();
    subject.check_threads();
}

#[test]
fn ten_bits() {
    let subject = Subject {
        codec: VideoCodec::Hevc,
        make: |mut config: EncoderConfig| {
            config.reorder = true;
            config.bit_depth = 10;
            HevcEncoder::new(config).unwrap()
        },
        reconstruction: |encoder: &mut HevcEncoder| encoder.reconstructions.pop_front().unwrap(),
    };
    let deep = |config: EncoderConfig, name: &str, scene: Scene| {
        let config = EncoderConfig {
            bit_depth: 10,
            ..config
        };
        subject.check(config, name, scene, PICTURES);
    };
    for (name, scene) in SCENES {
        for speed in Speed::ALL {
            for quality in [1, 30, 60, 90, 100] {
                let mut config = EncoderConfig::new(130, 66, 25);
                config.rate = Quality::nearest(quality).into();
                config.speed = speed;
                config.keyframe_interval = 6;
                deep(config, name, scene);
            }
        }
        for bitrate in [1, 100_000, u32::MAX] {
            let mut config = EncoderConfig::new(50, 34, 25);
            config.rate = Rate::Bitrate(bitrate);
            deep(config, name, scene);
        }
    }
}

#[test]
fn depths_are_not_mixed() {
    let mut config = EncoderConfig::new(48, 32, 25);
    let shallow = picture(48, 32, 0);
    let mut deep = deepened(&shallow, 10);
    assert!(HevcEncoder::new(config).unwrap().send_deep(&deep).is_err());
    config.bit_depth = 10;
    let mut encoder = HevcEncoder::new(config).unwrap();
    assert!(encoder.send(&shallow).is_err());
    encoder.send_deep(&deep).unwrap();
    deep.planes[1][3] = 1024;
    assert!(encoder.send_deep(&deep).is_err());
    config.bit_depth = 12;
    assert!(HevcEncoder::new(config).is_err());
}

#[test]
fn colors_of_the_first_picture_are_kept() {
    let config = EncoderConfig::new(16, 16, 25);
    for (full_range, bt709) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut encoder = HevcEncoder::new(config).unwrap();
        let picture = Frame {
            full_range,
            color_codes: if bt709 { BT709 } else { BT601 },
            ..picture(16, 16, 0)
        };
        encoder.send(&picture).unwrap();
        let track = track(&config, encoder.codec_config());
        encoder.flush().unwrap();
        let mut decoder = codecs::open(&track, Limits::default(), &crate::Cancel::default()).unwrap();
        decoder
            .send(&Packet {
                track: 1,
                offset: 0,
                pts: Some(0),
                dts: None,
                key: true,
                new_config: None,
                data: encoder.receive().unwrap().data.into(),
            })
            .unwrap();
        decoder.flush().unwrap();
        let color = decoder.receive().unwrap().color;
        assert_eq!((color.full_range, color.matrix == Matrix::Bt709), (full_range, bt709));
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

#[test]
fn a_stream_beside_another_one_has_its_own_numbers() {
    let numbers = SetNumbers {
        video: LAST_VIDEO_SET,
        sequence: LAST_SEQUENCE_SET,
        picture: LAST_PICTURE_SET,
    };
    let look = Look {
        pixel_aspect: Some((4, 3)),
        full_range: true,
        color_codes: Some([1; 3]),
        kept_back: 2,
    };
    for reorder in [false, true] {
        let mut config = EncoderConfig::new(48, 32, 25);
        config.reorder = reorder;
        let mut encoder = HevcEncoder::beside_other(config, numbers, look).unwrap();
        for index in 0..PICTURES {
            encoder.send(&picture(48, 32, index)).unwrap();
        }
        encoder.flush().unwrap();
        let track = track(&config, encoder.codec_config());
        let mut decoder = codecs::open(&track, Limits::default(), &crate::Cancel::default()).unwrap();
        while let Some(packet) = encoder.receive() {
            decoder.send(&packet_of(packet)).unwrap();
        }
        decoder.flush().unwrap();
        let frames: Vec<_> = std::iter::from_fn(|| decoder.receive()).collect();
        assert_eq!(frames.len(), PICTURES);
        let first = frames.first().unwrap();
        assert_eq!((first.color.full_range, first.color.matrix), (true, Matrix::Bt709));
        let aspect = first.pixel_aspect.map(|aspect| (aspect.width(), aspect.height()));
        assert_eq!(aspect, Some((4, 3)));
    }
    let numbers = SetNumbers {
        video: LAST_VIDEO_SET + 1,
        ..numbers
    };
    assert!(HevcEncoder::beside_other(EncoderConfig::new(48, 32, 25), numbers, look).is_err());
}
