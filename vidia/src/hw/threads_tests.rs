//! Encoders and decoders of drivers are `Send`, so any thread may go on with them. Needs a graphics card: `just test-hardware`.

#![allow(clippy::unwrap_used, clippy::allow_attributes, reason = "this is test code")]

use std::thread;

use crate::{
    decoders::{
        common::{
            VideoDecoder,
            limits::Limits,
            media::{Frame as Decoded, Packet, VideoCodec},
        },
        h264::H264Decoder,
        hevc::HevcDecoder,
    },
    encoders::common::{Codec, EncodedPacket, EncoderConfig, Frame, VideoEncoder},
    hw::{Choice, open_decoder, open_encoder},
};

const WIDTH: usize = 320;
const HEIGHT: usize = 192;
const PICTURES: usize = 24;
const KEY_DISTANCE: u32 = 10;
const STREAMS: usize = 4;
const CODECS: [Codec; 2] = [Codec::H264, Codec::Hevc];

type Encoder = Box<dyn VideoEncoder + Send>;
type Decoder = Box<dyn VideoDecoder + Send>;

#[derive(Clone, Copy)]
enum Threads {
    One,
    /// Every call comes from a thread of its own, which ends before the next one.
    New,
}

impl Threads {
    fn run<T: Send>(self, work: impl FnOnce() -> T + Send) -> T {
        match self {
            Self::One => work(),
            Self::New => thread::scope(|scope| scope.spawn(work).join().unwrap()),
        }
    }
}

struct Stream {
    config: Vec<u8>,
    packets: Vec<EncodedPacket>,
}

fn picture(number: usize) -> Frame {
    let plane = |width: usize, height: usize, step: usize| {
        let sample = move |index: usize| ((index % width) * step + (index / width) * 3 + number * 5) as u8;
        (0..width * height).map(sample).collect()
    };
    Frame {
        width: WIDTH as u32,
        height: HEIGHT as u32,
        planes: [
            plane(WIDTH, HEIGHT, 2),
            plane(WIDTH / 2, HEIGHT / 2, 1),
            plane(WIDTH / 2, HEIGHT / 2, 4),
        ],
        full_range: false,
        color_codes: [1; 3],
        alpha: None,
    }
}

fn encode(codec: Codec, threads: Threads) -> Stream {
    let mut config = EncoderConfig::new(WIDTH as u32, HEIGHT as u32, 25);
    config.keyframe_interval = KEY_DISTANCE;
    let mut encoder: Encoder = threads.run(|| open_encoder(codec, config, &Choice::default()).unwrap().coder);
    let mut packets = Vec::new();
    for number in 0..PICTURES {
        threads.run(|| encoder.send(&picture(number)).unwrap());
        packets.extend(threads.run(|| encoder.receive()));
    }
    threads.run(|| encoder.flush().unwrap());
    while let Some(packet) = threads.run(|| encoder.receive()) {
        packets.push(packet);
    }
    let config = encoder.codec_config();
    threads.run(move || drop(encoder));
    Stream { config, packets }
}

fn decode(mut decoder: Decoder, packets: &[EncodedPacket], threads: Threads) -> Vec<Decoded> {
    let mut frames = Vec::new();
    for packet in packets {
        let packet = Packet {
            track: 0,
            offset: 0,
            pts: Some(packet.pts),
            dts: Some(packet.dts),
            key: packet.key,
            new_config: None,
            data: packet.data.as_slice().into(),
        };
        threads.run(|| decoder.send(&packet).unwrap());
        frames.extend(threads.run(|| decoder.receive()));
    }
    threads.run(|| decoder.flush().unwrap());
    while let Some(frame) = threads.run(|| decoder.receive()) {
        frames.push(frame);
    }
    threads.run(move || drop(decoder));
    frames
}

fn in_software(codec: Codec, stream: &Stream) -> Vec<Decoded> {
    let decoder: Decoder = match codec {
        Codec::H264 => Box::new(H264Decoder::new(&stream.config, Limits::default()).unwrap()),
        _ => Box::new(HevcDecoder::new(&stream.config, Limits::default()).unwrap()),
    };
    decode(decoder, &stream.packets, Threads::One)
}

fn in_hardware(codec: Codec, stream: &Stream, threads: Threads) -> Vec<Decoded> {
    let codec = match codec {
        Codec::H264 => VideoCodec::H264,
        _ => VideoCodec::Hevc,
    };
    let open = || open_decoder(codec, &stream.config, Limits::default(), &Choice::default());
    decode(threads.run(open).unwrap().coder, &stream.packets, threads)
}

fn is_whole(frames: &[Decoded]) -> bool {
    frames.len() == PICTURES && frames.iter().all(|frame| !frame.damaged)
}

#[test]
#[ignore = "needs a graphics card"]
fn another_thread_goes_on_with_an_encoder() {
    for codec in CODECS {
        let (expected, moved) = (encode(codec, Threads::One), encode(codec, Threads::New));
        assert!(is_whole(&in_software(codec, &moved)), "{codec}");
        assert_eq!(expected.config, moved.config, "{codec}");
        assert!(expected.packets == moved.packets, "{codec}: other packets");
    }
}

#[test]
#[ignore = "needs a graphics card"]
fn another_thread_goes_on_with_a_decoder() {
    for codec in CODECS {
        let stream = encode(codec, Threads::One);
        let expected = in_software(codec, &stream);
        assert!(is_whole(&expected), "{codec}");
        for threads in [Threads::One, Threads::New] {
            assert!(
                in_hardware(codec, &stream, threads) == expected,
                "{codec}: other samples"
            );
        }
    }
}

#[test]
#[ignore = "needs a graphics card"]
fn several_streams_at_once_do_not_mix() {
    for codec in CODECS {
        let expected = encode(codec, Threads::One);
        let frames = in_software(codec, &expected);
        thread::scope(|scope| {
            for _ in 0..STREAMS {
                scope.spawn(|| {
                    let stream = encode(codec, Threads::One);
                    assert!(stream.packets == expected.packets, "{codec}: other packets");
                    assert!(
                        in_hardware(codec, &stream, Threads::One) == frames,
                        "{codec}: other samples"
                    );
                });
            }
        });
    }
}
