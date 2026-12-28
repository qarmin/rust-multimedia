//! The decoder of vidia must give back every sample.

use super::{Ffv1Encoder, model::Model, range, slice::write_plane};
use crate::{
    Cancel, Limits, codecs,
    encoders::{
        common::{Codec, EncodedPacket, EncoderConfig, Frame, Result, Sampling, VideoEncoder},
        testing::{SCENES, SIZES, Scene, Subject, deepened, parts, slope},
    },
    media::{Chroma, Orientation, Packet, Plane, TimeBase, Track, TrackKind, VideoCodec, VideoTrack},
};

/// The encoder with the samples of its last picture.
struct Lossless {
    encoder: Ffv1Encoder,
    source: Vec<u8>,
}

impl VideoEncoder for Lossless {
    fn codec(&self) -> Codec {
        self.encoder.codec()
    }

    fn codec_config(&self) -> Vec<u8> {
        self.encoder.codec_config()
    }

    fn send(&mut self, frame: &Frame) -> Result<()> {
        self.source = frame.planes.iter().chain(&frame.alpha).flatten().copied().collect();
        self.encoder.send(frame)
    }

    fn send_deep(&mut self, frame: &Frame<u16>) -> Result<()> {
        let samples = frame.planes.iter().chain(&frame.alpha).flatten();
        self.source = samples.flat_map(|sample| sample.to_le_bytes()).collect();
        self.encoder.send_deep(frame)
    }

    fn receive(&mut self) -> Option<EncodedPacket> {
        self.encoder.receive()
    }

    fn flush(&mut self) -> Result<()> {
        self.encoder.flush()
    }
}

fn subject() -> Subject<Lossless, impl Fn(EncoderConfig) -> Lossless, impl Fn(&mut Lossless) -> Vec<u8>> {
    Subject {
        codec: VideoCodec::Ffv1,
        make: |config: EncoderConfig| Lossless {
            encoder: Ffv1Encoder::new(config),
            source: Vec::new(),
        },
        reconstruction: |encoder| encoder.source.clone(),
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
fn pictures_of_several_slices() {
    for (width, height) in [(400, 300), (401, 303), (853, 481), (67, 1601), (3000, 35)] {
        for interval in [1, 2] {
            let mut config = EncoderConfig::new(width, height, 25);
            config.keyframe_interval = interval;
            subject().check(config, "slope", slope, 3);
        }
    }
}

#[test]
fn deep_samples() {
    for bit_depth in [9, 10, 12, 14, 16] {
        for (width, height) in [(1, 1), (17, 33), (401, 303)] {
            for (name, scene) in SCENES {
                let mut config = EncoderConfig::new(width, height, 25);
                config.bit_depth = bit_depth;
                config.keyframe_interval = 4;
                subject().check(config, name, scene, 5);
            }
        }
    }
}

/// The luma of a scene with chroma in another layout.
fn with_chroma(frame: Frame, sampling: Sampling) -> Frame {
    let (width, height) = sampling.chroma_size(frame.width, frame.height);
    let plane = |slope: usize| {
        let samples = (0..width * height).map(|at| (at % width * slope + at / width * 13) as u8);
        samples.collect()
    };
    let [luma, ..] = frame.planes;
    Frame {
        planes: [luma, plane(5), plane(9)],
        ..frame
    }
}

fn in_yuv422(width: u32, height: u32, index: usize) -> Frame {
    with_chroma(parts(width, height, index), Sampling::Yuv422)
}

fn in_yuv444(width: u32, height: u32, index: usize) -> Frame {
    with_chroma(parts(width, height, index), Sampling::Yuv444)
}

#[test]
fn more_chroma() {
    let scenes = [(Sampling::Yuv422, in_yuv422 as Scene), (Sampling::Yuv444, in_yuv444)];
    for (sampling, scene) in scenes {
        for (width, height) in [(1, 1), (17, 33), (401, 303), (67, 1601)] {
            for bit_depth in [8, 10] {
                let mut config = EncoderConfig::new(width, height, 25);
                config.sampling = sampling;
                config.bit_depth = bit_depth;
                config.keyframe_interval = 2;
                subject().check(config, "parts", scene, 3);
            }
        }
    }
}

#[test]
fn red_green_and_blue() {
    for (name, scene) in [("parts", in_yuv444 as Scene), ("extremes", extremes as Scene)] {
        for (width, height) in [(1, 1), (17, 33), (401, 303), (67, 1601)] {
            for bit_depth in [8, 9, 10, 12, 14, 16] {
                let mut config = EncoderConfig::new(width, height, 25);
                config.sampling = Sampling::Yuv444;
                config.is_rgb = true;
                config.bit_depth = bit_depth;
                config.keyframe_interval = 2;
                subject().check(config, name, scene, 3);
            }
        }
    }
}

/// The scene with a rectangle that shows through more and more, and a hard edge.
fn with_alpha(frame: Frame) -> Frame {
    let width = frame.width as usize;
    let alpha = (0..frame.planes[0].len()).map(|at| match at % width {
        0..=5 => 0,
        6..=20 => (at % width * 11 + at / width) as u8,
        _ => u8::MAX,
    });
    Frame {
        alpha: Some(alpha.collect()),
        ..frame
    }
}

#[test]
fn transparency() {
    let scenes: [(Sampling, bool, Scene); 4] = [
        (Sampling::Yuv420, false, |w, h, index| with_alpha(parts(w, h, index))),
        (Sampling::Yuv422, false, |w, h, index| {
            with_alpha(in_yuv422(w, h, index))
        }),
        (Sampling::Yuv444, false, |w, h, index| {
            with_alpha(in_yuv444(w, h, index))
        }),
        (Sampling::Yuv444, true, |w, h, index| with_alpha(extremes(w, h, index))),
    ];
    for (sampling, is_rgb, scene) in scenes {
        for (width, height) in [(1, 1), (17, 33), (401, 303), (67, 1601)] {
            for bit_depth in [8, 10, 16] {
                let mut config = EncoderConfig::new(width, height, 25);
                config.sampling = sampling;
                config.is_rgb = is_rgb;
                config.has_alpha = true;
                config.bit_depth = bit_depth;
                config.keyframe_interval = 2;
                subject().check(config, "transparency", scene, 3);
            }
        }
    }
}

#[test]
fn all_pictures_have_transparency_or_none() {
    let mut config = EncoderConfig::new(16, 16, 25);
    let opaque = slope(16, 16, 0);
    let clear = with_alpha(opaque.clone());
    assert!(Ffv1Encoder::new(config).send(&clear).is_err());
    config.has_alpha = true;
    assert!(Ffv1Encoder::new(config).send(&opaque).is_err());
    Ffv1Encoder::new(config).send(&clear).unwrap();
}

/// Colours with the largest differences between each other.
fn extremes(width: u32, height: u32, index: usize) -> Frame {
    let plane = |plane: usize| {
        let samples =
            (0..width as usize * height as usize).map(|at| if (at + index) >> plane & 1 == 0 { 0 } else { 255 });
        samples.collect()
    };
    Frame {
        planes: [plane(0), plane(1), plane(2)],
        ..slope(width, height, index)
    }
}

#[test]
fn pictures_of_another_depth_are_refused() {
    let mut config = EncoderConfig::new(16, 16, 25);
    assert!(
        Ffv1Encoder::new(config)
            .send_deep(&deepened(&slope(16, 16, 0), 10))
            .is_err()
    );
    config.bit_depth = 10;
    assert!(Ffv1Encoder::new(config).send(&slope(16, 16, 0)).is_err());
    assert!(
        Ffv1Encoder::new(config)
            .send_deep(&deepened(&slope(16, 16, 0), 12))
            .is_err()
    );
}

#[test]
fn threads_change_nothing() {
    subject().check_threads();
}

#[test]
fn smooth_pictures_get_smaller() {
    let mut encoder = Ffv1Encoder::new(EncoderConfig::new(64, 48, 25));
    let frame = slope(64, 48, 0);
    encoder.send(&frame).unwrap();
    let size = encoder.receive().unwrap().data.len();
    assert!(size < frame.planes.iter().map(Vec::len).sum::<usize>() / 4, "{size}");
}

/// A key picture of version 1, whose settings are in the packet, with a sample of chroma for `1 << shifts` ones of luma.
fn sparse_chroma(planes: &[(usize, Vec<u8>); 3], shifts: [i32; 2]) -> Vec<u8> {
    const VERSION: i32 = 1;
    const DEFAULT_TABLE: i32 = 1;
    let transitions = range::Transitions::new(range::DEFAULT_TRANSITIONS);
    let model = Model::new(1);
    let mut coder = range::RangeEncoder::new(&transitions);
    coder.put_bit(&mut range::INITIAL_STATE.clone(), true);
    let mut state = [range::INITIAL_STATE; range::CONTEXT_SIZE];
    for value in [
        VERSION,
        DEFAULT_TABLE,
        super::COLORSPACE_YCBCR,
        i32::from(super::BITS_OF_BYTES),
    ] {
        coder.put_symbol(&mut state, value, false);
    }
    let (has_chroma, has_transparency) = (true, false);
    coder.put_bit(&mut state[0], has_chroma);
    for shift in shifts {
        coder.put_symbol(&mut state, shift, false);
    }
    coder.put_bit(&mut state[0], has_transparency);
    model.write(&mut coder);
    let mut states = [model.states(), model.states()];
    for (index, (width, samples)) in planes.iter().enumerate() {
        let rows = samples.chunks_exact(*width);
        let states = &mut states[index.min(1)];
        write_plane(&mut coder, &model, states, super::BITS_OF_BYTES, *width, rows);
    }
    coder.finish()
}

#[test]
fn the_decoder_knows_chroma_of_four_columns() {
    const SIZE: (u32, u32) = (30, 18);
    for (chroma, shifts) in [
        (Chroma::Yuv411, [2, 0]),
        (Chroma::Yuv410, [2, 2]),
        (Chroma::Yuv422, [1, 0]),
    ] {
        let small = chroma.plane_size(SIZE.0, SIZE.1);
        let plane = |(width, height): (u32, u32), slope: u32| {
            let samples = (0..width * height).map(|at| (at % width * slope + at / width * 5) as u8);
            (width as usize, samples.collect::<Vec<u8>>())
        };
        let planes = [plane(SIZE, 3), plane(small, 11), plane(small, 7)];
        let track = Track {
            id: 1,
            kind: TrackKind::Video(VideoTrack {
                codec: VideoCodec::Ffv1,
                width: SIZE.0,
                height: SIZE.1,
                orientation: Orientation::UPRIGHT,
                pixel_aspect: None,
                color: Default::default(),
                hdr: Default::default(),
                scanning: None,
            }),
            time_base: TimeBase::new(1, 25),
            duration: None,
            packet_count: None,
            byte_count: None,
            nominal_frame_rate: None,
            codec_config: Vec::new(),
        };
        let mut decoder = codecs::open(&track, Limits::default(), &Cancel::default()).unwrap();
        let packet = Packet {
            track: 1,
            offset: 0,
            pts: Some(0),
            dts: Some(0),
            key: true,
            new_config: None,
            data: sparse_chroma(&planes, shifts).into(),
        };
        decoder.send(&packet).unwrap();
        let frame = decoder.receive().unwrap();
        assert_eq!((frame.chroma, frame.damaged), (chroma, false));
        assert_eq!(frame.planes, planes.map(|(_, samples)| Plane::U8(samples)));
    }
}
