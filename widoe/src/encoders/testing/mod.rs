//! What an encoder believes that a decoder shows must be what the decoder of widoe shows, to the last sample; otherwise errors add up from one
//! predicted picture to the next. So these tests need the feature of the decoder as well.

#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::allow_attributes,
    reason = "this is test code"
)]

mod rgb;
pub(crate) mod scenes;

use std::time::Duration;

pub use scenes::{SCENES, Scene, checkerboard, cuts, moving, noise_and_flat, parts, slope};

use crate::{
    Limits, codecs,
    encoders::common::{BT601, BT709, EncodedPacket, EncoderConfig, Frame, Quality, Rate, Speed, VideoEncoder},
    media::{Matrix, Orientation, Packet, Plane, TimeBase, Track, TrackKind, VideoCodec, VideoTrack},
};

/// Sizes around those of blocks, among them the smallest and odd ones.
pub const SIZES: [(u32, u32); 7] = [(1, 1), (2, 2), (17, 33), (16, 16), (50, 34), (67, 9), (130, 66)];
/// The same for codecs whose 4:2:0 needs even sides.
pub const EVEN_SIZES: [(u32, u32); 6] = [(2, 2), (18, 34), (16, 16), (50, 34), (68, 10), (130, 66)];

const PICTURES: usize = 8;
const KEY_DISTANCE: u32 = 6;
const QUALITIES: [u8; 5] = [1, 25, 60, 90, 100];
const FRAME_RATE: u32 = 25;

/// One codec with a way to make its encoder and to ask it, after every packet, for the visible planes of its picture.
pub struct Subject<E, M, R>
where
    M: Fn(EncoderConfig) -> E,
    R: Fn(&mut E) -> Vec<u8>,
{
    pub codec: VideoCodec,
    pub make: M,
    pub reconstruction: R,
}

fn track(codec: VideoCodec, config: &EncoderConfig, codec_config: Vec<u8>) -> Track {
    Track {
        id: 1,
        kind: TrackKind::Video(VideoTrack {
            codec,
            width: config.width,
            height: config.height,
            orientation: Orientation::UPRIGHT,
            pixel_aspect: None,
            color: Default::default(),
            hdr: Default::default(),
            scanning: None,
        }),
        time_base: TimeBase::new(1, FRAME_RATE),
        duration: Some(Duration::ZERO),
        packet_count: None,
        byte_count: None,
        nominal_frame_rate: None,
        codec_config,
    }
}

fn sent(packet: EncodedPacket) -> Packet<'static> {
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

/// A picture with more bits, of which the new ones are not all the same.
pub fn deepened(frame: &Frame, bit_depth: u8) -> Frame<u16> {
    let shift = bit_depth - 8;
    let deepen = |samples: &Vec<u8>| -> Vec<u16> {
        let samples = samples.iter().enumerate();
        samples
            .map(|(index, &sample)| u16::from(sample) << shift | (index % 7) as u16 & ((1 << shift) - 1))
            .collect()
    };
    Frame {
        width: frame.width,
        height: frame.height,
        planes: frame.planes.each_ref().map(deepen),
        full_range: frame.full_range,
        color_codes: frame.color_codes,
        alpha: frame.alpha.as_ref().map(deepen),
    }
}

/// The samples of all planes, transparency last, those of more than 8 bits with their lower byte first, as the reconstruction has to have them.
fn samples<'a>(planes: impl IntoIterator<Item = &'a Plane>) -> Vec<u8> {
    planes
        .into_iter()
        .flat_map(|plane| match plane {
            Plane::U8(samples) => samples.clone(),
            Plane::U16(samples) => samples.iter().flat_map(|sample| sample.to_le_bytes()).collect(),
        })
        .collect()
}

impl<E, M, R> Subject<E, M, R>
where
    E: VideoEncoder,
    M: Fn(EncoderConfig) -> E,
    R: Fn(&mut E) -> Vec<u8>,
{
    /// Encodes `count` pictures of a scene and compares every one of them.
    pub fn check(&self, config: EncoderConfig, name: &str, scene: Scene, count: usize) {
        let what = format!(
            "{} {name} {}x{} of {} bits at {:?}",
            self.codec, config.width, config.height, config.bit_depth, config.rate
        );
        let mut encoder = (self.make)(config);
        let mut expected = Vec::new();
        for index in 0..=count {
            if index < count {
                let picture = scene(config.width, config.height, index);
                if config.bit_depth > 8 {
                    encoder.send_deep(&deepened(&picture, config.bit_depth)).unwrap();
                } else {
                    encoder.send(&picture).unwrap();
                }
            } else {
                encoder.flush().unwrap();
            }
            while let Some(packet) = encoder.receive() {
                expected.push((packet, (self.reconstruction)(&mut encoder)));
            }
        }
        assert_eq!(expected.len(), count, "{what}: packets");
        let mut decoder = codecs::open(
            &track(self.codec, &config, encoder.codec_config()),
            Limits::default(),
            &crate::Cancel::default(),
        )
        .unwrap();
        for (packet, _) in &expected {
            let result = decoder.send(&sent(packet.clone()));
            assert!(result.is_ok(), "{what}: picture {}: {result:?}", packet.pts);
        }
        decoder.flush().unwrap();
        expected.sort_by_key(|(packet, _)| packet.pts);
        for (packet, reconstruction) in &expected {
            let shown = decoder
                .receive()
                .unwrap_or_else(|| panic!("{what}: no picture {}", packet.pts));
            assert_eq!((shown.width, shown.height), (config.width, config.height), "{what}");
            let shown = samples(shown.planes.iter().chain(&shown.alpha));
            assert_eq!(shown.len(), reconstruction.len(), "{what}");
            let first = shown.iter().zip(reconstruction).position(|(a, b)| a != b);
            assert!(
                first.is_none(),
                "{what}: picture {} differs at sample {first:?}",
                packet.pts
            );
        }
    }

    /// Every scene in every size at qualities from the worst to the best.
    pub fn check_all(&self, sizes: &[(u32, u32)]) {
        for &(width, height) in sizes {
            for quality in QUALITIES {
                for (name, scene) in SCENES {
                    let mut config = EncoderConfig::new(width, height, FRAME_RATE);
                    config.rate = Quality::nearest(quality).into();
                    config.keyframe_interval = KEY_DISTANCE;
                    self.check(config, name, scene, PICTURES);
                }
            }
        }
    }

    /// Long rows and columns of blocks, for which headers count parts of the picture.
    pub fn check_wide(&self) {
        const PICTURES: usize = 3;
        for (width, height) in [(1300, 16), (2600, 18), (4000, 16), (16, 2600)] {
            for (name, scene) in [("moving", moving as Scene), ("cuts", cuts)] {
                self.check(EncoderConfig::new(width, height, FRAME_RATE), name, scene, PICTURES);
            }
        }
    }

    /// Every quality on the scenes with the largest levels.
    pub fn check_qualities(&self) {
        const PICTURES: usize = 4;
        for quality in 1..=100 {
            for (name, scene) in [
                ("noise", noise_and_flat as Scene),
                ("checkerboard", checkerboard),
                ("parts", parts),
            ] {
                let mut config = EncoderConfig::new(34, 18, FRAME_RATE);
                config.rate = Quality::nearest(quality).into();
                self.check(config, name, scene, PICTURES);
            }
        }
    }

    /// Every scene at the speeds that no other check uses, in a size with incomplete blocks at the edges.
    pub fn check_speeds(&self) {
        for speed in Speed::ALL.into_iter().filter(|&speed| speed != Speed::default()) {
            for quality in [25, 60, 95] {
                for (name, scene) in SCENES {
                    let mut config = EncoderConfig::new(130, 66, FRAME_RATE);
                    config.rate = Quality::nearest(quality).into();
                    config.keyframe_interval = KEY_DISTANCE;
                    config.speed = speed;
                    self.check(config, name, scene, PICTURES);
                }
            }
        }
    }

    /// Pictures that last longer than a second, a thousandth of it, and a number of ticks that is no round one.
    pub fn check_frame_rates(&self) {
        for (numerator, denominator) in [(5, 2), (1001, 30_000), (1, 1000), (1000, 7_992), (1, 1)] {
            let mut config = EncoderConfig::new(34, 18, FRAME_RATE);
            config.frame_duration = crate::encoders::common::FrameDuration::new(numerator, denominator);
            self.check(config, "moving", moving, PICTURES);
        }
    }

    /// Bit rates that cannot be reached, and one that can.
    pub fn check_bit_rates(&self) {
        for bitrate in [1, 100_000, u32::MAX] {
            for (name, scene) in SCENES {
                let mut config = EncoderConfig::new(50, 34, FRAME_RATE);
                config.rate = Rate::Bitrate(bitrate);
                config.keyframe_interval = KEY_DISTANCE;
                self.check(config, name, scene, PICTURES);
            }
        }
    }

    /// Range and matrix of the colours come out as they went in; `tells_range` is false for codecs that know limited range only.
    pub fn check_colors(&self, tells_range: bool) {
        for (full_range, bt709) in [(false, false), (false, true), (true, false), (true, true)] {
            let config = EncoderConfig::new(16, 16, FRAME_RATE);
            let mut encoder = (self.make)(config);
            let mut picture = moving(config.width, config.height, 0);
            (picture.full_range, picture.color_codes) = (full_range, if bt709 { BT709 } else { BT601 });
            encoder.send(&picture).unwrap();
            encoder.flush().unwrap();
            let track = track(self.codec, &config, encoder.codec_config());
            let mut decoder = codecs::open(&track, Limits::default(), &crate::Cancel::default()).unwrap();
            decoder.send(&sent(encoder.receive().unwrap())).unwrap();
            decoder.flush().unwrap();
            let color = decoder.receive().unwrap().color;
            let matrix = if bt709 { Matrix::Bt709 } else { Matrix::Bt601 };
            assert_eq!(
                (color.full_range, color.matrix),
                (full_range && tells_range, matrix),
                "{}",
                self.codec
            );
        }
    }

    /// The number of threads changes nothing in the output.
    pub fn check_threads(&self) {
        self.check_threads_of((1300, 130), 4, 3);
        // more than any encoder codes side by side, with a key picture and a rest that is no whole group
        self.check_threads_of((96, 80), 45, 20);
    }

    fn check_threads_of(&self, (width, height): (u32, u32), pictures: usize, keyframe_interval: u32) {
        let encode = |threads: usize| {
            let mut config = EncoderConfig::new(width, height, FRAME_RATE);
            config.threads = threads;
            config.keyframe_interval = keyframe_interval;
            let mut encoder = (self.make)(config);
            let mut packets = Vec::new();
            for index in 0..pictures {
                encoder.send(&parts(config.width, config.height, index)).unwrap();
                packets.extend(std::iter::from_fn(|| encoder.receive()));
            }
            encoder.flush().unwrap();
            packets.extend(std::iter::from_fn(|| encoder.receive()));
            packets
        };
        let expected = encode(1);
        for threads in [2, 5, 12] {
            assert!(encode(threads) == expected, "{}: {threads} threads", self.codec);
        }
    }
}
