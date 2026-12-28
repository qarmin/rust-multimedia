//! Sound that somebody else encoded goes through the muxers and comes back through the demuxers.
#![cfg(all(
    feature = "encode",
    feature = "mp4",
    feature = "mkv",
    feature = "avi",
    feature = "mjpeg"
))]

use std::io::Cursor;

use vidia::{
    Cancel, ContainerFormat, Limits, VideoReader, containers,
    encode::{
        self, EncodedPacket, EncoderConfig,
        mux::{FragmentedMp4, Muxer, MuxerOptions, SoundCodec, SoundStream, VideoStream},
        to_sampling,
    },
    media::{AudioCodec, TrackKind, VideoCodec},
};

const SIZE: (u32, u32) = (48, 32);
const PICTURES: usize = 12;
const RATE: u32 = 48_000;
/// Samples in a packet of AAC, and those that its encoder adds at the start.
const LENGTH: u32 = 1024;
const PACKETS: u32 = 24;
/// AAC-LC with two channels at 48 kHz.
const SETTINGS: [u8; 2] = [0x11, 0x90];

fn options() -> MuxerOptions {
    MuxerOptions {
        sound: Some(SoundStream {
            codec: SoundCodec::Aac,
            sample_rate: RATE,
            channels: 2,
            lead: LENGTH,
            codec_config: SETTINGS.to_vec(),
        }),
        ..MuxerOptions::default()
    }
}

/// Nothing decodes it.
fn sound(index: u32) -> Vec<u8> {
    vec![index as u8; 5 + index as usize]
}

fn video() -> (VideoStream, Vec<EncodedPacket>) {
    let config = EncoderConfig::new(SIZE.0, SIZE.1, 25);
    let mut encoder = encode::open(VideoCodec::Mjpeg, config).unwrap();
    let pixels = (0..SIZE.0 * SIZE.1 * 3).map(|index| (index % 200) as u8).collect();
    let image = vidia::Image::from_u8(SIZE.0, SIZE.1, imagia::ColorType::Rgb, pixels).unwrap();
    let frame = to_sampling(&encode::frame_from_rgb(&image), 8, encode::Sampling::Yuv420);
    for _ in 0..PICTURES {
        encoder.send(&frame).unwrap();
    }
    encoder.flush().unwrap();
    let stream = VideoStream::new(VideoCodec::Mjpeg, &config, encoder.codec_config());
    (stream, std::iter::from_fn(|| encoder.receive()).collect())
}

/// Two packets of sound for every picture, which are about as long.
fn sound_of(picture: usize) -> std::ops::Range<u32> {
    let first = 2 * picture as u32;
    first..first + 2
}

fn check_file(data: &[u8], what: &str) {
    let mut reader = VideoReader::open(data, Limits::default(), &Cancel::default()).unwrap();
    let pictures = std::iter::from_fn(|| reader.next_frame().unwrap()).count();
    assert_eq!(pictures, PICTURES, "{what}");
    let mut demuxer = containers::open(data, Limits::default(), &Cancel::default()).unwrap();
    let track = demuxer.info().tracks[1].clone();
    let TrackKind::Audio {
        codec,
        sample_rate,
        channels,
    } = track.kind
    else {
        panic!("{what}: no sound");
    };
    assert_eq!((codec, sample_rate, channels), (AudioCodec::Aac, RATE, 2), "{what}");
    assert_eq!(track.codec_config, SETTINGS, "{what}");
    let mut count = 0;
    while let Some(packet) = demuxer.next_packet().unwrap() {
        if packet.track != track.id {
            continue;
        }
        assert_eq!(*packet.data, *sound(count), "{what}");
        let time = track.time_base.seconds(packet.pts.unwrap());
        let expected = f64::from(LENGTH) * (f64::from(count) - 1.0) / f64::from(RATE);
        assert!((time - expected).abs() < 0.003, "{what}: packet {count} at {time}");
        count += 1;
    }
    assert_eq!(count, PACKETS, "{what}");
}

#[test]
fn sound_goes_along_with_the_video() {
    let (stream, packets) = video();
    for format in [ContainerFormat::Mp4, ContainerFormat::Matroska] {
        let mut muxer = Muxer::with_options(format, Cursor::new(Vec::new()), &stream, &options()).unwrap();
        for (index, packet) in packets.iter().enumerate() {
            muxer.write(packet).unwrap();
            for number in sound_of(index) {
                muxer.write_sound(&sound(number), LENGTH).unwrap();
            }
        }
        check_file(&muxer.finish().unwrap().into_inner(), &format.to_string());
    }
    let refused = Muxer::with_options(ContainerFormat::Avi, Cursor::new(Vec::new()), &stream, &options());
    assert!(refused.is_err());
}

#[test]
fn avi_holds_mp3_and_texts() {
    /// In every frame of MPEG-1.
    const SAMPLES: u32 = 1152;
    let (stream, packets) = video();
    let options = MuxerOptions {
        tags: vec![("TITLE".to_owned(), "a title".to_owned())],
        sound: Some(SoundStream {
            codec: SoundCodec::Mp3,
            sample_rate: RATE,
            channels: 2,
            lead: 0,
            codec_config: Vec::new(),
        }),
        ..MuxerOptions::default()
    };
    let mut muxer = Muxer::with_options(ContainerFormat::Avi, Cursor::new(Vec::new()), &stream, &options).unwrap();
    for (index, packet) in packets.iter().enumerate() {
        muxer.write(packet).unwrap();
        for number in sound_of(index) {
            muxer.write_sound(&sound(number), SAMPLES).unwrap();
        }
    }
    let file = muxer.finish().unwrap().into_inner();
    assert!(file.windows(8).any(|bytes| bytes == b"a title\0"));
    let mut demuxer = containers::open(&file, Limits::default(), &Cancel::default()).unwrap();
    let track = demuxer.info().tracks[1].clone();
    let mut count = 0;
    while let Some(packet) = demuxer.next_packet().unwrap() {
        if packet.track == track.id {
            assert_eq!(*packet.data, *sound(count));
            let time = track.time_base.seconds(packet.pts.unwrap());
            let expected = f64::from(SAMPLES * count) / f64::from(RATE);
            assert!((time - expected).abs() < 1e-6, "packet {count} at {time}");
            count += 1;
        }
    }
    assert_eq!(count, PACKETS);
}

#[test]
fn fragments_hold_sound_as_well() {
    let (stream, packets) = video();
    let mut muxer = FragmentedMp4::new(Vec::new(), &stream, &options()).unwrap();
    for (index, packet) in packets.iter().enumerate() {
        for number in sound_of(index) {
            muxer.write_sound(&sound(number), LENGTH).unwrap();
        }
        muxer.write(packet).unwrap();
    }
    check_file(&muxer.finish().unwrap(), "fragments");
}
