use super::*;
use crate::decoders::mpeg4::h263::header::{Modes, tests::pack};

const COLUMNS: u64 = 8;
const MACROBLOCKS: u64 = 48;
const ADDRESS_BITS: u32 = 6;
const SECOND_SLICE: u64 = 13;

fn header(modes: Modes) -> Header {
    Header {
        width: 128,
        height: 96,
        is_intra: true,
        is_disposable: false,
        round_down: false,
        quantizer: 5,
        has_level_sizes: false,
        has_streams: false,
        modes,
        lasting: None,
    }
}

/// A flat key picture of 128x96 in two slices, the second one telling this address.
fn decode_slices(address: u64) -> ([Plane; 3], Result<(), Fault>) {
    let mut fields = vec![(1, 1), (0, ADDRESS_BITS), (1, 1)];
    for index in 0..MACROBLOCKS {
        if index == SECOND_SLICE {
            fields.extend([(1, 17), (1, 1), (address, ADDRESS_BITS), (9, 5), (1, 1), (0, 2)]);
        }
        // no coefficients, then the six DC coefficients
        fields.extend([(1, 1), (0b0011, 4)]);
        fields.extend([(100, 8); BLOCKS]);
    }
    let data = pack(&fields);
    let modes = Modes {
        has_deblocking: true,
        slice_address_bits: Some(ADDRESS_BITS),
        ..Modes::default()
    };
    let tables = Tables::new();
    decode(
        &tables,
        &header(modes),
        Dialect::Itu,
        None,
        &mut BitReader::new(&data),
        true,
    )
}

#[test]
fn slices_may_begin_at_any_macroblock() {
    let (planes, result) = decode_slices(SECOND_SLICE);
    assert_eq!(result, Ok(()));
    for plane in planes {
        assert!(plane.samples.iter().all(|&sample| sample == 100));
    }
}

#[test]
fn prediction_without_coefficients_is_grey() {
    // no change of the quantizer, prediction from the left, no coefficients
    let fields: Vec<_> = (0..MACROBLOCKS)
        .flat_map(|_| [(1, 1), (0b11, 2), (0b0011, 4)])
        .collect();
    let modes = Modes {
        predicts_intra: true,
        ..Modes::default()
    };
    let data = pack(&fields);
    let tables = Tables::new();
    let (planes, result) = decode(
        &tables,
        &header(modes),
        Dialect::Itu,
        None,
        &mut BitReader::new(&data),
        true,
    );
    assert_eq!(result, Ok(()));
    assert!(
        planes
            .iter()
            .flat_map(|plane| &plane.samples)
            .all(|&sample| sample == 128)
    );
}

#[test]
fn a_missing_slice_is_damage() {
    assert!(decode_slices(SECOND_SLICE + COLUMNS).1.is_err());
}

#[test]
fn still_macroblocks_overlap_without_a_change() {
    let past = [(128, 96), (64, 48), (64, 48)].map(|(width, height)| Plane {
        samples: (0..width * height).map(|at| (at * 7 % 251) as u8).collect(),
        width,
        height,
    });
    let fields = [(1, 1); MACROBLOCKS as usize];
    let modes = Modes {
        has_overlap: true,
        ..Modes::default()
    };
    let header = Header {
        is_intra: false,
        ..header(modes)
    };
    let data = pack(&fields);
    let tables = Tables::new();
    let (planes, result) = decode(
        &tables,
        &header,
        Dialect::Itu,
        Some(&past),
        &mut BitReader::new(&data),
        true,
    );
    assert_eq!(result, Ok(()));
    for (new, old) in planes.iter().zip(&past) {
        assert!(new.samples == old.samples);
    }
}
