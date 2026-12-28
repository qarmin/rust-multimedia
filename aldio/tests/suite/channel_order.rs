//! PCM of Apple whose channels do not have the order of WAV.

use std::io::Cursor;

use aldio::{
    AudioReader, ReaderOptions,
    cut::{CutOptions, cut},
    decode,
    media::Codec,
    samples::{AudioBuffer, Channel, Channels},
};

use crate::samples::samples;

const SURROUND: u32 = 0x3f;
const COUNT: usize = 6;
/// Number of the layout with the channels L R C LFE Ls Rs.
const USUAL: u8 = 121;
/// Of C L R Ls Rs LFE.
const CENTER_FIRST: u8 = 124;
/// For every channel of WAV its place in the file.
const PLACES: [usize; COUNT] = [1, 2, 0, 5, 3, 4];

/// The same samples under the name of another layout.
fn renamed(file: &[u8]) -> Vec<u8> {
    let chunk = file.windows(4).position(|id| id == b"CHAN").unwrap();
    let mut file = file.to_vec();
    assert_eq!(file[chunk + 8..chunk + 12], [0, USUAL, 0, COUNT as u8]);
    file[chunk + 9] = CENTER_FIRST;
    file
}

/// All samples of every channel.
fn planes(file: &[u8]) -> Vec<Vec<i32>> {
    let mut reader = AudioReader::new(file, &ReaderOptions::default()).unwrap();
    assert_eq!(reader.track().channels, Channels::with_mask(COUNT as u16, SURROUND));
    assert!(matches!(reader.track().codec, Codec::Pcm(_)));
    let mut planes = vec![Vec::new(); COUNT];
    while let Some(block) = reader.next_native().unwrap() {
        add(&mut planes, block.samples);
    }
    planes
}

fn add(planes: &mut [Vec<i32>], block: &AudioBuffer) {
    for (plane, channel) in planes.iter_mut().zip(block.channels()) {
        match channel {
            Channel::Int(samples) => plane.extend(samples),
            other => panic!("{other:?}"),
        }
    }
}

fn surround() -> Vec<u8> {
    let sample = samples("aiff")
        .into_iter()
        .find(|sample| sample.name == "s16_surround.aiff");
    sample.unwrap().data
}

#[test]
fn the_layout_names_the_channels() {
    let file = surround();
    let usual = planes(&file);
    let other = planes(&renamed(&file));
    assert!(!usual[0].is_empty());
    for (channel, place) in PLACES.into_iter().enumerate() {
        assert_eq!(other[channel], usual[place], "{channel}");
    }
}

#[test]
fn a_part_keeps_the_order() {
    let file = renamed(&surround());
    let mut part = Cursor::new(Vec::new());
    cut(file.as_slice(), &mut part, &CutOptions::default()).unwrap();
    let sound = |file: &[u8]| decode::<i16>(file, &ReaderOptions::default()).unwrap().samples;
    assert_eq!(sound(&part.into_inner()), sound(&file));
}
