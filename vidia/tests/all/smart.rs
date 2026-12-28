//! Cuts of H.264 and HEVC at any picture, where only the pictures around the cuts are encoded.
#![cfg(all(feature = "smart-cut", feature = "check", feature = "containers", feature = "codecs"))]

use std::{fs, ops::Range, time::Duration};

use vidia::{
    Cancel, ContainerFormat, Control, Error, Limits, VideoReader,
    check::{CheckOptions, Verdict, check},
    containers,
    edit::{Precision, TrimOptions, Trimmed, split, trim},
    encode::Quality,
    media::{Frame, TrackKind},
};

use crate::support::corpus;

/// Matroska has whole milliseconds, on both sides of a difference.
const TOLERANCE: f64 = 0.0021;
/// Decibels that encoded pictures have at least.
const LEAST_PSNR: f64 = 36.0;
/// With B pictures, key pictures at several places, open groups, sound, settings inside of the stream, or a changing rate.
const SAMPLES: [&str; 16] = [
    "h264/avc3_in_band.mp4",
    "h264/baseline_cavlc.mp4",
    "h264/cropped.mp4",
    "h264/main_cabac_b.mp4",
    "h264/open_gop.mp4",
    "hevc/closed_gop.mkv",
    "hevc/cropped.mp4",
    "hevc/in_band.mp4",
    "hevc/main.mp4",
    "hevc/open_gop.mp4",
    "hevc/slices.mp4",
    "hevc/weighted_fade.mp4",
    "mkv/audio_aac_5_1.mkv",
    "mp4/audio_faststart.mp4",
    "mp4/fragmented.mp4",
    "mp4/variable_rate.mp4",
];

type Shown = Vec<(f64, Frame)>;

fn shown(data: &[u8]) -> Shown {
    let mut reader = VideoReader::open(data, Limits::default(), &Cancel::default()).unwrap();
    std::iter::from_fn(|| reader.next_frame().unwrap()).collect()
}

fn sample(name: &str) -> Vec<u8> {
    fs::read(corpus().join(name)).unwrap()
}

fn options_for(parts: &[Range<f64>], container: ContainerFormat) -> TrimOptions {
    let time = Duration::from_secs_f64;
    let mut options = TrimOptions::keep(parts.iter().map(|part| time(part.start)..time(part.end)));
    options.precision = Precision::Encoded;
    options.container = Some(container);
    options
}

fn psnr(one: &Frame, other: &Frame) -> f64 {
    const PEAK: f64 = 255.0;
    let (one, other) = (one.to_bytes(), other.to_bytes());
    assert_eq!(one.len(), other.len());
    let error: f64 = one
        .iter()
        .zip(&other)
        .map(|(&one, &other)| f64::from(one.abs_diff(other)).powi(2))
        .sum();
    10.0 * (PEAK * PEAK * one.len() as f64 / error.max(1.0)).log10()
}

/// Exactly the pictures of the parts, all but the encoded ones untouched.
fn compare(name: &str, old: &Shown, cut: &Trimmed<'_>) {
    let mut file = Vec::new();
    cut.write_to(&mut file, &Control::default()).unwrap();
    let report = check(&file, &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Intact, "{name}: {:?}", report.problems);
    let mut wanted = Vec::new();
    let mut start = 0.0;
    for part in cut.parts() {
        let (from, to) = (part.start.as_secs_f64(), part.end.as_secs_f64());
        let inside = old
            .iter()
            .filter(|(time, _)| *time > from - 0.001 && *time < to - 0.001);
        wanted.extend(inside.map(|(time, frame)| (time - from + start, frame)));
        start += to - from;
    }
    let new = shown(&file);
    assert_eq!(new.len(), wanted.len(), "{name}");
    let mut changed = 0;
    for ((time, frame), (wanted_time, wanted)) in new.iter().zip(wanted) {
        assert!(
            (time - wanted_time).abs() < TOLERANCE,
            "{name}: {time} for {wanted_time}"
        );
        if frame.to_bytes() != wanted.to_bytes() {
            changed += 1;
            let psnr = psnr(frame, wanted);
            assert!(psnr > LEAST_PSNR, "{name}: {psnr} dB at {time}");
        }
    }
    assert!(changed <= cut.encoded_pictures(), "{name}: {changed} pictures changed");
}

/// Times and data of the packets of sound that are not the same as others.
fn sound(data: &[u8]) -> Vec<(f64, Vec<u8>)> {
    let mut demuxer = containers::open(data, Limits::default(), &Cancel::default()).unwrap();
    let tracks = demuxer.info().tracks.clone();
    let mut packets: Vec<(f64, Vec<u8>)> = Vec::new();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        let mut sounds = tracks
            .iter()
            .filter(|track| matches!(track.kind, TrackKind::Audio { .. }));
        if let (Some(track), Some(pts)) = (sounds.find(|track| track.id == packet.track), packet.pts) {
            packets.push((track.time_base.seconds(pts), packet.data.to_vec()));
        }
    }
    let all = packets.clone();
    packets.retain(|(_, data)| all.iter().filter(|(_, other)| other == data).count() == 1);
    packets
}

#[test]
fn sound_stays_in_step_behind_every_joint() {
    /// Packets begin so many seconds in front of a part at most.
    const LONGEST_PACKET: f64 = 0.12;
    for name in [
        "asf/h264.wmv",
        "flv/audio_aac.flv",
        "flv/audio_mp3.flv",
        "mkv/audio_aac_5_1.mkv",
        "mkv/audio_flac.mkv",
        "mp4/audio_ac3.mp4",
        "mp4/audio_faststart.mp4",
    ] {
        let data = sample(name);
        let old = sound(&data);
        assert!(!old.is_empty(), "{name}");
        for container in [ContainerFormat::Mp4, ContainerFormat::Matroska] {
            let parts = [0.05..0.21, 0.33..0.35, 0.47..0.68, 0.79..0.91];
            let cut = trim(&data, &options_for(&parts, container)).unwrap();
            let mut file = Vec::new();
            cut.write_to(&mut file, &Control::default()).unwrap();
            let mut later = 0.0;
            let parts: Vec<_> = cut
                .parts()
                .iter()
                .map(|part| {
                    let (start, end) = (part.start.as_secs_f64(), part.end.as_secs_f64());
                    let earlier = start - later;
                    later += end - start;
                    (start - LONGEST_PACKET..end, earlier)
                })
                .collect();
            assert_eq!(parts.len(), 4, "{name}");
            let mut found = 0;
            // the first packet may begin before the file does, which Matroska cannot say
            for (time, data) in sound(&file).iter().skip(1) {
                let Some((was, _)) = old.iter().find(|(_, other)| other == data) else {
                    continue;
                };
                let errors = parts.iter().filter(|(part, _)| part.contains(was));
                let errors = errors.map(|(_, earlier)| (time - (was - earlier)).abs());
                let error = errors.fold(f64::MAX, f64::min);
                assert!(error < TOLERANCE, "{name} in {container}: {error} s at {time}");
                found += 1;
            }
            assert!(found > 2, "{name} in {container}: {found} packets");
        }
    }
}

#[test]
fn cuts_are_exact_everywhere() {
    for name in SAMPLES {
        let data = sample(name);
        let old = shown(&data);
        let time = |share: f64| {
            let index = (old.len() as f64 * share) as usize;
            old[index.min(old.len() - 1)].0.max(0.0)
        };
        let mut encoded = 0;
        for container in [ContainerFormat::Mp4, ContainerFormat::Matroska] {
            for (from, to) in [(0.1, 0.9), (0.3, 0.7), (0.0, 0.45), (0.55, 1.0), (0.2, 0.3)] {
                let options = options_for(&[time(from)..time(to)], container);
                let cut = trim(&data, &options).unwrap();
                compare(name, &old, &cut);
                encoded += cut.encoded_pictures();
            }
            let parts = [time(0.05)..time(0.35), time(0.4)..time(0.5), time(0.6)..time(0.85)];
            compare(name, &old, &trim(&data, &options_for(&parts, container)).unwrap());
        }
        assert!(encoded > 0, "{name}");
    }
}

#[test]
fn only_what_is_needed_is_encoded() {
    let data = sample("mp4/audio_faststart.mp4");
    let everything = trim(&data, &options_for(&[0.0..1000.0], ContainerFormat::Mp4)).unwrap();
    assert_eq!(everything.encoded_pictures(), 0);
    let cut = trim(&data, &options_for(&[0.2..1000.0], ContainerFormat::Mp4)).unwrap();
    let pictures = shown(&data).len();
    assert!((1..pictures / 2).contains(&cut.encoded_pictures()));
}

#[test]
fn pieces_of_a_split_are_exact() {
    let data = sample("mp4/audio_faststart.mp4");
    let old = shown(&data);
    let options = TrimOptions {
        precision: Precision::Encoded,
        ..TrimOptions::default()
    };
    let borders = [0.31, 0.62].map(Duration::from_secs_f64);
    let pieces = split(&data, &borders, &options).unwrap();
    assert_eq!(pieces.len(), 3);
    for piece in &pieces {
        compare("a piece", &old, piece);
    }
    let count: usize = pieces
        .iter()
        .flat_map(Trimmed::parts)
        .map(|part| {
            let (start, end) = (part.start.as_secs_f64(), part.end.as_secs_f64());
            let inside = old
                .iter()
                .filter(|(time, _)| *time > start - 0.001 && *time < end - 0.001);
            inside.count()
        })
        .sum();
    assert_eq!(count, old.len());
}

#[test]
fn the_quality_of_encoded_pictures_can_be_chosen() {
    let data = sample("mp4/audio_faststart.mp4");
    let [coarse, fine] = [20, 95].map(|quality| {
        let mut options = options_for(&[0.2..1000.0], ContainerFormat::Mp4);
        options.quality = Quality::new(quality);
        let mut file = Vec::new();
        trim(&data, &options)
            .unwrap()
            .write_to(&mut file, &Control::default())
            .unwrap();
        file.len()
    });
    assert!(coarse < fine, "{coarse} and {fine} bytes");
}

#[test]
fn what_the_encoder_cannot_match_is_refused() {
    for name in [
        "h264/high10.mp4",
        "h264/high422.mp4",
        "h264/high444_cabac.mp4",
        "h264/interlaced_cabac.mp4",
        "avi/audio_mp3.avi",
        "hevc/main10.mp4",
        "hevc/yuv444.mp4",
    ] {
        let data = sample(name);
        let options = options_for(&[0.17..0.33], ContainerFormat::Mp4);
        let refused = trim(&data, &options);
        assert!(matches!(refused, Err(Error::Unsupported(_))), "{name}");
    }
}
