//! Pictures of codecs in which a fault spreads over the rest of a picture and all pictures behind it.
#![cfg(all(feature = "repair", feature = "containers", feature = "codecs"))]

use vidia::{
    Cancel, Limits, VideoReader,
    check::{CheckOptions, Verdict, check},
    media::{Frame, Plane},
    repair::RepairOptions,
};

use crate::{
    damaged_pictures::{places, repaired},
    repair::read,
};

fn frames(data: &[u8]) -> Vec<Frame> {
    let mut reader = VideoReader::open(data, Limits::default(), &Cancel::default()).unwrap();
    std::iter::from_fn(|| Some(reader.next_frame().unwrap()?.1)).collect()
}

/// What a decoder shows that does not stop at a fault.
fn frames_of_damaged(data: &[u8]) -> Vec<Frame> {
    let mut reader = VideoReader::open(data, Limits::default(), &Cancel::default()).unwrap();
    let mut frames = Vec::new();
    loop {
        match reader.next_frame() {
            Ok(Some((_, frame))) => frames.push(frame),
            Ok(None) => return frames,
            Err(_) => {}
        }
    }
}

/// Mean distance of the samples of luma.
fn distance(first: &Frame, second: &Frame) -> f64 {
    let (Plane::U8(first), Plane::U8(second)) = (&first.planes[0], &second.planes[0]) else {
        panic!("more than 8 bits");
    };
    let sum: u64 = first.iter().zip(second).map(|(a, b)| u64::from(a.abs_diff(*b))).sum();
    sum as f64 / first.len() as f64
}

/// How far the worst picture is from the one of the original that is shown at the same time.
fn worst(expected: &[Frame], shown: &[Frame]) -> f64 {
    assert_eq!(expected.len(), shown.len());
    let distances = expected
        .iter()
        .zip(shown)
        .map(|(expected, shown)| distance(expected, shown));
    distances.fold(0.0, f64::max)
}

#[test]
fn noise_behind_a_fault_is_replaced() {
    for (name, limit) in [
        ("vp8/good.webm", 3.4),
        ("vp8/alt_ref.webm", 2.1),
        ("vp8/simple_filter.webm", 2.1),
        ("vp9/profile0.webm", 7.2),
        ("vp9/tiles.webm", 2.7),
        ("vp9/resilient.webm", 6.2),
    ] {
        let original = read(name);
        let expected = frames(&original);
        let places = places(&original);
        let damaged = places.iter().filter_map(|(_, place)| {
            let mut data = original.clone();
            data[place.start + place.len() * 2 / 3] ^= 0x10;
            let report = check(&data, &CheckOptions::default()).unwrap();
            (report.verdict != Verdict::Intact).then_some(data)
        });
        let (mut sums, mut count) = ([0.0; 2], 0);
        for data in damaged {
            let result = repaired(&data, &RepairOptions::default());
            assert!(!result.verified, "{name}");
            let output = result.output.to_bytes();
            assert_eq!(
                check(&output, &CheckOptions::default()).unwrap().verdict,
                Verdict::Intact,
                "{name}"
            );
            sums[0] += worst(&expected, &frames_of_damaged(&data));
            sums[1] += worst(&expected, &frames(&output));
            count += 1;
        }
        let [before, now] = sums.map(|sum| sum / f64::from(count));
        assert!(now < before * 0.9 && now < limit, "{name} {before} {now}");
    }
}

/// A frame whose first part is lost altogether shows the one before it, and the others stay.
#[test]
fn headless_frames_of_vp8_repeat_the_one_before() {
    let name = "vp8/good.webm";
    let original = read(name);
    let expected = frames(&original);
    let places = places(&original);
    let damaged = places.len() - 2;
    let mut data = original;
    // there is no version 7
    data[places[damaged].1.start] |= 0x0E;
    let shown = frames(&repaired(&data, &RepairOptions::default()).output.to_bytes());
    assert_eq!(shown.len(), expected.len());
    assert_eq!(shown[damaged].planes, expected[damaged - 1].planes);
}

/// Without its key picture a group shows nothing, so it is left out instead of flat areas with noise in them.
#[test]
fn groups_of_vp8_without_a_key_picture_are_left_out() {
    let name = "vp8/good.webm";
    let original = read(name);
    let places = places(&original);
    let key = places.iter().rposition(|(is_key, _)| *is_key).unwrap();
    assert!(key > 0);
    let place = places[key].1.clone();
    let mut data = original;
    data[place.start + place.len() / 8..place.end].fill(0x55);
    let shown = frames(&repaired(&data, &RepairOptions::default()).output.to_bytes());
    assert_eq!(shown.len(), key);
}
