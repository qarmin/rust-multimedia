//! Between the two framings of H.264: lengths in front of NAL units (MP4, Matroska) and start codes (AVI).

use super::NAL_LENGTH_BYTES;

const START_CODE: [u8; 4] = [0, 0, 0, 1];
const AVCC_FIXED: usize = 5;
const SPS_COUNT_MASK: u8 = 0x1F;

/// Parameter sets of an `avcC` box, each with a start code in front.
pub(super) fn parameter_sets(config: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut reader = config.get(AVCC_FIXED..).unwrap_or_default();
    let mut take_sets = |count: usize, reader: &mut &[u8]| {
        for _ in 0..count {
            let Some((length, rest)) = reader.split_first_chunk::<2>() else {
                return;
            };
            let length = usize::from(u16::from_be_bytes(*length));
            let Some((set, rest)) = rest.split_at_checked(length) else {
                return;
            };
            out.extend_from_slice(&START_CODE);
            out.extend_from_slice(set);
            *reader = rest;
        }
    };
    let Some((&count, rest)) = reader.split_first() else {
        return out;
    };
    reader = rest;
    take_sets(usize::from(count & SPS_COUNT_MASK), &mut reader);
    if let Some((&count, rest)) = reader.split_first() {
        reader = rest;
        take_sets(usize::from(count), &mut reader);
    }
    out
}

/// The packet with start codes; a key frame gets the parameter sets in front, as streams without a header need them.
pub(super) fn to_annex_b(config: &[u8], data: &[u8], key: bool) -> Vec<u8> {
    let mut out = if key { parameter_sets(config) } else { Vec::new() };
    let mut rest = data;
    while let Some((length, tail)) = rest.split_first_chunk::<NAL_LENGTH_BYTES>() {
        let length = u32::from_be_bytes(*length) as usize;
        let Some((nal, tail)) = tail.split_at_checked(length) else {
            break;
        };
        out.extend_from_slice(&START_CODE);
        out.extend_from_slice(nal);
        rest = tail;
    }
    out
}
