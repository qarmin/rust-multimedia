//! Files without a description, repaired with intact ones of the same origin.
#![cfg(all(
    feature = "repair",
    feature = "sound",
    feature = "containers",
    feature = "codecs",
    feature = "h264",
    feature = "hevc",
    feature = "mpeg4"
))]

use vidia::{
    Cancel, Limits, Threads, containers,
    media::{ColorInfo, Orientation, Rotation, Track, VideoTrack},
    repair::{Outcome, Reference, RepairOptions, Repaired, repair},
};

use crate::{
    lost_index::without_index,
    repair::{assert_faithful, read},
};

const TURNED: &str = "mp4/rotated.mp4";
const WITH_SOUND: &str = "mp4/audio_moov_last.mp4";
const TURN: Orientation = Orientation::turned(Rotation::Clockwise90);

fn reference(data: &[u8]) -> Reference {
    Reference::new(data, Limits::default()).unwrap()
}

fn repaired(data: &[u8], references: Vec<Reference>) -> Repaired<'_> {
    let options = RepairOptions {
        threads: Threads::new(4),
        references,
        ..RepairOptions::default()
    };
    match repair(data, &options).unwrap() {
        Outcome::Repaired(result) => *result,
        other => panic!("{other:?}"),
    }
}

fn tracks(data: &[u8]) -> Vec<Track> {
    let demuxer = containers::open(data, Limits::default(), &Cancel::default()).unwrap();
    demuxer.info().tracks.clone()
}

fn video(data: &[u8]) -> VideoTrack {
    *tracks(data).iter().find_map(Track::video).unwrap()
}

fn place(data: &[u8], name: [u8; 4]) -> usize {
    data.windows(name.len()).position(|bytes| bytes == name).unwrap()
}

/// The clock of the first track, in ticks a second.
fn with_clock(mut data: Vec<u8>, change: impl Fn(u32) -> u32) -> Vec<u8> {
    const BEHIND_TIMES: usize = 4 + 4 + 2 * 4;
    let at = place(&data, *b"mdhd") + BEHIND_TIMES;
    let clock = u32::from_be_bytes(data[at..at + 4].try_into().unwrap());
    data[at..at + 4].copy_from_slice(&change(clock).to_be_bytes());
    data
}

/// With the display matrix of [`TURN`].
fn turned(mut data: Vec<u8>) -> Vec<u8> {
    const BEHIND_VOLUME: usize = 4 + 40;
    const ONE: i32 = 1 << 16;
    let matrix = place(&data, *b"tkhd") + BEHIND_VOLUME;
    for (value, bytes) in [0, ONE, 0, -ONE, 0].into_iter().zip(data[matrix..].as_chunks_mut().0) {
        *bytes = value.to_be_bytes();
    }
    data
}

#[test]
fn the_reference_that_decodes_is_taken() {
    for name in ["hevc/open_gop.mp4", "h264/high10.mp4"] {
        let original = read(name);
        let given = [
            "hevc/main10.mp4",
            "h264/gray.mp4",
            "mp4/audio_ac3.mp4",
            name,
            "hevc/main.mp4",
        ];
        let data = without_index(name);
        let result = repaired(&data, given.map(|name| reference(&read(name))).to_vec());
        assert_eq!(result.reference, Some(3), "{name}");
        assert!(
            result.verified && !result.has_guessed_settings && !result.has_lost_presentation(),
            "{name}"
        );
        assert_faithful(name, &original, &result);
    }
}

/// Files of one camera with other rates may have the same settings.
#[test]
fn the_sound_tells_which_rate_is_right() {
    let original = read(WITH_SOUND);
    let data = without_index(WITH_SOUND);
    let faster = reference(&with_clock(original.clone(), |clock| clock * 2));
    let slower = reference(&with_clock(original.clone(), |clock| clock / 2));
    let right = reference(&original);
    for (given, place) in [
        (vec![faster.clone(), slower.clone(), right.clone()], 2),
        (vec![right, slower, faster], 0),
    ] {
        let result = repaired(&data, given);
        assert_eq!(result.reference, Some(place));
        let rates = [original.clone(), result.output.to_bytes().into_owned()]
            .map(|data| tracks(&data)[0].frame_rate().unwrap());
        assert!((rates[0] - rates[1]).abs() < 0.01, "{rates:?}");
    }
}

#[test]
fn what_only_the_container_knows_comes_from_the_reference() {
    let original = read(TURNED);
    let shown = video(&original);
    assert!(!shown.orientation.is_upright());
    let data = without_index(TURNED);
    let alone = repaired(&data, Vec::new());
    assert!(alone.has_lost_presentation());
    assert_eq!(video(&alone.output.to_bytes()).orientation, Orientation::UPRIGHT);
    let result = repaired(&data, vec![reference(&original)]);
    assert_eq!(result.reference, Some(0));
    // square samples need no word
    let expected = VideoTrack {
        pixel_aspect: None,
        ..shown
    };
    assert_eq!(video(&result.output.to_bytes()), expected);
    // a phone that was held otherwise
    assert_ne!(shown.orientation, TURN);
    let turned = turned(original);
    let result = repaired(&data, vec![reference(&turned)]);
    assert_eq!(video(&result.output.to_bytes()).orientation, TURN);
}

#[test]
fn a_reference_of_another_size_tells_nothing_about_the_look() {
    let data = without_index(WITH_SOUND);
    let result = repaired(&data, vec![reference(&turned(read("h264/cropped.mp4")))]);
    let video = video(&result.output.to_bytes());
    assert_eq!((result.reference, video.orientation), (None, Orientation::UPRIGHT));
    assert_eq!(video.color, ColorInfo::default());
}
