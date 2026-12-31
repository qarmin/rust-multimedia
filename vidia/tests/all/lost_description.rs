//! Matroska, AVI and FLV files without everything in front of their first picture, as those whose start was overwritten.
#![cfg(all(
    feature = "repair",
    feature = "check",
    feature = "containers",
    feature = "codecs",
    feature = "sound"
))]

use vidia::{
    Cancel, Limits, Threads,
    check::{CheckOptions, Verdict, check},
    containers,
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

/// Decoders read such a file, but players look for the settings in front of the pictures.
#[test]
fn settings_inside_of_pictures_get_their_place_in_flv() {
    const HEADER: usize = 11;
    const VIDEO_FIELDS: usize = 5;
    const SIZE: usize = 4;
    let name = "flv/audio_aac.flv";
    let whole = read(name);
    let start = first_tag_of_media(&whole);
    let config = find(&whole[..start], &[0x17, 0, 0, 0, 0]) + VIDEO_FIELDS;
    let sps_length = usize::from(whole[config + 7]);
    let sps = &whole[config + 6..config + 8 + sps_length];
    let count = config + 8 + sps_length;
    let pps_length = usize::from(whole[count + 2]);
    let pps = &whole[count + 1..count + 3 + pps_length];

    let mut sets = Vec::new();
    for set in [sps, pps] {
        sets.extend([0, 0]);
        sets.extend(set);
    }
    let mut data = whole[..FLV_HEADER].to_vec();
    let mut position = start;
    while let Some(tag) = whole.get(position..).filter(|tag| tag.len() > HEADER + VIDEO_FIELDS) {
        let size = u32::from_be_bytes([0, tag[1], tag[2], tag[3]]) as usize;
        let split = HEADER + VIDEO_FIELDS;
        let added: &[u8] = if (tag[0], tag[HEADER]) == (9, 0x17) { &sets } else { &[] };
        let new_size = (size + added.len()) as u32;
        data.push(tag[0]);
        data.extend(&new_size.to_be_bytes()[1..]);
        data.extend(&tag[4..split.min(HEADER + size)]);
        data.extend(added);
        data.extend(&tag[split.min(HEADER + size)..HEADER + size]);
        data.extend((new_size + HEADER as u32).to_be_bytes());
        position += HEADER + size + SIZE;
    }
    data.truncate(data.len() - SIZE - 1);

    let options = RepairOptions::default();
    let Outcome::Repaired(result) = repair(&data, &options).unwrap() else {
        panic!("not repaired");
    };
    assert_eq!(result.method, Method::DescriptionRebuilt);
    let new = result.output.to_bytes();
    let demuxer = containers::open(&new, Limits::default(), &Cancel::default()).unwrap();
    let has_settings = |track: &vidia::media::Track| !track.codec_config.is_empty();
    assert_eq!(demuxer.info().tracks.len(), 2);
    assert!(demuxer.info().tracks.iter().all(has_settings));
    assert!(matches!(repair(&new, &options).unwrap(), Outcome::Intact));
}

/// FLV with other lengths in front of the units, and without the tags with the settings.
fn with_short_lengths(name: &str) -> Vec<u8> {
    const HEADER: usize = 11;
    const VIDEO_FIELDS: usize = 5;
    const SIZE: usize = 4;
    let whole = read(name);
    let mut position = first_tag_of_media(&whole);
    let mut data = whole[..FLV_HEADER].to_vec();
    while let Some(tag) = whole.get(position..).filter(|tag| tag.len() > HEADER + VIDEO_FIELDS) {
        let size = u32::from_be_bytes([0, tag[1], tag[2], tag[3]]) as usize;
        let mut content = tag[HEADER..HEADER + size].to_vec();
        if tag[0] == 9 {
            let mut units = content.split_off(VIDEO_FIELDS.min(size));
            while let Some((length, rest)) = units.split_first_chunk::<4>() {
                let length = u32::from_be_bytes(*length) as usize;
                content.extend(u16::try_from(length).unwrap().to_be_bytes());
                content.extend(&rest[..length]);
                units = rest[length..].to_vec();
            }
        }
        data.push(tag[0]);
        data.extend(&(content.len() as u32).to_be_bytes()[1..]);
        data.extend(&tag[4..HEADER]);
        data.extend(&content);
        data.extend(((content.len() + HEADER) as u32).to_be_bytes());
        position += HEADER + size + SIZE;
    }
    data
}

#[test]
fn lengths_of_two_bytes_are_found() {
    let name = "flv/audio_aac.flv";
    let data = with_short_lengths(name);
    let report = check(&data, &CheckOptions::default()).unwrap();
    assert_eq!((report.verdict, report.frames), (Verdict::Damaged, 0));
    let Outcome::Repaired(result) = repair(&data, &RepairOptions::default()).unwrap() else {
        panic!("not repaired");
    };
    assert!(result.verified);
    let new = result.output.to_bytes();
    let report = check(&new, &CheckOptions::default()).unwrap();
    let whole = check(&read(name), &CheckOptions::default()).unwrap();
    assert_eq!((report.verdict, report.frames), (Verdict::Intact, whole.frames));
}

/// Without the settings no packet is wrong, but there is nothing to see either.
#[test]
fn a_video_without_any_picture_is_not_kept() {
    let data = with_short_lengths("flv/audio_aac.flv");
    let options = RepairOptions {
        only_known_settings: true,
        ..RepairOptions::default()
    };
    match repair(&data, &options).unwrap() {
        Outcome::Unrecoverable(_) => {}
        Outcome::Repaired(result) => assert_eq!(result.frames_kept, 0),
        other => panic!("{other:?}"),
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
