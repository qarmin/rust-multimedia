use super::*;
use crate::decoders::{
    common::{limits::Limits, links::Follower},
    h264::{H264Follower, bit_writer::BitWriter},
};

const SEQUENCE_SET: u8 = 0x67;
const PICTURE_SET: u8 = 0x68;
const SUBSET_SEQUENCE_SET: u8 = 0x6F;
pub(crate) const IDR_SLICE: u8 = 0x65;
const SLICE: u8 = 0x61;

pub(crate) fn unit(header: u8, write: impl FnOnce(&mut BitWriter)) -> Vec<u8> {
    let mut bits = BitWriter::default();
    bits.u(8, header.into());
    write(&mut bits);
    bits.finish()
}

/// Main profile, 16x32 samples in fields, one reference frame, CAVLC.
pub(crate) fn sets_of_fields() -> [Vec<u8>; 2] {
    let sequence = unit(SEQUENCE_SET, |bits| {
        bits.u(8, 77).u(8, 0).u(8, 30).ue(0);
        // bits of `frame_num`, order of decoding, reference frames, no gaps
        bits.ue(0).ue(2).ue(1).u(1, 0);
        // size in macroblocks and pairs of them, fields, not adaptive, no cropping, nothing about the display
        bits.ue(0).ue(0).u(1, 0).u(1, 0).u(1, 1).u(1, 0).u(1, 0);
    });
    let picture = unit(PICTURE_SET, |bits| {
        bits.ue(0).ue(0).u(2, 0).ue(0).ue(0).ue(0).u(3, 0);
        bits.se(0).se(0).se(0).u(3, 0);
    });
    [sequence, picture]
}

#[test]
fn picture_sets_of_other_layers_may_not_fit() {
    let [sequence, _] = sets_of_fields();
    let subset = unit(SUBSET_SEQUENCE_SET, |bits| {
        bits.u(8, 83).u(8, 0).u(8, 30).ue(0);
    });
    let picture = unit(PICTURE_SET, |bits| {
        // two slice groups, runs that are longer than the picture
        bits.ue(1).ue(0).u(2, 0).ue(1).ue(0).ue(50).ue(50).u(8, 0x80);
    });
    let mut decoder = Decoder::default();
    decoder.decode(&sequence, 0, None).unwrap();
    assert!(decoder.decode(&picture, 0, None).is_err());
    let mut decoder = Decoder::default();
    for unit in [&sequence, &subset, &picture] {
        decoder.decode(unit, 0, None).unwrap();
    }
}

/// Slices of the two fields of one frame, the second of which needs a frame before them.
pub(crate) fn fields() -> [Vec<u8>; 2] {
    let first = unit(IDR_SLICE, |bits| {
        // the top field of frame 0, no long reference
        bits.ue(0).ue(7).ue(0).u(4, 0).u(2, 0b10).ue(0).u(2, 0).se(0);
        // a macroblock predicted from its mean without coefficients
        bits.ue(3).ue(0).se(0).u(1, 1);
    });
    let second = unit(SLICE, |bits| {
        // the bottom field with two references, of which only the first one exists
        bits.ue(0).ue(5).ue(0).u(4, 0).u(2, 0b11).u(1, 1).ue(1);
        bits.u(2, 0).se(0);
        // a macroblock that is predicted from the second one
        bits.ue(0).ue(0).u(1, 0).se(0).se(0).ue(0);
    });
    [first, second]
}

#[test]
fn fields_in_two_packets_are_always_decoded() {
    let start_code = [0, 0, 1];
    let packets = fields().map(|field| [&start_code, &*field].concat());
    let sets = sets_of_fields().map(|set| [&start_code, &*set].concat());
    let mut follower = H264Follower::new(&[], Limits::default()).unwrap();
    assert!(follower.follow(&sets.concat()).is_some_and(|frames| frames.is_empty()));
    for (packet, is_first) in packets.iter().zip([true, false]) {
        assert!(follower.follow(packet).is_none());
        assert_eq!(follower.awaits_more(), is_first);
    }
    assert_eq!(follower.follow(&packets.concat()).map(|frames| frames.len()), Some(1));
}

#[test]
fn a_field_does_not_wait_for_itself() {
    for threads in [1, 2] {
        let mut decoder = Decoder::default();
        decoder.set_threads(threads);
        for unit in sets_of_fields().iter().chain(&fields()) {
            decoder.decode(unit, 0, None).unwrap();
        }
        decoder.finish();
        let (fault, _) = decoder.take_faults()[0];
        assert!(
            matches!(fault, Fault::Invalid("H.264 reference picture is missing")),
            "{fault:?}"
        );
        assert!(decoder.take_frame().is_some_and(|frame| frame.damaged));
        assert!(decoder.take_frame().is_none());
    }
}

/// Extended profile, so many macroblocks above each other, one reference frame.
fn extended_sets(rows: u32) -> [Vec<u8>; 2] {
    let sequence = unit(SEQUENCE_SET, |bits| {
        // Extended profile, 4 bits of `frame_num`, order of decoding, one reference frame, no gaps
        bits.u(8, 88).u(8, 0).u(8, 30).ue(0).ue(0).ue(2).ue(1).u(1, 0);
        // one macroblock across, only frames, direct prediction by 8x8, no cropping, nothing about the display
        bits.ue(0).ue(rows - 1).u(1, 1).u(1, 1).u(1, 0).u(1, 0);
    });
    let picture = unit(PICTURE_SET, |bits| {
        bits.ue(0).ue(0).u(2, 0).ue(0).ue(0).ue(0).u(3, 0);
        // slices control the filter, intra macroblocks only see each other, no redundant pictures
        bits.se(0).se(0).se(0).u(3, 0b110);
    });
    [sequence, picture]
}

/// A grey picture of 16x32 samples and one behind it whose slice is in partitions. Its first macroblock is grey with a first
/// coefficient, the second one is copied from the picture before with one in its first block.
fn units_with_partitions() -> [Vec<u8>; 6] {
    const HEADERS: u8 = 0x62;
    const INTRA: u8 = 0x63;
    const INTER: u8 = 0x64;
    const SLICE_NUMBER: u32 = 3;
    let [sequence, picture] = extended_sets(2);
    let key = unit(IDR_SLICE, |bits| {
        bits.ue(0).ue(7).ue(0).u(4, 0).ue(0).u(2, 0).se(0).ue(1);
        for _ in 0..2 {
            bits.ue(3).ue(0).se(0).u(1, 1);
        }
    });
    let headers = unit(HEADERS, |bits| {
        bits.ue(0).ue(5).ue(0).u(4, 1).u(3, 0).se(0).ue(1).ue(SLICE_NUMBER);
        // not skipped, predicted from its mean without coefficients of blocks
        bits.ue(0).ue(8).ue(0).se(0);
        // not skipped, one vector without a difference, coefficients in the first quarter of luma
        bits.ue(0).ue(0).se(0).se(0).ue(2).se(0);
    });
    // one coefficient, which is 1, without zeros before it
    let one = |bits: &mut BitWriter| {
        bits.u(2, 0b01).u(1, 0).u(1, 1);
    };
    let intra = unit(INTRA, |bits| {
        bits.ue(SLICE_NUMBER);
        one(bits);
    });
    let inter = unit(INTER, |bits| {
        bits.ue(SLICE_NUMBER);
        one(bits);
        // three blocks without any
        bits.u(3, 0b111);
    });
    [sequence, picture, key, headers, intra, inter]
}

#[test]
fn coefficients_come_from_their_partitions() {
    let mut decoder = Decoder::default();
    for unit in &units_with_partitions() {
        decoder.decode(unit, 0, None).unwrap();
    }
    decoder.finish();
    assert!(decoder.take_faults().is_empty());
    let frames = [decoder.take_frame().unwrap(), decoder.take_frame().unwrap()];
    let luma = frames.map(|frame| frame.to_bytes()[..512].to_vec());
    assert!(luma[0].iter().all(|&sample| sample == 128));
    let expected = |at: usize| match (at % 16, at / 16) {
        (_, 0..16) => 129,
        (0..4, 16..20) => 131,
        _ => 128,
    };
    assert_eq!(luma[1], (0..512).map(expected).collect::<Vec<u8>>());
}

/// Editions of the standard disagree about the contexts of intra macroblocks there.
#[test]
fn a_fault_in_partitions_with_constrained_prediction_is_no_damage() {
    let mut units = units_with_partitions();
    let end = units[5].len() - 1;
    units[5].splice(end..end, [0xFF; 4]);
    let mut decoder = Decoder::default();
    for unit in &units {
        decoder.decode(unit, 0, None).unwrap();
    }
    decoder.finish();
    assert!(matches!(decoder.take_faults()[0].0, Fault::Unsupported(_)));
}

#[test]
fn a_missing_partition_is_damage() {
    let units = units_with_partitions();
    for missing in [4, 5] {
        let mut decoder = Decoder::default();
        for (index, unit) in units.iter().enumerate() {
            if index != missing {
                decoder.decode(unit, 0, None).unwrap();
            }
        }
        decoder.finish();
        let (fault, _) = decoder.take_faults()[0];
        assert_eq!(fault, Fault::Invalid("H.264 slice: one of its partitions is missing"));
    }
    let [sequence, picture, key, _, intra, _] = units;
    let mut decoder = Decoder::default();
    for unit in [sequence, picture, key] {
        decoder.decode(&unit, 0, None).unwrap();
    }
    assert!(decoder.decode(&intra, 0, None).is_err());
}

#[test]
fn predictions_of_switching_slices_are_quantised() {
    let [sequence, picture] = extended_sets(1);
    let slice = unit(IDR_SLICE, |bits| {
        // SI, both quantisers as in the picture set, no filter
        bits.ue(0).ue(9).ue(0).u(4, 0).ue(0).u(2, 0).se(0).se(0).ue(1);
        // SI, all predictions as expected, coefficients in the first quarter of luma
        bits.ue(0).u(16, 0xFFFF).ue(0).ue(29).se(0);
        // a first coefficient of 1, then three blocks without any
        bits.u(2, 0b01).u(1, 0).u(1, 1).u(3, 0b111);
    });
    let mut decoder = Decoder::default();
    for unit in [sequence, picture, slice] {
        decoder.decode(&unit, 0, None).unwrap();
    }
    decoder.finish();
    assert!(decoder.take_faults().is_empty());
    let samples = decoder.take_frame().unwrap().to_bytes();
    // 128 is quantised to 39, one more is 130, and that stays the same in the other blocks
    assert_eq!(samples[..256], [130; 256]);
    assert_eq!(samples[256..], [128; 128]);
}
