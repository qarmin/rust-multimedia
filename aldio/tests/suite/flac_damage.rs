//! What is left of a FLAC file in which one frame is damaged: everything but that frame.

use std::ops::Range;

use aldio::{Control, Problems, ReaderOptions, containers, decode};

use crate::samples::samples;

const CHANNELS: usize = 2;
pub(crate) const FRAME_VALUES: usize = 512 * CHANNELS;

pub(crate) struct Intact {
    pub(crate) file: Vec<u8>,
    pub(crate) samples: Vec<i32>,
    pub(crate) frames: Vec<Range<usize>>,
}

pub(crate) fn intact() -> Intact {
    let sample = samples("flac")
        .into_iter()
        .find(|sample| sample.name == "s16_mid_side.flac")
        .unwrap();
    let mut demuxer = containers::open(sample.data.as_slice(), &Control::default()).unwrap();
    let mut frames = Vec::new();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        let start = packet.offset as usize;
        frames.push(start..start + packet.data.len());
    }
    drop(demuxer);
    assert_eq!(frames.len(), 7);
    assert_eq!(frames.last().unwrap().end, sample.data.len());
    Intact {
        samples: decoded(&sample.data).0,
        file: sample.data,
        frames,
    }
}

pub(crate) fn decoded(file: &[u8]) -> (Vec<i32>, Problems) {
    let decoded = decode::<i32>(file, &ReaderOptions::default()).unwrap();
    (decoded.samples, decoded.problems)
}

/// Damages each frame in turn; only this one may become silent, with one problem at its time.
fn each_frame(what: &str, damage: impl Fn(&mut Vec<u8>, Range<usize>)) {
    let intact = intact();
    for (index, frame) in intact.frames.iter().enumerate() {
        let what = format!("{what}, frame {index}");
        let mut file = intact.file.clone();
        damage(&mut file, frame.clone());
        let (samples, problems) = decoded(&file);

        let lost = index * FRAME_VALUES..((index + 1) * FRAME_VALUES).min(intact.samples.len());
        let is_last = index + 1 == intact.frames.len();
        assert!(
            is_last || samples.len() == intact.samples.len(),
            "{what}: another length"
        );
        let (before, after) = (&samples[..lost.start], &samples[lost.end.min(samples.len())..]);
        assert!(before == &intact.samples[..lost.start], "{what}: other samples before");
        assert!(after == &intact.samples[lost.end..], "{what}: other samples after");
        let replaced = &samples[lost.start..samples.len().min(lost.end)];
        assert!(replaced.iter().all(|&sample| sample == 0), "{what}: no silence");

        let first = &problems.listed()[0];
        // At the end the missing length may be told as well.
        let max_problems = if replaced.is_empty() { 2 } else { 1 };
        assert!((1..=max_problems).contains(&problems.count()), "{what}: {problems:?}");
        let milliseconds = (index * 512 * 1000 / 16_000) as u128;
        assert_eq!(first.time.map(|time| time.as_millis()), Some(milliseconds), "{what}");
    }
}

#[test]
fn a_wrong_byte_costs_one_frame() {
    each_frame("a wrong byte", |file, frame| {
        file[frame.start + frame.len() / 2] ^= 0x10;
    });
}

#[test]
fn a_broken_header_costs_one_frame() {
    each_frame("a broken header", |file, frame| file[frame.start + 4] ^= 0xff);
}

#[test]
fn a_zeroed_frame_costs_one_frame() {
    each_frame("zeros", |file, frame| file[frame].fill(0));
}

#[test]
fn a_missing_frame_costs_one_frame() {
    each_frame("a missing frame", |file, frame| drop(file.drain(frame)));
}

#[test]
fn half_a_frame_costs_one_frame() {
    each_frame("half a frame", |file, frame| {
        drop(file.drain(frame.start + frame.len() / 2..frame.end));
    });
}

#[test]
fn foreign_bytes_between_frames_cost_nothing() {
    let intact = intact();
    for frame in &intact.frames {
        let mut file = intact.file.clone();
        file.splice(frame.start..frame.start, b"something else".iter().copied());
        let (samples, problems) = decoded(&file);
        assert_eq!(samples, intact.samples);
        assert_eq!(problems.count(), 1);
    }
}

#[test]
fn bytes_behind_the_last_frame_are_no_damage() {
    let intact = intact();
    for behind in [&[0; 5000][..], b"something else", &intact.file] {
        let (samples, problems) = decoded(&[&intact.file, behind].concat());
        assert_eq!(samples, intact.samples);
        assert!(problems.is_empty(), "{problems:?}");
    }
}
