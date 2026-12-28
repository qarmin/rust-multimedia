//! Encoded pictures go through every muxer and come back through the demuxers and decoders of the library.
#![cfg(all(
    feature = "encode",
    feature = "mp4",
    feature = "mkv",
    feature = "avi",
    feature = "h264",
    feature = "mjpeg"
))]

use std::io::Cursor;

use widoe::{
    Cancel, ContainerFormat, Limits, VideoReader,
    check::{CheckOptions, Verdict, check},
    encode::{
        self, DecoderBuffer, EncoderConfig, EncoderInfo, Quality, Rate, Sampling, frame_from_rgb,
        mux::{FragmentedMp4, Muxer, MuxerOptions, VideoStream},
    },
    media::{Chroma, Frame, Plane, VideoCodec},
};

fn rgb(width: u32, height: u32, pixels: Vec<u8>) -> widoe::Image {
    widoe::Image::from_u8(width, height, imagia::ColorType::Rgb, pixels).unwrap()
}

const WIDTH: u32 = 80;
const HEIGHT: u32 = 48;
const FRAMES: usize = 12;

/// A gradient with a square that moves and a texture that stays, so that the motion has something to find.
fn picture(index: usize) -> Frame {
    let mut pixels = Vec::new();
    for y in 0..HEIGHT as usize {
        for x in 0..WIDTH as usize {
            let inside = (x + 40 > index * 3 + 20) && (x + 40 < index * 3 + 52) && (16..32).contains(&y);
            let texture = ((x * 7 + y * 13) % 17) as u8;
            let base = [(x * 3) as u8, (y * 5) as u8, 90];
            pixels.extend(if inside {
                [230, 40, 40]
            } else {
                base.map(|value| value / 2 + texture * 2)
            });
        }
    }
    frame_from_rgb(&rgb(WIDTH, HEIGHT, pixels))
}

/// Of the pictures converted to RGB, so that the range of the samples of a codec does not matter.
fn luma_psnr(a: &Frame, b: &Frame) -> f64 {
    let (a, b) = (a.to_rgb_buffer().pixels, b.to_rgb_buffer().pixels);
    let error: f64 = a
        .iter()
        .zip(&b)
        .map(|(&a, &b)| (f64::from(a) - f64::from(b)).powi(2))
        .sum::<f64>()
        / a.len() as f64;
    if error == 0.0 {
        99.0
    } else {
        10.0 * (255.0_f64 * 255.0 / error).log10()
    }
}

fn encode_file(codec: VideoCodec, format: ContainerFormat, quality: u8, keyframe_interval: u32) -> Vec<u8> {
    let mut config = EncoderConfig::new(WIDTH, HEIGHT, 25);
    config.rate = Quality::nearest(quality).into();
    config.keyframe_interval = keyframe_interval;
    let mut encoder = encode::open(codec, config).unwrap();
    let mut muxer = None;
    for index in 0..FRAMES {
        encoder.send(&picture(index)).unwrap();
        let muxer = muxer.get_or_insert_with(|| {
            let stream = VideoStream::new(codec, &config, encoder.codec_config());
            Muxer::new(format, Cursor::new(Vec::new()), &stream).unwrap()
        });
        while let Some(packet) = encoder.receive() {
            muxer.write(&packet).unwrap();
        }
    }
    let mut muxer = muxer.unwrap();
    encoder.flush().unwrap();
    while let Some(packet) = encoder.receive() {
        muxer.write(&packet).unwrap();
    }
    muxer.finish().unwrap().into_inner()
}

fn decode_all(data: &[u8]) -> Vec<Frame> {
    let mut reader = VideoReader::open(data, Limits::default(), &Cancel::default()).unwrap();
    std::iter::from_fn(|| reader.next_frame().unwrap().map(|(_, frame)| frame)).collect()
}

fn roundtrip(codec: VideoCodec, format: ContainerFormat, minimum_psnr: f64) {
    let data = encode_file(codec, format, 80, 5);
    let frames = decode_all(&data);
    assert_eq!(frames.len(), FRAMES, "{codec} in {format}");
    for (index, frame) in frames.iter().enumerate() {
        let psnr = luma_psnr(&picture(index), frame);
        assert!(
            psnr > minimum_psnr,
            "{codec} in {format}: picture {index} has {psnr:.1} dB"
        );
    }
    let report = check(&data, &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Intact, "{codec} in {format}");
}

#[test]
fn h264_in_every_container() {
    for format in [ContainerFormat::Mp4, ContainerFormat::Matroska, ContainerFormat::Avi] {
        roundtrip(VideoCodec::H264, format, 38.0);
    }
}

#[test]
fn mjpeg_in_every_container() {
    for format in [ContainerFormat::Mp4, ContainerFormat::Matroska, ContainerFormat::Avi] {
        roundtrip(VideoCodec::Mjpeg, format, 30.0);
    }
}

#[cfg(all(feature = "hevc", feature = "encode-hevc"))]
#[test]
fn hevc_in_mp4_and_matroska() {
    for format in [ContainerFormat::Mp4, ContainerFormat::Matroska] {
        roundtrip(VideoCodec::Hevc, format, 30.0);
    }
}

#[cfg(all(feature = "mpeg4", feature = "encode-mpeg4"))]
#[test]
fn mpeg4_in_every_container() {
    for format in [ContainerFormat::Mp4, ContainerFormat::Matroska, ContainerFormat::Avi] {
        roundtrip(VideoCodec::Mpeg4Part2, format, 30.0);
    }
}

#[cfg(all(feature = "mpeg2", feature = "encode-mpeg2"))]
#[test]
fn mpeg2_in_every_container() {
    for format in [ContainerFormat::Mp4, ContainerFormat::Matroska, ContainerFormat::Avi] {
        roundtrip(VideoCodec::Mpeg2, format, 30.0);
    }
}

#[cfg(all(feature = "ffv1", feature = "encode-ffv1"))]
#[test]
fn ffv1_in_every_container() {
    for format in [ContainerFormat::Matroska, ContainerFormat::Avi, ContainerFormat::Mp4] {
        roundtrip(VideoCodec::Ffv1, format, 50.0);
    }
}

#[cfg(all(feature = "vp9", feature = "encode-vp9"))]
#[test]
fn vp9_in_ivf_matroska_and_mp4() {
    for format in [ContainerFormat::Ivf, ContainerFormat::Matroska, ContainerFormat::Mp4] {
        roundtrip(VideoCodec::Vp9, format, 30.0);
    }
}

#[cfg(all(feature = "av1", feature = "encode-av1"))]
#[test]
fn av1_in_every_container_that_takes_it() {
    for format in [ContainerFormat::Mp4, ContainerFormat::Matroska, ContainerFormat::Ivf] {
        roundtrip(VideoCodec::Av1, format, 30.0);
    }
}

#[cfg(all(feature = "vp8", feature = "ivf"))]
#[test]
fn vp8_in_ivf_matroska_and_mp4() {
    for format in [ContainerFormat::Ivf, ContainerFormat::Matroska, ContainerFormat::Mp4] {
        roundtrip(VideoCodec::Vp8, format, 30.0);
    }
}

#[test]
fn bit_rate_is_followed() {
    const SECONDS: usize = 4;
    /// Nothing moves any more after these pictures, and a still video takes fewer bits than it may.
    const MOVING: usize = 30;
    for (codec, target) in [(VideoCodec::H264, 30_000_u32), (VideoCodec::Mjpeg, 250_000)] {
        let mut config = EncoderConfig::new(WIDTH, HEIGHT, 25);
        config.rate = Rate::Bitrate(target);
        let mut encoder = encode::open(codec, config).unwrap();
        let mut bytes = 0;
        for index in 0..SECONDS * 25 {
            encoder.send(&picture(index % MOVING)).unwrap();
            while let Some(packet) = encoder.receive() {
                bytes += packet.data.len();
            }
        }
        let actual = bytes as f64 * 8.0 / SECONDS as f64;
        assert!(
            (actual / f64::from(target) - 1.0).abs() < 0.35,
            "{codec}: {actual} bits per second"
        );
    }
}

#[test]
fn pictures_are_small_enough_for_the_buffer_of_a_player() {
    const BITS_PER_SECOND: u32 = 300_000;
    const SHARE: usize = BITS_PER_SECOND as usize / 25;
    const BUFFER: usize = 3 * SHARE;
    for info in EncoderInfo::all() {
        let mut config = EncoderConfig::new(WIDTH, HEIGHT, 25);
        config.rate = Rate::Bitrate(BITS_PER_SECOND);
        config.keyframe_interval = 8;
        config.decoder_buffer = Some(DecoderBuffer {
            bits: BUFFER as u32,
            bits_per_second: BITS_PER_SECOND,
        });
        let encoder = encode::open(info.codec, config);
        assert_eq!(encoder.is_ok(), info.limits_buffer, "{}", info.codec);
        let Ok(mut encoder) = encoder else { continue };
        for index in 0..3 * FRAMES {
            encoder.send(&picture(index % FRAMES)).unwrap();
        }
        encoder.flush().unwrap();
        let mut level = BUFFER;
        for number in 0.. {
            let Some(packet) = encoder.receive() else { break };
            let left = level.checked_sub(packet.data.len() * 8);
            let left = left.unwrap_or_else(|| panic!("{}: picture {number} comes too late", info.codec));
            level = BUFFER.min(left + SHARE);
        }
    }
}

#[test]
fn quality_trades_size_for_fidelity() {
    for codec in [VideoCodec::H264, VideoCodec::Mjpeg] {
        let small = encode_file(codec, ContainerFormat::Mp4, 20, 5);
        let large = encode_file(codec, ContainerFormat::Mp4, 95, 5);
        assert!(small.len() < large.len(), "{codec}");
        let coarse = luma_psnr(&picture(3), &decode_all(&small)[3]);
        let fine = luma_psnr(&picture(3), &decode_all(&large)[3]);
        assert!(coarse < fine, "{codec}: {coarse} against {fine}");
    }
}

#[test]
fn fragments_survive_when_writing_breaks_off() {
    const GROUP: u32 = 4;
    let mut config = EncoderConfig::new(WIDTH, HEIGHT, 25);
    config.keyframe_interval = GROUP;
    let mut encoder = encode::open(VideoCodec::H264, config).unwrap();
    for index in 0..FRAMES {
        encoder.send(&picture(index)).unwrap();
    }
    encoder.flush().unwrap();
    let stream = VideoStream::new(VideoCodec::H264, &config, encoder.codec_config());
    let mut muxer = FragmentedMp4::new(Vec::new(), &stream, &MuxerOptions::default()).unwrap();
    while let Some(packet) = encoder.receive() {
        muxer.write(&packet).unwrap();
    }
    let data = muxer.finish().unwrap();
    assert_eq!(decode_all(&data).len(), FRAMES);
    assert_eq!(check(&data, &CheckOptions::default()).unwrap().verdict, Verdict::Intact);
    let last = data.windows(4).rposition(|kind| kind == b"moof").unwrap() - 4;
    let left = decode_all(&data[..last]).len();
    assert!(left > 0 && left < FRAMES, "{left} pictures");
}

#[test]
fn odd_sizes_are_cropped() {
    let rgb = rgb(37, 23, (0..37 * 23 * 3).map(|index| (index * 5 % 256) as u8).collect());
    let frame = frame_from_rgb(&rgb);
    let config = EncoderConfig::new(37, 23, 25);
    let mut encoder = encode::open(VideoCodec::Mjpeg, config).unwrap();
    encoder.send(&frame).unwrap();
    let stream = VideoStream::new(VideoCodec::Mjpeg, &config, Vec::new());
    let mut muxer = Muxer::new(ContainerFormat::Avi, Cursor::new(Vec::new()), &stream).unwrap();
    muxer.write(&encoder.receive().unwrap()).unwrap();
    let frames = decode_all(&muxer.finish().unwrap().into_inner());
    assert_eq!((frames[0].width, frames[0].height), (37, 23));
}

#[test]
fn h264_refuses_odd_sizes() {
    assert!(encode::open(VideoCodec::H264, EncoderConfig::new(37, 23, 25)).is_err());
}

#[cfg(all(feature = "hevc", feature = "av1", feature = "encode-hevc", feature = "encode-av1"))]
#[test]
fn small_and_odd_pictures_of_hevc_and_av1() {
    let sizes = [
        (2, 2, VideoCodec::Hevc),
        (18, 34, VideoCodec::Hevc),
        (34, 18, VideoCodec::Av1),
        (37, 23, VideoCodec::Av1),
        (1, 1, VideoCodec::Av1),
    ];
    for (width, height, codec) in sizes {
        let config = EncoderConfig::new(width, height, 25);
        let mut encoder = encode::open(codec, config).unwrap();
        let mut muxer = None;
        for index in 0..4_usize {
            let pixels = (0..width * height * 3)
                .map(|position| ((position as usize * 7 + index * 31) % 251) as u8)
                .collect();
            let frame = frame_from_rgb(&rgb(width, height, pixels));
            encoder.send(&frame).unwrap();
            let muxer = muxer.get_or_insert_with(|| {
                let stream = VideoStream::new(codec, &config, encoder.codec_config());
                Muxer::new(ContainerFormat::Matroska, Cursor::new(Vec::new()), &stream).unwrap()
            });
            while let Some(packet) = encoder.receive() {
                muxer.write(&packet).unwrap();
            }
        }
        encoder.flush().unwrap();
        let mut muxer = muxer.unwrap();
        while let Some(packet) = encoder.receive() {
            muxer.write(&packet).unwrap();
        }
        let frames = decode_all(&muxer.finish().unwrap().into_inner());
        assert_eq!(frames.len(), 4, "{codec} {width}x{height}");
        assert_eq!((frames[0].width, frames[0].height), (width, height));
    }
}

/// The table that programs are made after says what the encoders say.
#[test]
fn the_table_in_the_documentation_is_true() {
    let yes = |is_so: bool| if is_so { "yes" } else { "no" };
    let row = |info: EncoderInfo| {
        let containers: Vec<_> = info.containers.iter().map(ToString::to_string).collect();
        let speeds: Vec<_> = info.speeds.iter().map(ToString::to_string).collect();
        format!(
            "| {} | `{}` | {} | {} | {} | {} | {} | {}x{} |\n",
            info.codec,
            info.codec.short_name(),
            containers.join(", "),
            yes(info.obeys_bitrate),
            if speeds.len() > 1 {
                speeds.join(", ")
            } else {
                "one".to_owned()
            },
            yes(info.is_lossless),
            yes(info.has_old_form),
            info.largest.0,
            info.largest.1,
        )
    };
    let table: String = EncoderInfo::all().into_iter().map(row).collect();
    // Git may check the file out with the line ends of Windows
    let text = include_str!("../../docs/BEST_PRACTICES.md").replace("\r\n", "\n");
    assert!(text.contains(&table), "it should be\n{table}");
}

#[test]
fn a_file_may_have_tags_or_its_index_in_front() {
    let tags = vec![("TITLE".to_owned(), "A square".to_owned())];
    let file = |format: ContainerFormat, options: &MuxerOptions| {
        let config = EncoderConfig::new(WIDTH, HEIGHT, 25);
        let mut encoder = encode::open(VideoCodec::Mjpeg, config).unwrap();
        let stream = VideoStream::new(VideoCodec::Mjpeg, &config, encoder.codec_config());
        let mut muxer = Muxer::with_options(format, Cursor::new(Vec::new()), &stream, options)?;
        for index in 0..FRAMES {
            encoder.send(&picture(index)).unwrap();
            while let Some(packet) = encoder.receive() {
                muxer.write(&packet).unwrap();
            }
        }
        encoder.flush().unwrap();
        while let Some(packet) = encoder.receive() {
            muxer.write(&packet).unwrap();
        }
        Ok::<_, widoe::Error>(muxer.finish().unwrap().into_inner())
    };
    let tagged = MuxerOptions {
        tags,
        ..MuxerOptions::default()
    };
    let in_front = MuxerOptions {
        expected_pictures: Some(FRAMES as u32),
        ..MuxerOptions::default()
    };
    for (format, options) in [
        (ContainerFormat::Matroska, &tagged),
        (ContainerFormat::Mp4, &tagged),
        (ContainerFormat::Avi, &tagged),
        (ContainerFormat::Mp4, &in_front),
    ] {
        let data = file(format, options).unwrap();
        assert_eq!(decode_all(&data).len(), FRAMES, "{format}");
        let report = check(&data, &CheckOptions::default()).unwrap();
        assert_eq!(report.verdict, Verdict::Intact, "{format}");
    }
    let unknown = MuxerOptions {
        tags: vec![("ENCODER_SETTINGS".to_owned(), "none".to_owned())],
        ..MuxerOptions::default()
    };
    file(ContainerFormat::Matroska, &unknown).unwrap();
    file(ContainerFormat::Mp4, &unknown).unwrap_err();
    file(ContainerFormat::Avi, &unknown).unwrap_err();
}

/// Coloured columns that 4:2:0 and 4:2:2 mix come back from 4:4:4, and coloured rows from both others.
#[test]
fn mjpeg_keeps_more_chroma_when_asked() {
    let lines = |is_column: bool| {
        let mut frame = encode::to_sampling(&picture(0), 8, Sampling::Yuv444);
        let columns = WIDTH as usize;
        let sample = |place: usize| {
            let line = if is_column { place % columns } else { place / columns };
            if line.is_multiple_of(2) { 90 } else { 160 }
        };
        frame.planes[1] = Plane::U8((0..columns * HEIGHT as usize).map(sample).collect());
        frame
    };
    let error = |sampling: Sampling, chroma: Chroma, frame: &Frame| {
        let mut config = EncoderConfig::new(WIDTH, HEIGHT, 25);
        config.rate = Quality::nearest(90).into();
        config.sampling = sampling;
        let mut encoder = encode::open(VideoCodec::Mjpeg, config).unwrap();
        encoder.send(&encode::to_sampling(frame, 8, sampling)).unwrap();
        let stream = VideoStream::new(VideoCodec::Mjpeg, &config, encoder.codec_config());
        let mut muxer = Muxer::new(ContainerFormat::Avi, Cursor::new(Vec::new()), &stream).unwrap();
        muxer.write(&encoder.receive().unwrap()).unwrap();
        let decoded = decode_all(&muxer.finish().unwrap().into_inner()).remove(0);
        assert_eq!(decoded.chroma, chroma);
        let (old, new) = (frame.to_rgb_buffer().pixels, decoded.to_rgb_buffer().pixels);
        let sum: f64 = old
            .iter()
            .zip(&new)
            .map(|(&old, &new)| (f64::from(old) - f64::from(new)).abs())
            .sum();
        sum / old.len() as f64
    };
    let (columns, rows) = (lines(true), lines(false));
    let small = error(Sampling::Yuv420, Chroma::Yuv420, &rows);
    assert!(error(Sampling::Yuv422, Chroma::Yuv422, &rows) < small / 2.0);
    let half = error(Sampling::Yuv422, Chroma::Yuv422, &columns);
    assert!(error(Sampling::Yuv444, Chroma::Yuv444, &columns) < half / 2.0);
    let mut config = EncoderConfig::new(WIDTH, HEIGHT, 25);
    config.sampling = Sampling::Yuv444;
    assert!(encode::open(VideoCodec::H264, config).is_err());
}
