//! What the samples of a picture mean, told by containers and by codecs (see `scripts/make_samples.py`).
#![cfg(all(
    feature = "transcode",
    feature = "encode",
    feature = "containers",
    feature = "codecs"
))]

use std::{fs, path::Path};

use widoe::{
    Cancel, ContainerFormat, Control, Limits, VideoReader, codecs, containers,
    media::{ColorInfo, ContentLight, Frame, HdrInfo, MasteringScreen, Matrix, Track, VideoCodec},
    transcode::{Outcome, TranscodeOptions, transcode},
};

/// BT.2020 with the brightness of HDR10.
const HDR10: [u8; 3] = [9, 16, 9];

fn sample(name: &str) -> Vec<u8> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/colors");
    fs::read(folder.join(name)).unwrap()
}

/// The track and the first picture, whose colours may come from the container.
fn first(data: &[u8]) -> (Track, Frame) {
    let mut reader = VideoReader::open(data, Limits::default(), &Cancel::default()).unwrap();
    let (_, frame) = reader.next_frame().unwrap().unwrap();
    (reader.track().clone(), frame)
}

/// Colours as the stream alone tells them.
fn of_stream(data: &[u8], track: &Track) -> ColorInfo {
    let mut video = *track.video().unwrap();
    video.color = ColorInfo::default();
    let track = Track {
        kind: widoe::media::TrackKind::Video(video),
        ..track.clone()
    };
    let mut decoder = codecs::open(&track, Limits::default(), &Cancel::default()).unwrap();
    let mut demuxer = containers::open(data, Limits::default(), &Cancel::default()).unwrap();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        if packet.track == track.id {
            decoder.send(&packet).unwrap();
        }
    }
    decoder.flush().unwrap();
    decoder.receive().unwrap().color
}

#[test]
fn colors_come_from_the_container_when_the_stream_is_silent() {
    for name in ["container.mp4", "container.mkv"] {
        let (track, frame) = first(&sample(name));
        assert_eq!(track.video().unwrap().color.codes(), HDR10, "{name}");
        assert_eq!(frame.color.codes(), HDR10, "{name}");
        assert_eq!(of_stream(&sample(name), &track), ColorInfo::default(), "{name}");
    }
    for name in ["codec.hevc", "codec.obu"] {
        let (track, frame) = first(&sample(name));
        assert_eq!(track.video().unwrap().color, ColorInfo::default(), "{name}");
        assert_eq!(frame.color.codes(), HDR10, "{name}");
    }
}

#[test]
fn colors_stay_in_a_new_video() {
    for name in ["container.mp4", "container.mkv"] {
        let data = sample(name);
        for codec in [
            VideoCodec::H264,
            VideoCodec::Hevc,
            VideoCodec::Av1,
            VideoCodec::Vp9,
            VideoCodec::Mpeg4Part2,
            VideoCodec::Mpeg2,
        ] {
            let options = TranscodeOptions::new(codec);
            let mut new = Vec::new();
            let job = transcode(&data, &options).unwrap();
            assert!(matches!(
                job.write_to(&mut new, &Control::default()).unwrap(),
                Outcome::Written(_)
            ));
            let (track, frame) = first(&new);
            assert_eq!(track.video().unwrap().color.codes(), HDR10, "{name} {codec}");
            assert_eq!(frame.color.codes(), HDR10, "{name} {codec}");
            assert_eq!(of_stream(&new, &track).matrix, Matrix::Bt2020, "{name} {codec}");
        }
    }
}

#[test]
fn colors_move_into_another_container() {
    for (name, container) in [
        ("container.mp4", ContainerFormat::Matroska),
        ("container.mkv", ContainerFormat::Mp4),
    ] {
        let data = sample(name);
        let options = widoe::edit::TrimOptions {
            container: Some(container),
            ..Default::default()
        };
        let mut new = Vec::new();
        widoe::edit::trim(&data, &options)
            .unwrap()
            .write_to(&mut new, &Control::default())
            .unwrap();
        let (track, _) = first(&new);
        assert_eq!(track.video().unwrap().color.codes(), HDR10, "{name}");
    }
}

const LIGHT: HdrInfo = HdrInfo {
    screen: Some(MasteringScreen {
        primaries: [[34_000, 16_000], [13_250, 34_500], [7_500, 3_000]],
        white: [15_635, 16_450],
        max_luminance: 10_000_000,
        min_luminance: 1,
    }),
    content: Some(ContentLight {
        max_content: 1000,
        max_average: 400,
    }),
};

fn light_of(data: &[u8]) -> HdrInfo {
    first(data).0.video().unwrap().hdr
}

/// Encodes the first file, whose stream alone tells it, then each new file again into the next container.
#[test]
fn light_of_the_screen_reaches_every_new_file() {
    let mut data = sample("light.mp4");
    assert_eq!(light_of(&data), HdrInfo::default());
    for (codec, container) in [
        (VideoCodec::Hevc, ContainerFormat::Matroska),
        (VideoCodec::Hevc, ContainerFormat::Matroska),
        (VideoCodec::Hevc, ContainerFormat::Mp4),
        (VideoCodec::Hevc, ContainerFormat::Mp4),
        (VideoCodec::Vp9, ContainerFormat::Matroska),
        (VideoCodec::Vp9, ContainerFormat::Mp4),
        (VideoCodec::Hevc, ContainerFormat::Matroska),
    ] {
        let mut options = TranscodeOptions::new(codec);
        options.container = Some(container);
        let mut new = Vec::new();
        let job = transcode(&data, &options).unwrap();
        assert!(matches!(
            job.write_to(&mut new, &Control::default()).unwrap(),
            Outcome::Written(_)
        ));
        assert_eq!(light_of(&new), LIGHT, "{codec} {container}");
        if (codec, container) == (VideoCodec::Vp9, ContainerFormat::Matroska) {
            assert!(
                first(&new).0.codec_config.is_empty(),
                "Matroska has no place for settings of VP9"
            );
        }
        assert_eq!(first(&new).1.bit_depth, 10, "{codec} {container}");
        data = new;
    }
}

#[test]
fn a_copied_stream_tells_the_container_about_the_light() {
    for container in [ContainerFormat::Matroska, ContainerFormat::Mp4] {
        let options = widoe::edit::TrimOptions {
            container: Some(container),
            ..Default::default()
        };
        let mut new = Vec::new();
        let data = sample("light.mp4");
        let job = widoe::edit::trim(&data, &options).unwrap();
        job.write_to(&mut new, &Control::default()).unwrap();
        // nothing is described anew in the same container
        let expected = if container == ContainerFormat::Mp4 {
            HdrInfo::default()
        } else {
            LIGHT
        };
        assert_eq!(light_of(&new), expected, "{container}");
    }
}

/// Asked for, for old players, and where 10 bits become 8 or the codec cannot tell its colours.
#[test]
fn high_dynamic_range_becomes_the_usual_one() {
    const BT709: [u8; 3] = [1; 3];
    let mut data = Vec::new();
    let options = widoe::edit::TrimOptions {
        container: Some(ContainerFormat::Matroska),
        ..Default::default()
    };
    let sample = sample("light.mp4");
    let job = widoe::edit::trim(&sample, &options).unwrap();
    job.write_to(&mut data, &Control::default()).unwrap();
    assert_eq!(light_of(&data), LIGHT);
    let old = first(&data).1.to_rgb_buffer();
    let asked = |options: &mut TranscodeOptions| options.to_standard_range = true;
    let for_old_players = |options: &mut TranscodeOptions| options.for_old_players = true;
    let as_usual = |_: &mut TranscodeOptions| {};
    let ways: [(VideoCodec, u8, &dyn Fn(&mut TranscodeOptions)); 6] = [
        (VideoCodec::Hevc, 10, &asked),
        (VideoCodec::Hevc, 8, &for_old_players),
        (VideoCodec::H264, 8, &as_usual),
        (VideoCodec::Vp9, 10, &asked),
        (VideoCodec::Vp9, 8, &for_old_players),
        (VideoCodec::Vp8, 8, &as_usual),
    ];
    for (codec, bit_depth, change) in ways {
        let mut options = TranscodeOptions::new(codec);
        options.container = Some(ContainerFormat::Matroska);
        options.target = widoe::encode::Quality::new(95).unwrap().into();
        change(&mut options);
        let mut new = Vec::new();
        let job = transcode(&data, &options).unwrap();
        let Outcome::Written(summary) = job.write_to(&mut new, &Control::default()).unwrap() else {
            panic!("not written");
        };
        assert!(summary.lost_dynamic_range, "{codec}");
        assert_eq!((summary.old_bit_depth, summary.bit_depth), (10, bit_depth), "{codec}");
        let (track, frame) = first(&new);
        let video = track.video().unwrap();
        assert_eq!(video.hdr, HdrInfo::default(), "{codec}");
        let expected = if codec == VideoCodec::Vp8 { [1, 1, 6] } else { BT709 };
        assert_eq!(video.color.codes(), expected, "{codec}");
        let new = frame.to_rgb_buffer();
        let differences = old.pixels.iter().zip(&new.pixels);
        let sum: u32 = differences.map(|(old, new)| u32::from(old.abs_diff(*new))).sum();
        let mean = f64::from(sum) / old.pixels.len() as f64;
        assert!(mean < 6.0, "{codec}: {mean}");
    }
}
