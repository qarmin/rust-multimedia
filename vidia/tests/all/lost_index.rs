//! MP4 files without an index or with a wrong one, also those whose video says nothing about itself, as of phones and cameras.
#![cfg(all(feature = "repair", feature = "containers", feature = "codecs", feature = "h264"))]

use std::ops::Range;

use vidia::{
    Cancel, Limits, Threads, VideoReader, containers,
    media::Frame,
    repair::{Method, Outcome, Reference, RepairOptions, Repaired, repair},
};

use crate::repair::{assert_faithful, fixed, read};

const SAMPLES: [&str; 10] = [
    "h264/baseline_cavlc.mp4",
    "h264/high422.mp4",
    "h264/high_8x8dct_cabac.mp4",
    "h264/interlaced_cabac.mp4",
    "h264/main_cabac_b.mp4",
    "h264/no_deblock_low_qp.mp4",
    "h264/open_gop.mp4",
    "h264/slices_cabac.mp4",
    "h264/weighted_fade.mp4",
    "h264/zerolatency_refresh.mp4",
];

fn find(data: &[u8], text: &[u8]) -> Option<usize> {
    data.windows(text.len()).position(|bytes| bytes == text)
}

/// The data of a sample without its index and without the note that x264 leaves about its settings.
fn without_settings(name: &str) -> Vec<u8> {
    const NOTE: &[u8] = b"x264 - core";
    let mut data = without_index(name);
    if let Some(note) = find(&data, NOTE) {
        data[note..note + NOTE.len()].fill(b'-');
    }
    data
}

pub(crate) fn without_index(name: &str) -> Vec<u8> {
    const INDEX: &[u8] = b"moov";
    let mut data = read(name);
    let index = find(&data, INDEX).unwrap() - size_of::<u32>();
    let size = u32::from_be_bytes(data[index..index + size_of::<u32>()].try_into().unwrap()) as usize;
    data.drain(index..index + size);
    data
}

fn options() -> RepairOptions {
    RepairOptions {
        threads: Threads::new(4),
        only_whole: true,
        ..RepairOptions::default()
    }
}

fn rebuilt<'a>(name: &str, data: &'a [u8]) -> Repaired<'a> {
    let Outcome::Repaired(result) = repair(data, &options()).unwrap() else {
        panic!("{name} is not repaired");
    };
    assert_eq!(result.method, Method::IndexRebuilt, "{name}");
    assert!(result.has_guessed_settings && result.verified, "{name}");
    *result
}

fn frames(data: &[u8]) -> Vec<Frame> {
    let mut reader = VideoReader::open(data, Limits::default(), &Cancel::default()).unwrap();
    std::iter::from_fn(|| Some(reader.next_frame().unwrap()?.1)).collect()
}

#[test]
fn settings_of_h264_are_found_by_decoding() {
    for name in SAMPLES {
        let original = read(name);
        let data = without_settings(name);
        let result = rebuilt(name, &data);
        assert_faithful(name, &original, &result);
        assert_eq!(
            frames(&result.output.to_bytes()).len(),
            frames(&original).len(),
            "{name}"
        );
    }
}

#[test]
fn matrices_of_h264_are_found_by_the_samples() {
    const NAME: &str = "h264/scaling_matrix_groups.mp4";
    let data = without_settings(NAME);
    let result = rebuilt(NAME, &data);
    let (found, expected) = (frames(&result.output.to_bytes()), frames(&read(NAME)));
    assert_eq!(found.len(), expected.len());
    assert!(
        found
            .iter()
            .zip(&expected)
            .all(|(found, expected)| found.planes == expected.planes)
    );
}

#[test]
fn noise_has_no_settings() {
    let mut data = without_settings("h264/main_cabac_b.mp4");
    let start = data.len() / 8;
    let mut state = 1_u32;
    for byte in &mut data[start..] {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *byte = (state >> 24) as u8;
    }
    assert!(matches!(repair(&data, &options()).unwrap(), Outcome::Unrecoverable(_)));
}

#[test]
fn lost_macroblocks_are_counted() {
    const NAME: &str = "h264/baseline_cavlc.mp4";
    let mut data = read(NAME);
    let whole = frames(&data);
    assert!(whole.iter().all(|frame| frame.lost_blocks.is_none()));
    let start = data.windows(4).position(|bytes| bytes == b"mdat").unwrap();
    // in the middle of the first picture
    data[start + 3000..start + 3016].fill(0xFF);
    let mut reader = VideoReader::open(data.as_slice(), Limits::default(), &Cancel::default()).unwrap();
    let damaged = loop {
        match reader.next_frame() {
            Ok(Some((_, frame))) if frame.damaged => break frame,
            Ok(Some(_)) | Err(_) => {}
            Ok(None) => panic!("no picture is damaged"),
        }
    };
    let lost = damaged.lost_blocks.unwrap();
    assert_eq!(
        lost.total,
        damaged.width.div_ceil(lost.side) * damaged.height.div_ceil(lost.side)
    );
    assert!(
        lost.first > 0 && lost.count > 0 && lost.first + lost.count <= lost.total,
        "{lost:?}"
    );
}

/// Data of the packets of the first track that is no video, and the seconds from its start to the start of the last one.
fn sound(data: &[u8]) -> (Vec<Vec<u8>>, f64) {
    let mut demuxer = containers::open(data, Limits::default(), &Cancel::default()).unwrap();
    let track = demuxer.info().tracks.iter().find(|track| track.video().is_none());
    let track = track.expect("a track of sound").clone();
    let packets = std::iter::from_fn(|| demuxer.next_packet().unwrap()).filter(|packet| packet.track == track.id);
    let packets: Vec<_> = packets.collect();
    let times: Vec<_> = packets.iter().filter_map(|packet| packet.pts).collect();
    let length = times.iter().max().unwrap() - times.iter().min().unwrap();
    (
        packets.into_iter().map(|packet| packet.data.into_owned()).collect(),
        track.time_base.seconds(length),
    )
}

#[test]
fn sound_comes_back_with_the_pictures() {
    for name in ["mp4/audio_moov_last.mp4", "mp4/quicktime_pcm.mov"] {
        let original = read(name);
        let data = without_index(name);
        let result = crate::repair::fixed(&data);
        assert_eq!(result.method, Method::IndexRebuilt, "{name}");
        assert_faithful(name, &original, &result);
        let output = result.output.to_bytes();
        let ((old, old_length), (new, new_length)) = (sound(&original), sound(&output));
        assert_eq!(new.concat(), old.concat(), "{name}");
        assert!(
            (new_length - old_length).abs() < 0.05,
            "{name}: {new_length} {old_length}"
        );
        let last = |data: &[u8]| frames(data).last().unwrap().pts;
        assert!(last(&output).is_some(), "{name}");
        assert!(
            matches!(repair(&output, &options()).unwrap(), Outcome::Intact),
            "{name}"
        );
    }
}

/// Pictures that begin with a start code, and nothing tells where they end.
#[test]
fn old_codecs_of_phones_come_back() {
    const WITH_SOUND: &str = "h263/phone_sound.3gp";
    /// The size of the pictures stands in the headers, which are lost with the index.
    const WITH_HEADERS: [&str; 3] = [
        "mpeg4/video_packets.mp4",
        "mpeg4/partitioned.mp4",
        "mpeg4/four_vectors.mp4",
    ];
    for name in [
        WITH_SOUND,
        "h263/four_vectors.mov",
        "h263/groups.mov",
        "h263/phone.3gp",
        "h263/version_2_tools.mov",
        "mpeg4/four_vectors.mp4",
        "mpeg4/partitioned.mp4",
        "mpeg4/video_packets.mp4",
    ] {
        let original = read(name);
        let references = if name.starts_with("mpeg4") {
            WITH_HEADERS.map(reference_of).to_vec()
        } else {
            Vec::new()
        };
        let options = RepairOptions {
            references,
            ..options()
        };
        let data = without_index(name);
        let Outcome::Repaired(result) = repair(&data, &options).unwrap() else {
            panic!("{name} is not repaired");
        };
        assert_eq!(result.method, Method::IndexRebuilt, "{name}");
        assert_faithful(name, &original, &result);
        let new = result.output.to_bytes();
        assert_eq!(frames(&new).len(), frames(&original).len(), "{name}");
        if name == WITH_SOUND {
            let ((packets, length), (new_packets, new_length)) = (sound(&original), sound(&new));
            // the one in front of the first picture lies alone among headers
            assert!(
                new_packets == packets[1..],
                "{name}: {} of {}",
                new_packets.len(),
                packets.len()
            );
            assert!(
                (new_length - length).abs() < 0.05,
                "{name}: {new_length} instead of {length} s"
            );
        }
    }
}

/// Data of the packets of one kind.
fn packets(data: &[u8], is_video: bool) -> Vec<Vec<u8>> {
    let mut demuxer = containers::open(data, Limits::default(), &Cancel::default()).unwrap();
    let tracks = demuxer.info().tracks.iter();
    let ids: Vec<u32> = tracks
        .filter(|track| track.video().is_some() == is_video)
        .map(|track| track.id)
        .collect();
    std::iter::from_fn(|| demuxer.next_packet().unwrap())
        .filter(|packet| ids.contains(&packet.track))
        .map(|packet| packet.data.into_owned())
        .collect()
}

#[test]
fn pictures_of_av1_are_told_from_the_sound_between_them() {
    for name in [
        "av1/aom.mp4",
        "av1/aom_10bit.mp4",
        "av1/aom_odd_size.mp4",
        "av1/rav1e.mp4",
        "av1/svt.mp4",
    ] {
        let original = read(name);
        let result_of = |data: &[u8]| {
            let result = crate::repair::fixed(data);
            assert_eq!(result.method, Method::IndexRebuilt, "{name}");
            assert!(result.verified && !result.has_guessed_settings, "{name}");
            result.output.to_bytes().into_owned()
        };
        let samples = |data: &[u8]| frames(data).iter().map(Frame::to_bytes).collect::<Vec<_>>();
        let whole = samples(&original);
        assert!(samples(&result_of(&without_index(name))) == whole, "{name}");

        let (pictures, sound) = (packets(&original, true), packets(&read("mp4/fragmented.mp4"), false));
        let mut media = Vec::new();
        for (index, picture) in pictures.iter().enumerate() {
            media.extend_from_slice(picture);
            media.extend(sound.iter().skip(2 * index).take(2).flatten());
        }
        let size = u32::try_from(media.len() + 8).unwrap().to_be_bytes();
        let data = [&[0, 0, 0, 16], &b"ftypisom\0\0\0\0"[..], &size, b"mdat", &media].concat();
        let output = result_of(&data);
        assert!(samples(&output) == whole, "{name} with sound");
        let expected = sound.len().min(2 * pictures.len());
        assert_eq!(packets(&output, false), sound[..expected], "{name}");
    }
}

#[test]
fn settings_of_x264_are_found_when_it_does_not_tell_them() {
    const NAME: &str = "h264/many_references.mp4";
    let original = read(NAME);
    // a quantiser other than the one it began with, and no message at all
    for (stated, other) in [("crf=27.0", "crf=39.0"), ("x264 - core", "**** - ****")] {
        let mut data = original[..original.len() * 3 / 4].to_vec();
        let place = find(&data, stated.as_bytes()).unwrap();
        data[place..place + other.len()].copy_from_slice(other.as_bytes());
        let options = options();
        let Outcome::Repaired(result) = repair(&data, &options).unwrap() else {
            panic!("not repaired without {stated}");
        };
        assert!(
            result.has_guessed_settings && result.verified && result.frames_kept >= 30,
            "{stated}: {}",
            result.frames_kept
        );
        assert_faithful(NAME, &original, &result);
    }
}

#[test]
fn settings_of_hevc_are_found_by_decoding() {
    for name in [
        "hevc/main.mp4",
        "hevc/main10.mp4",
        "hevc/open_gop.mp4",
        "hevc/slices.mp4",
        "hevc/unusual_samples.mp4",
    ] {
        let original = read(name);
        let options = options();
        let Outcome::Repaired(result) = repair(&original[..original.len() * 3 / 4], &options).unwrap() else {
            panic!("{name} is not repaired");
        };
        assert!(
            result.has_guessed_settings && result.verified && result.frames_kept >= 7,
            "{name}: {}",
            result.frames_kept
        );
        assert_faithful(name, &original, &result);
    }
}

#[test]
fn settings_of_hevc_are_found_behind_damaged_key_pictures() {
    const NAME: &str = "hevc/unusual_samples.mp4";
    const GROUP: usize = 8;
    const DAMAGED: usize = 3;
    let original = read(NAME);
    let mut demuxer = containers::open(&original, Limits::default(), &Cancel::default()).unwrap();
    let packets: Vec<_> = std::iter::from_fn(|| demuxer.next_packet().unwrap()).collect();
    let mut data = original.clone();
    for key in packets.iter().step_by(GROUP).take(DAMAGED) {
        assert!(key.key);
        let middle = key.offset as usize + key.data.len() / 2;
        for byte in &mut data[middle..middle + GROUP] {
            *byte ^= 0x55;
        }
    }
    let last = packets.last().unwrap().offset as usize;
    let Outcome::Repaired(result) = repair(&data[..last], &options()).unwrap() else {
        panic!("not repaired");
    };
    // one group is too little to tell apart settings with which everything decodes
    assert!(result.has_guessed_settings && result.verified);
    assert_eq!(result.frames_kept, GROUP as u64);
}

#[test]
fn pictures_in_front_of_the_first_key_picture_are_lost() {
    const NAME: &str = "h264/many_references.mp4";
    const PICTURES_BEHIND_THE_KEY: u64 = 19;
    let original = read(NAME);
    let options = options();
    // neither the first key picture nor the index are left
    let data = &original[original.len() / 5..original.len() * 3 / 4];
    let Outcome::Repaired(result) = repair(data, &options).unwrap() else {
        panic!("not repaired");
    };
    assert_eq!(result.method, Method::IndexRebuilt);
    assert_eq!(result.frames_kept, PICTURES_BEHIND_THE_KEY);
    assert!(result.verified && result.frames_lost > 0);
    assert_faithful(NAME, &original, &result);
}

#[test]
fn swapped_parts_of_a_file_are_found_at_their_new_places() {
    const NAME: &str = "h264/many_references.mp4";
    let original = read(NAME);
    let length = original.len() / 5;
    let (first, second) = (original.len() / 10, original.len() * 6 / 10);
    let mut data = original.clone();
    data[first..first + length].copy_from_slice(&original[second..second + length]);
    data[second..second + length].copy_from_slice(&original[first..first + length]);
    let result = fixed(&data);
    assert_eq!(result.method, Method::Relinked);
    assert!(result.frames_kept >= 30, "{}", result.frames_kept);
    assert_faithful(NAME, &original, &result);
}

fn reference_of(name: &str) -> Reference {
    Reference::new(&read(name), Limits::default()).unwrap()
}

#[test]
fn a_lost_index_is_rebuilt() {
    // parameter sets in the stream, guessed from the settings of the encoder, and taken from another file
    let samples = [
        ("h264/avc3_in_band.mp4", None),
        ("h264/main_cabac_b.mp4", None),
        ("h264/interlaced_cavlc.mp4", None),
        ("h264/high10.mp4", None),
        ("h264/scaling_matrix.mp4", None),
        ("mp4/audio_moov_last.mp4", None),
        ("hevc/open_gop.mp4", Some("hevc/open_gop.mp4")),
        ("hevc/main10.mp4", Some("hevc/main10.mp4")),
    ];
    for (name, reference) in samples {
        let original = read(name);
        let data = &original[..original.len() * 3 / 4];
        let options = RepairOptions {
            references: reference.map_or_else(Vec::new, |name| vec![reference_of(name)]),
            threads: Threads::new(4),
            ..RepairOptions::default()
        };
        let Outcome::Repaired(result) = repair(data, &options).unwrap() else {
            panic!("{name} is not repaired");
        };
        assert_eq!(result.method, Method::IndexRebuilt, "{name}");
        assert_eq!(result.sound_lost, None, "{name}");
        assert!(reference.is_none() || !result.has_guessed_settings, "{name}");
        assert!(
            result.verified && result.frames_kept >= 7,
            "{name}: {}",
            result.frames_kept
        );
        assert_faithful(name, &original, &result);
    }
}

/// Sizes in a fragment look like the start codes of MPEG-4, whose decoder refuses what follows them.
#[test]
fn a_fragmented_file_without_its_start_is_not_taken_for_another_codec() {
    const NAME: &str = "mp4/fragmented.mp4";
    const SIZES: [u32; 9] = [0x100, 0x120, 0x140, 0x1B6, 0x1BD, 0x1B6, 0x1B6, 0x1B6, 0x1B6];
    const DURATION: u32 = 3000;
    let original = read(NAME);
    let fragment = find(&original, b"moof").unwrap() - 4;
    let mut data: Vec<u8> = SIZES
        .iter()
        .flat_map(|size| [size.to_be_bytes(), DURATION.to_be_bytes()].concat())
        .collect();
    data.extend_from_slice(&original[fragment..]);
    let Outcome::Repaired(result) = repair(&data, &options()).unwrap() else {
        panic!("not repaired");
    };
    assert_eq!((result.method, result.frames_lost), (Method::IndexRebuilt, 0));
    assert!(result.verified);
    assert_faithful(NAME, &original, &result);
}

/// The start of a file with only these pictures, with something else behind each of them.
fn scattered(pictures: impl Iterator<Item = Vec<u8>>) -> Vec<u8> {
    const OTHER: [u8; 64] = [0x55; 64];
    let content: Vec<u8> = pictures
        .flat_map(|picture| [picture, OTHER.to_vec()].concat())
        .collect();
    let size = u32::try_from(content.len() + 8).unwrap().to_be_bytes();
    [size.as_slice(), b"mdat", &content].concat()
}

/// The numbers begin again with every key picture, so one of the pictures behind a lost one has the number that is expected.
#[test]
fn pictures_behind_a_long_loss_do_not_go_on_from_those_before_it() {
    /// With the second key picture of the file.
    const LOST: Range<usize> = 13..34;
    let original = read("h264/many_references.mp4");
    let pictures = packets(&original, true);
    let left = pictures.iter().enumerate().filter(|(place, _)| !LOST.contains(place));
    let data = scattered(left.map(|(_, picture)| picture.clone()));
    let options = RepairOptions {
        references: vec![Reference::new(&original, Limits::default()).unwrap()],
        ..options()
    };
    let Outcome::Repaired(result) = repair(&data, &options).unwrap() else {
        panic!("nothing is repaired");
    };
    assert!(packets(&result.output.to_bytes(), true) == pictures[..LOST.start]);
}
