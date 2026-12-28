//! What a sequence parameter set of HEVC tells about the pictures: ITU-T H.265 sections 7.3.2.2, 7.3.4, 7.3.7 and E.2.1.

use super::{
    h264_sequence::{Usability, bits_from},
    rate::timing,
    sets::{golomb, skip_layers, unescaped},
};
use crate::decoders::common::bit_reader::BitReader;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HevcSequence {
    pub(crate) number: u32,
    pub(crate) chroma: u32,
    /// Bits of the samples above eight, of luma and chroma.
    pub(crate) more_depth: (u32, u32),
    /// Samples across and down.
    pub(crate) size: (u32, u32),
    /// Left, right, top and bottom, in units that depend on the chroma.
    pub(crate) crop: [u32; 4],
    /// Where they are told, in bits behind the header of the unit.
    pub(crate) crop_place: (usize, usize),
    pub(crate) has_fields: bool,
    /// A message in front of every picture tells what its lines are.
    pub(crate) tells_lines: bool,
    /// Pictures in a time and that time in seconds.
    rate: Option<(u32, u32)>,
    pub(crate) usability: Usability,
}

/// More sets of references, and more pictures in one, no stream has.
const MOST_SETS: u32 = 64;
const MOST_REFERENCES: usize = 16;

impl HevcSequence {
    /// `unit` is without the two bytes of its header.
    pub(crate) fn read(unit: &[u8]) -> Option<Self> {
        const PROFILE: usize = 12;
        const FULL_CHROMA: u32 = 3;
        const MOST_LONG_TERM: u32 = 32;
        let bytes = unescaped(unit);
        let more_layers = u32::from(bytes.first()? >> 1 & 7);
        let mut reader = BitReader::new(bytes.get(1 + PROFILE..)?);
        skip_layers(&mut reader, more_layers);
        let number = golomb(&mut reader);
        let chroma = golomb(&mut reader);
        let _has_separate_planes = chroma == FULL_CHROMA && reader.flag();
        let size = (golomb(&mut reader), golomb(&mut reader));
        let place = |reader: &BitReader<'_>| (1 + PROFILE) * 8 + reader.position();
        let before_crop = place(&reader);
        let crop = if reader.flag() {
            [0; 4].map(|_| golomb(&mut reader))
        } else {
            [0; 4]
        };
        let crop_place = (before_crop, place(&reader));
        let more_depth = (golomb(&mut reader), golomb(&mut reader));
        let count_bits = bits_from(&mut reader)?;
        let tells_every_layer = reader.flag();
        for _ in 0..if tells_every_layer { more_layers + 1 } else { 1 } {
            skip_numbers(&mut reader, 3);
        }
        // sizes and depths of the trees
        skip_numbers(&mut reader, 6);
        if reader.flag() && reader.flag() {
            skip_scaling_lists(&mut reader);
        }
        let _uneven_parts_and_offsets = reader.read(2);
        if reader.flag() {
            reader.skip(8);
            skip_numbers(&mut reader, 2);
            reader.skip(1);
        }
        skip_reference_sets(&mut reader)?;
        if reader.flag() {
            for _ in 0..golomb(&mut reader).min(MOST_LONG_TERM) {
                reader.skip(count_bits + 1);
            }
        }
        let _predicts_vectors_and_smooths = reader.read(2);
        let (mut usability, mut has_fields, mut tells_lines, mut rate) = (Usability::default(), false, false, None);
        if reader.flag() {
            usability = Usability::read(&mut reader);
            if reader.flag() {
                skip_numbers(&mut reader, 2);
            }
            let _is_grey = reader.flag();
            has_fields = reader.flag();
            tells_lines = reader.flag();
            if reader.flag() {
                skip_numbers(&mut reader, 4);
            }
            if reader.flag() {
                rate = timing(&mut reader);
            }
        }
        (!reader.is_overread()).then_some(Self {
            number,
            chroma,
            more_depth,
            size,
            crop,
            crop_place,
            has_fields,
            tells_lines,
            rate,
            usability,
        })
    }
}

/// See [`rate::frame_rate`](super::rate::frame_rate).
pub(super) fn frame_rate(unit: &[u8]) -> Option<(u32, u32)> {
    const VIDEO: u8 = 32;
    const SEQUENCE: u8 = 33;
    let (&[header, _], rest) = unit.split_first_chunk()?;
    match header >> 1 & 0x3F {
        VIDEO => rate_of_video_set(rest),
        SEQUENCE => HevcSequence::read(rest)?.rate,
        _ => None,
    }
}

/// Section 7.3.2.1; `unit` is without the two bytes of its header.
fn rate_of_video_set(unit: &[u8]) -> Option<(u32, u32)> {
    /// Its number and the layers, then the profile and level.
    const BEFORE_LAYERS: usize = 4 + 12;
    const MOST_SETS_OF_LAYERS: u32 = 1023;
    let bytes = unescaped(unit);
    let more_layers = u32::from(bytes.get(1)? >> 1 & 7);
    let mut reader = BitReader::new(bytes.get(BEFORE_LAYERS..)?);
    skip_layers(&mut reader, more_layers);
    let tells_every_layer = reader.flag();
    for _ in 0..if tells_every_layer { more_layers + 1 } else { 1 } {
        skip_numbers(&mut reader, 3);
    }
    let layers = reader.read(6) + 1;
    for _ in 0..golomb(&mut reader).min(MOST_SETS_OF_LAYERS) {
        reader.skip(layers);
    }
    let has_timing = reader.flag();
    has_timing.then(|| timing(&mut reader)).flatten()
}

fn skip_numbers(reader: &mut BitReader<'_>, count: u32) {
    for _ in 0..count {
        golomb(reader);
    }
}

fn skip_scaling_lists(reader: &mut BitReader<'_>) {
    const SIZES: u32 = 4;
    const LISTS: u32 = 6;
    const LARGEST: u32 = 3;
    const MOST_COEFFICIENTS: u32 = 64;
    for size in 0..SIZES {
        for _ in (0..LISTS).step_by(if size == LARGEST { 3 } else { 1 }) {
            let is_told = reader.flag();
            // where it is copied from, or the first value of the larger ones and all differences
            let count = match (is_told, size) {
                (false, _) => 1,
                (true, 0) => 16,
                (true, 1) => MOST_COEFFICIENTS,
                (true, _) => 1 + MOST_COEFFICIENTS,
            };
            skip_numbers(reader, count);
        }
    }
}

/// The lengths of sets that are predicted depend on the distances in the set before.
fn skip_reference_sets(reader: &mut BitReader<'_>) -> Option<()> {
    let count = golomb(reader);
    if count > MOST_SETS {
        return None;
    }
    // the earlier pictures, nearest first, then the later ones
    let mut before: Vec<i64> = Vec::new();
    for index in 0..count {
        let set = if index > 0 && reader.flag() {
            predicted_set(reader, &before)
        } else {
            let counts = [golomb(reader), golomb(reader)];
            let mut set = Vec::new();
            for (count, sign) in counts.into_iter().zip([-1, 1]) {
                let mut distance = 0;
                for _ in 0..count.min(MOST_REFERENCES as u32) {
                    distance += i64::from(golomb(reader)) + 1;
                    let _is_used = reader.flag();
                    set.push(sign * distance);
                }
            }
            set
        };
        if set.len() > MOST_REFERENCES || reader.is_overread() {
            return None;
        }
        before = set;
    }
    Some(())
}

fn predicted_set(reader: &mut BitReader<'_>, before: &[i64]) -> Vec<i64> {
    let is_negative = reader.flag();
    let shift = i64::from(golomb(reader)) + 1;
    let shift = if is_negative { -shift } else { shift };
    let mut set = Vec::with_capacity(before.len() + 1);
    for distance in before.iter().copied().chain([0]) {
        let is_used = reader.flag();
        let is_kept = is_used || reader.flag();
        if is_kept && distance + shift != 0 {
            set.push(distance + shift);
        }
    }
    set.sort_unstable_by_key(|&distance| (distance > 0, distance.abs()));
    set
}

#[cfg(test)]
mod rate_tests {
    use super::frame_rate;

    #[test]
    fn a_video_set_may_tell_the_rate() {
        // no more layers, then a profile without meaning
        let mut unit = vec![0x40, 1, 0x0C, 0x01, 0xFF, 0xFF];
        unit.extend([0x55; 12]);
        // 1 1 1 1, 000000, 1 set of layers, with a rate: 1001 and 30000 in 32 bits
        unit.extend([0xF0, 0x30, 0x00, 0x00, 0x3E, 0x90, 0x00, 0x07, 0x53, 0x08]);
        assert_eq!(frame_rate(&unit), Some((30_000, 1001)));
        assert_eq!(frame_rate(&unit[..24]), None);
        unit[0] = 0x44;
        assert_eq!(frame_rate(&unit), None);
    }
}

#[cfg(all(test, feature = "containers"))]
mod tests {
    use std::fs;

    use super::*;
    use crate::{
        codecs::order::units_of_record,
        containers,
        limits::{Cancel, Limits},
        media::VideoCodec,
    };

    #[test]
    fn sets_of_the_samples_tell_the_size_of_the_container() {
        const SEQUENCE: u8 = 33;
        let mut found = 0;
        for file in fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/corpus/hevc")).unwrap() {
            let path = file.unwrap().path();
            let data = fs::read(&path).unwrap();
            let Ok(demuxer) = containers::open(&data, Limits::default(), &Cancel::default()) else {
                continue;
            };
            let Some((track, video)) = demuxer
                .info()
                .tracks
                .iter()
                .find_map(|track| Some((track, track.video()?)))
            else {
                continue;
            };
            for unit in units_of_record(VideoCodec::Hevc, &track.codec_config) {
                if unit[0] >> 1 != SEQUENCE {
                    continue;
                }
                let sequence = HevcSequence::read(&unit[2..]).unwrap_or_else(|| panic!("{}", path.display()));
                let step = |samples: u32| if samples == 0 { 1 } else { 2 };
                let [left, right, top, bottom] = sequence.crop;
                let across = if sequence.chroma == 3 { 1 } else { step(sequence.chroma) };
                let down = if sequence.chroma == 1 { 2 } else { 1 };
                let size = (
                    sequence.size.0 - across * (left + right),
                    sequence.size.1 - down * (top + bottom),
                );
                assert_eq!(size, (video.width, video.height), "{}", path.display());
                found += 1;
            }
        }
        assert!(found > 5, "only {found} sets");
    }
}
