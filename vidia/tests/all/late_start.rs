//! Recordings of streams that had run for hours, whose times are those of the stream.
#![cfg(all(feature = "convert", feature = "containers", feature = "codecs"))]

use std::{collections::HashSet, fs, path::Path};

use vidia::{
    Cancel, ContainerFormat, Control, Limits, VideoReader,
    edit::{JoinOptions, TrimOptions, join, trim},
    pictures::{Moments, PictureOptions, collect},
    probe::Probe,
};

const LATE: f64 = (1 << 24) as f64 / 1000.0;

fn sample() -> Vec<u8> {
    fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/flv/audio_aac.flv")).unwrap()
}

/// The same film so many milliseconds later.
fn later(by: u32) -> Vec<u8> {
    const FILE_HEADER: usize = 13;
    /// Its highest byte stands behind the others.
    const TIME: std::ops::Range<usize> = 4..8;
    /// The header of a tag and the size behind it.
    const AROUND_BODY: usize = 15;
    let mut data = sample();
    let mut tag = FILE_HEADER;
    while tag < data.len() {
        let time = &mut data[tag..][TIME];
        time.rotate_right(1);
        let moved = u32::from_be_bytes(time.try_into().unwrap()) + by;
        time.copy_from_slice(&moved.to_be_bytes());
        time.rotate_left(1);
        let size = u32::from_be_bytes([0, data[tag + 1], data[tag + 2], data[tag + 3]]);
        tag += size as usize + AROUND_BODY;
    }
    data
}

/// More than four hours.
fn late() -> Vec<u8> {
    later(1 << 24)
}

fn reader(data: &[u8]) -> VideoReader<'_> {
    VideoReader::open(data, Limits::default(), &Cancel::default()).unwrap()
}

fn times(data: &[u8]) -> Vec<f64> {
    let mut reader = reader(data);
    std::iter::from_fn(|| Some(reader.next_frame().unwrap()?.0)).collect()
}

#[test]
fn pictures_are_spread_over_what_is_shown() {
    let late = late();
    assert_eq!(reader(&sample()).extent().unwrap().start, 0.0);
    let start = reader(&late).extent().unwrap().start;
    assert!((LATE..LATE + 0.1).contains(&start), "{start}");
    let pictures = collect(&late, &Moments::Spread(5), &PictureOptions::default()).unwrap();
    let pixels = pictures
        .into_iter()
        .map(|picture| format!("{:?}", picture.image.unwrap().pixels()));
    assert_eq!(pixels.collect::<HashSet<_>>().len(), 5);
}

#[test]
fn a_joined_file_has_no_pause_before_a_late_one() {
    const LONGEST_STEP: f64 = 0.1;
    let (sample, late) = (sample(), late());
    let pictures = times(&sample).len();
    for (first, start) in [(&sample, 0.0), (&late, LATE)] {
        let mut file = Vec::new();
        let joined = join(&[first, &late], &JoinOptions::default()).unwrap();
        joined.write_to(&mut file, &Control::default()).unwrap();
        let times = times(&file);
        assert_eq!(times.len(), 2 * pictures);
        assert!((start..start + LONGEST_STEP).contains(&times[0]), "{}", times[0]);
        assert!(
            times
                .windows(2)
                .all(|pair| (0.0..LONGEST_STEP).contains(&(pair[1] - pair[0]))),
            "{times:?}"
        );
    }
}

/// `splitmuxsink` of GStreamer goes on counting in the next file.
#[test]
fn a_joined_file_has_no_pause_before_a_piece_that_goes_on_counting() {
    const LONGEST_STEP: f64 = 0.1;
    let files = [0, 900, 1800].map(later);
    let joined = join(&files.each_ref().map(Vec::as_slice), &JoinOptions::default()).unwrap();
    let mut file = Vec::new();
    joined.write_to(&mut file, &Control::default()).unwrap();
    let times = times(&file);
    let is_short = |pair: &[f64]| (0.0..LONGEST_STEP).contains(&(pair[1] - pair[0]));
    assert!(times.windows(2).all(is_short), "{times:?}");
}

#[test]
fn the_bit_rate_is_that_of_what_is_shown() {
    let (sample, late) = (sample(), late());
    let join = |file: &[u8]| {
        let mut new = Vec::new();
        let joined = join(&[file], &JoinOptions::default()).unwrap();
        joined.write_to(&mut new, &Control::default()).unwrap();
        new
    };
    let convert = |file: &[u8], container: ContainerFormat| {
        let options = TrimOptions {
            container: Some(container),
            ..TrimOptions::default()
        };
        let mut new = Vec::new();
        let copy = trim(file, &options).unwrap();
        copy.write_to(&mut new, &Control::default()).unwrap();
        new
    };
    let in_mp4 = |file: &[u8]| convert(file, ContainerFormat::Mp4);
    let in_matroska = |file: &[u8]| convert(file, ContainerFormat::Matroska);
    let pairs = [
        ("FLV", sample.clone(), late.clone()),
        // it states when the last picture ends instead of the length
        ("joined", join(&sample), join(&late)),
        ("MP4", in_mp4(&sample), in_mp4(&late)),
        ("Matroska", in_matroska(&sample), in_matroska(&late)),
    ];
    for (name, usual, late) in pairs {
        let probe = |data: &[u8]| Probe::new(data, Limits::default(), &Control::default()).unwrap();
        let (usual, late) = (probe(&usual), probe(&late));
        assert_eq!(usual.shown, usual.duration, "{name}");
        let share = late.bitrate().unwrap() as f64 / usual.bitrate().unwrap() as f64;
        assert!((0.9..1.1).contains(&share), "{name}: {share} {late:?}");
        // what FLV states is known to be a length there
        let counts_from_zero = late.duration.unwrap().as_secs_f64() > LATE;
        assert_eq!(counts_from_zero, late.format != ContainerFormat::Flv, "{name}");
    }
}
