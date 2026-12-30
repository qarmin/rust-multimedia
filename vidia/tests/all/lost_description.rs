//! Matroska, AVI and FLV files without everything in front of their first picture, as those whose start was overwritten.
#![cfg(all(feature = "repair", feature = "containers", feature = "codecs", feature = "sound"))]

use vidia::{
    Cancel, Limits, Threads, containers,
    media::VideoTrack,
    repair::{Method, Outcome, RepairOptions, repair},
};

use crate::repair::read;

const SAMPLES: [&str; 16] = [
    "mkv/audio.mkv",
    "mkv/audio_aac_5_1.mkv",
    "mkv/audio_eac3.mkv",
    "mkv/audio_flac.mkv",
    "mkv/audio_mp3.mkv",
    "mkv/audio_opus.mkv",
    "mkv/live.mkv",
    "hevc/closed_gop.mkv",
    "vp8/good.webm",
    "vp9/profile0.webm",
    "mpeg2/leading.mkv",
    "av1/svt_10bit.webm",
    "avi/audio_mp3.avi",
    "avi/audio_pcm.avi",
    "flv/audio_aac.flv",
    "flv/audio_mp3.flv",
];

const CLUSTER: &[u8] = b"\x1F\x43\xB6\x75";
const MOVI: &[u8] = b"movi";
const FLV_HEADER: usize = 13;

fn find(data: &[u8], text: &[u8]) -> usize {
    data.windows(text.len()).position(|bytes| bytes == text).unwrap()
}

/// Behind the notes and the settings of the codecs.
fn first_tag_of_media(data: &[u8]) -> usize {
    const HEADER: usize = 11;
    const SIZE: usize = 4;
    const NOTES: u8 = 18;
    let mut position = FLV_HEADER;
    loop {
        let tag = &data[position..];
        let size = u32::from_be_bytes([0, tag[1], tag[2], tag[3]]) as usize;
        let is_settings = matches!(
            (tag[0], tag[HEADER], tag[HEADER + 1]),
            (9, 0x17, 0) | (8, 0xA0..=0xAF, 0)
        );
        if tag[0] != NOTES && !is_settings {
            return position;
        }
        position += HEADER + size + SIZE;
    }
}

fn without_description(name: &str) -> Vec<u8> {
    let data = read(name);
    let start = match name.rsplit_once('.').unwrap().1 {
        "avi" => find(&data, MOVI) + MOVI.len(),
        "flv" => first_tag_of_media(&data),
        _ => find(&data, CLUSTER),
    };
    data[start..].to_vec()
}

/// The size of the pictures, their seconds, and the packets of video and of sound.
fn content(data: &[u8]) -> (VideoTrack, f64, [Vec<Vec<u8>>; 2]) {
    let mut demuxer = containers::open(data, Limits::default(), &Cancel::default()).unwrap();
    let tracks = demuxer.info().tracks.clone();
    let video = tracks.iter().find(|track| track.video().is_some()).unwrap();
    let mut packets = [Vec::new(), Vec::new()];
    let mut times = Vec::new();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        let is_video = packet.track == video.id;
        if is_video {
            times.extend(packet.pts.or(packet.dts));
        }
        packets[usize::from(!is_video)].push(packet.data.into_owned());
    }
    let length = times.iter().max().unwrap() - times.iter().min().unwrap();
    (*video.video().unwrap(), video.time_base.seconds(length), packets)
}

#[test]
fn a_description_is_written_from_the_packets() {
    let options = RepairOptions {
        threads: Threads::new(4),
        ..RepairOptions::default()
    };
    for name in SAMPLES {
        let data = without_description(name);
        let Outcome::Repaired(result) = repair(&data, &options).unwrap() else {
            panic!("{name} is not repaired");
        };
        assert_eq!(result.method, Method::DescriptionRebuilt, "{name}");
        assert!(result.verified, "{name}");
        let (video, length, [pictures, sound]) = content(&read(name));
        let new = result.output.to_bytes();
        let (new_video, new_length, [new_pictures, new_sound]) = content(&new);
        assert_eq!(new_video.codec, video.codec, "{name}");
        assert_eq!(
            (new_video.width, new_video.height),
            (video.width, video.height),
            "{name}"
        );
        assert_eq!(new_pictures.len(), pictures.len(), "{name}");
        assert!(
            new_sound == sound,
            "{name}: {} of {} packets of sound",
            new_sound.len(),
            sound.len()
        );
        assert!(
            (new_length - length).abs() < 0.05,
            "{name}: {new_length} instead of {length} s"
        );
        let again = repair(&new, &options).unwrap();
        assert!(matches!(again, Outcome::Intact), "{name} is repaired twice");
    }
}

#[test]
fn noise_in_the_place_of_the_packets_is_no_video() {
    let options = RepairOptions::default();
    for name in ["avi/audio_mp3.avi", "mkv/audio.mkv", "flv/audio_aac.flv"] {
        let mut data = without_description(name);
        let mut state = 1_u32;
        let start = data.len() / 50;
        for byte in &mut data[start..] {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *byte = (state >> 24) as u8;
        }
        let result = repair(&data, &options).unwrap();
        assert!(matches!(result, Outcome::Unrecoverable(_)), "{name}");
    }
}
