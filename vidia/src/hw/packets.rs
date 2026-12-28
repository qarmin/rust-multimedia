//! What drivers write, turned into packets and records as containers hold them.

use crate::{
    decoders::{av1::Unit, common::error::Result},
    hw::{
        decoder::refused,
        units::{push_with_length, units, without_emulation},
    },
};

/// Primaries, transfer and matrix of sRGB, behind which a decoder of AV1 expects samples of 4:4:4.
pub(crate) const SRGB: [u8; 3] = [1, 13, 0];

const HEVC_SETS: [u8; 3] = [32, 33, 34];
/// Units from here on are not slices.
const HEVC_FIRST_WITHOUT_SAMPLES: u8 = 32;
const H264_SLICE: u8 = 1;
const H264_KEY_SLICE: u8 = 5;
const H264_SEQUENCE_SET: u8 = 7;
const H264_PICTURE_SET: u8 = 8;
/// Slices of pictures that decoding can start with, as encoders without leading pictures write them.
#[cfg(any(test, windows, target_os = "macos"))]
const HEVC_KEY_SLICES: [u8; 3] = [19, 20, 21];

const DELIMITER: [u8; 2] = [0x12, 0];
const OBU_DELIMITER: u8 = 2;
const OBU_TILE_GROUP: u8 = 4;
const OBU_FRAME: u8 = 6;
const OBU_PADDING: u8 = 15;

pub(crate) fn h264_unit_type(unit: &[u8]) -> Option<u8> {
    unit.first().map(|header| header & 0x1F)
}

pub(crate) fn hevc_unit_type(unit: &[u8]) -> Option<u8> {
    unit.first().map(|header| (header >> 1) & 0x3F)
}

/// The slices alone, as the parameter sets are in the record of the container.
fn slices(stream: &[u8], is_slice: impl Fn(&[u8]) -> bool) -> Result<Vec<u8>> {
    let mut packet = Vec::with_capacity(stream.len());
    for unit in units(stream).into_iter().filter(|unit| is_slice(unit)) {
        push_with_length(&mut packet, unit);
    }
    if packet.is_empty() {
        return Err(refused("the driver wrote no slice"));
    }
    Ok(packet)
}

pub(crate) fn h264(stream: &[u8]) -> Result<Vec<u8>> {
    slices(stream, |unit| {
        matches!(h264_unit_type(unit), Some(H264_SLICE | H264_KEY_SLICE))
    })
}

pub(crate) fn hevc(stream: &[u8]) -> Result<Vec<u8>> {
    slices(stream, |unit| {
        hevc_unit_type(unit).is_some_and(|kind| kind < HEVC_FIRST_WITHOUT_SAMPLES)
    })
}

/// Whether decoding can start with the picture.
#[cfg(any(test, windows, target_os = "macos"))]
pub(crate) fn is_key_of_h264(stream: &[u8]) -> bool {
    units(stream)
        .into_iter()
        .any(|unit| h264_unit_type(unit) == Some(H264_KEY_SLICE))
}

#[cfg(any(test, windows, target_os = "macos"))]
pub(crate) fn is_key_of_hevc(stream: &[u8]) -> bool {
    units(stream)
        .into_iter()
        .any(|unit| hevc_unit_type(unit).is_some_and(|kind| HEVC_KEY_SLICES.contains(&kind)))
}

/// The first unit of a kind in the headers that a driver wrote.
fn set_in(headers: &[u8], type_of: fn(&[u8]) -> Option<u8>, kind: u8) -> Result<&[u8]> {
    let found = units(headers).into_iter().find(|unit| type_of(unit) == Some(kind));
    found.ok_or_else(|| refused("the driver tells no headers of the stream"))
}

/// The record of the container from the headers of the driver.
pub(crate) fn record_of_h264(headers: &[u8]) -> Result<Vec<u8>> {
    let sequence = set_in(headers, h264_unit_type, H264_SEQUENCE_SET)?;
    let picture = set_in(headers, h264_unit_type, H264_PICTURE_SET)?;
    let profile = sequence.get(1..).and_then(|rest| rest.first_chunk::<3>());
    let profile = profile.ok_or_else(|| refused("the driver wrote a sequence set that is too short"))?;
    Ok(avc_record(*profile, sequence, picture))
}

pub(crate) fn record_of_hevc(headers: &[u8], bit_depth: u8) -> Result<Vec<u8>> {
    /// The header of the unit, and the numbers of the video set and of the layers.
    const BEFORE_PROFILE: usize = 3;
    let [video, sequence, picture] = HEVC_SETS;
    let set = |kind| set_in(headers, hevc_unit_type, kind);
    let sets = [set(video)?, set(sequence)?, set(picture)?];
    let plain = without_emulation(sets[1]);
    let profile = plain.get(BEFORE_PROFILE..).and_then(|rest| rest.first_chunk::<12>());
    let profile = profile.ok_or_else(|| refused("the driver wrote a sequence set that is too short"))?;
    Ok(hevc_record(profile, bit_depth, sets))
}

/// The units of a stream with their headers.
pub(crate) fn av1_units(stream: &[u8]) -> Result<Vec<(u8, &[u8])>> {
    let mut units = Vec::new();
    let mut rest = stream;
    while !rest.is_empty() {
        let unit = Unit::first(rest).ok_or_else(|| refused("the driver wrote a broken unit"))?;
        let (bytes, behind) = rest.split_at(unit.end);
        units.push((unit.kind, bytes));
        rest = behind;
    }
    Ok(units)
}

/// Begins with one delimiter, which the muxers take out where a container wants none.
pub(crate) fn av1(stream: &[u8]) -> Result<Vec<u8>> {
    let units = av1_units(stream)?;
    if !units
        .iter()
        .any(|(kind, _)| matches!(*kind, OBU_TILE_GROUP | OBU_FRAME))
    {
        return Err(refused("the driver wrote no tiles"));
    }
    let mut packet = DELIMITER.to_vec();
    for (kind, bytes) in units {
        if !matches!(kind, OBU_DELIMITER | OBU_PADDING) {
            packet.extend_from_slice(bytes);
        }
    }
    Ok(packet)
}

fn push_set(record: &mut Vec<u8>, set: &[u8]) {
    record.extend_from_slice(&(set.len() as u16).to_be_bytes());
    record.extend_from_slice(set);
}

/// `AVCDecoderConfigurationRecord` of ISO/IEC 14496-15, 5.3.3.1, for samples of 4:2:0 and 8 bits.
pub(crate) fn avc_record(profile_and_level: [u8; 3], sequence_set: &[u8], picture_set: &[u8]) -> Vec<u8> {
    const VERSION: u8 = 1;
    const LENGTH_OF_4_BYTES: u8 = 0xFF;
    const ONE_SEQUENCE_SET: u8 = 0xE1;
    const ONE_PICTURE_SET: u8 = 1;
    const PROFILE_HIGH: u8 = 100;
    /// 4:2:0 and 8 bits of luma and chroma behind reserved bits, and no extensions of the sequence set.
    const SAMPLES: [u8; 4] = [0xFD, 0xF8, 0xF8, 0];
    let [profile, ..] = profile_and_level;
    let mut record = vec![VERSION];
    record.extend_from_slice(&profile_and_level);
    record.extend_from_slice(&[LENGTH_OF_4_BYTES, ONE_SEQUENCE_SET]);
    push_set(&mut record, sequence_set);
    record.push(ONE_PICTURE_SET);
    push_set(&mut record, picture_set);
    if profile == PROFILE_HIGH {
        record.extend_from_slice(&SAMPLES);
    }
    record
}

/// `HEVCDecoderConfigurationRecord` of ISO/IEC 14496-15, 8.3.3.1, from the parameter sets for video, sequence and picture.
pub(crate) fn hevc_record(profile_and_level: &[u8; 12], bit_depth: u8, sets: [&[u8]; 3]) -> Vec<u8> {
    const VERSION: u8 = 1;
    const NO_SEGMENTATION: [u8; 2] = [0xF0, 0];
    const UNKNOWN_PARALLELISM: u8 = 0xFC;
    const CHROMA_420: u8 = 0xFD;
    const RESERVED_OF_DEPTH: u8 = 0xF8;
    const NO_FRAME_RATE: [u8; 2] = [0; 2];
    /// One layer, which may be switched to anywhere, and lengths of four bytes.
    const LAYERS_AND_LENGTHS: u8 = 0b0000_1111;
    const IS_COMPLETE: u8 = 0x80;
    let depth = RESERVED_OF_DEPTH | (bit_depth - 8);
    let mut record = vec![VERSION];
    record.extend_from_slice(profile_and_level);
    record.extend_from_slice(&NO_SEGMENTATION);
    record.extend_from_slice(&[UNKNOWN_PARALLELISM, CHROMA_420, depth, depth]);
    record.extend_from_slice(&NO_FRAME_RATE);
    record.extend_from_slice(&[LAYERS_AND_LENGTHS, HEVC_SETS.len() as u8]);
    for (kind, set) in HEVC_SETS.into_iter().zip(sets) {
        record.extend_from_slice(&[IS_COMPLETE | kind, 0, 1]);
        push_set(&mut record, set);
    }
    record
}

/// `AV1CodecConfigurationRecord` for the main profile and 4:2:0, with the sequence header behind it.
pub(crate) fn av1_record(level: u8, is_high_tier: bool, bit_depth: u8, sequence_header: &[u8]) -> Vec<u8> {
    const MARKER_AND_VERSION: u8 = 0x81;
    const CHROMA_420: u8 = 0b1100;
    let samples = u8::from(is_high_tier) << 7 | u8::from(bit_depth > 8) << 6 | CHROMA_420;
    let mut record = vec![MARKER_AND_VERSION, level, samples, 0];
    record.extend_from_slice(sequence_header);
    record
}

/// `base_q_idx` whose step matches that of H.264 at this quantiser.
pub(crate) fn av1_quantizer(qp: u8) -> u8 {
    const STEP_AT_ZERO: f64 = 0.625;
    const STEPS_PER_DOUBLING: f64 = 6.0;
    /// AV1 has transforms with a larger scale.
    const SCALE: f64 = 6.0;
    let step = STEP_AT_ZERO * (f64::from(qp) / STEPS_PER_DOUBLING).exp2() * SCALE;
    let is_enough = |&index: &u8| f64::from(crate::decoders::av1::step_of_ac(index)) >= step;
    (1..=u8::MAX).find(is_enough).unwrap_or(u8::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_slices_of_h264_are_kept() {
        let stream = [
            0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 4, 5, 0, 0, 1, 0x06, 6,
        ];
        assert_eq!(h264(&stream).unwrap(), [0, 0, 0, 3, 0x65, 4, 5]);
        h264(&stream[..12]).unwrap_err();
    }

    #[test]
    fn key_pictures_are_told_by_their_slices() {
        assert!(is_key_of_h264(&[0, 0, 1, 0x67, 1, 0, 0, 1, 0x65, 4]));
        assert!(!is_key_of_h264(&[0, 0, 1, 0x67, 1, 0, 0, 1, 0x41, 4]));
        assert!(is_key_of_hevc(&[0, 0, 1, 0x26, 1, 7]));
        assert!(!is_key_of_hevc(&[0, 0, 1, 0x02, 1, 7]));
    }

    #[test]
    fn only_slices_of_hevc_are_kept() {
        let stream = [0, 0, 1, 0x42, 1, 9, 0, 0, 1, 0x26, 1, 7, 0, 0, 1, 0x4E, 1, 5];
        assert_eq!(hevc(&stream).unwrap(), [0, 0, 0, 3, 0x26, 1, 7]);
        hevc(&stream[..6]).unwrap_err();
    }

    #[test]
    fn packets_of_av1_have_one_delimiter() {
        let tiles = [OBU_FRAME << 3 | 0b10, 2, 1, 2];
        let padding = [OBU_PADDING << 3 | 0b10, 1, 0];
        let expected = [DELIMITER.as_slice(), &tiles].concat();
        assert_eq!(av1(&tiles).unwrap(), expected);
        assert_eq!(av1(&[expected.as_slice(), &padding].concat()).unwrap(), expected);
        av1(&DELIMITER).unwrap_err();
        av1(&expected[..5]).unwrap_err();
    }

    #[test]
    fn quantisers_of_av1_have_the_step_of_h264() {
        let step = crate::decoders::av1::step_of_ac(av1_quantizer(30));
        assert!((116..=126).contains(&step), "{step}");
        assert!(av1_quantizer(51) > av1_quantizer(40));
        assert_eq!(av1_quantizer(0), 1);
    }
}
