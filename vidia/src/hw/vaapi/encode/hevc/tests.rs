#![expect(non_upper_case_globals, reason = "the attributes have the names of the headers")]

use super::*;
use crate::{
    decoders::{
        common::{
            accelerated::{PicturePlanner, Step},
            limits::Limits,
            media::Packet,
        },
        hevc::HevcPlanner,
    },
    hw::units::push_with_length,
};

/// Every tool that may be used, transforms of 4 to 32 and trees of 64 samples.
fn driver(kind: VAConfigAttribType) -> Option<u32> {
    let may = 1_u32;
    match kind {
        VAConfigAttribEncPackedHeaders => Some(0x1F),
        VAConfigAttribEncHEVCFeatures => Some(
            feature::AMP.of(may)
                | feature::SAO.of(may)
                | feature::TEMPORAL_MVP.of(may)
                | feature::SIGN_DATA_HIDING.of(may)
                | feature::TRANSFORM_SKIP.of(may)
                | feature::CU_QP_DELTA.of(VA_FEATURE_REQUIRED),
        ),
        VAConfigAttribEncHEVCBlockSizes => Some(
            block::LARGEST_TREE_MINUS3.of(3_u32)
                | block::LARGEST_TRANSFORM_MINUS2.of(3_u32)
                | block::DEPTH_INTER.of(2_u32)
                | block::DEPTH_INTRA.of(2_u32),
        ),
        _ => None,
    }
}

fn config() -> EncoderConfig {
    EncoderConfig::new(1920, 1080, 25)
}

fn planned(since_key: u32) -> Planned {
    Planned {
        number: u64::from(since_key),
        since_key,
        keys_before: 0,
        qp: 30,
        look: Look::default(),
    }
}

const PLACES: Places = Places {
    reconstructed: 7,
    reference: Some(6),
    coded: 9,
};

#[test]
fn tools_follow_the_driver() {
    let codec = Hevc::new(&config(), &driver).unwrap();
    let tools = codec.stream.tools;
    assert_eq!((tools.log2_tree, tools.log2_smallest_coding), (6, 3));
    assert_eq!((tools.log2_largest_transform, tools.log2_smallest_transform), (5, 2));
    assert!(tools.has_sao && tools.has_qp_deltas && !tools.skips_transforms);
    assert_eq!(codec.coded_size(), (1920, 1088));
    assert_eq!(codec.stream.trees(), 30 * 17);
    assert_eq!(codec.stream.level, 120);
}

#[test]
fn drivers_that_tell_too_little_are_refused() {
    for missing in [
        VAConfigAttribEncPackedHeaders,
        VAConfigAttribEncHEVCFeatures,
        VAConfigAttribEncHEVCBlockSizes,
    ] {
        let forgetful = |kind| if kind == missing { None } else { driver(kind) };
        assert!(Hevc::new(&config(), &forgetful).is_err());
    }
    tools(feature::PCM.of(VA_FEATURE_REQUIRED), u32::MAX).unwrap_err();
}

#[test]
fn both_lists_are_filled_where_the_driver_wants_it() {
    let codec = Hevc::new(&config(), &|kind| match kind {
        VAConfigAttribPredictionDirection => Some(VA_PREDICTION_DIRECTION_BI_NOT_EMPTY),
        kind => driver(kind),
    })
    .unwrap();
    let picture = planned(3);
    let kind = codec.stream.kind(&picture);
    assert_eq!(kind, SliceKind::Bidirectional);
    let slice = codec.slice(kind, &picture, &PLACES);
    assert_eq!(
        (slice.ref_pic_list0[0].picture_id, slice.ref_pic_list1[0].picture_id),
        (6, 6)
    );
    assert_eq!(slice.ref_pic_list1[0].pic_order_cnt, 2);
    assert_eq!(slice.ref_pic_list1[1].picture_id, VA_INVALID_SURFACE);
}

/// The headers alone, with some bytes where the blocks would be.
fn paper_packet(codec: &Hevc, picture: &Planned) -> Vec<u8> {
    let mut unit = codec.stream.slice_header(codec.stream.kind(picture), picture);
    unit.extend_from_slice(&[0x55; 8]);
    let mut packet = Vec::new();
    push_with_length(&mut packet, &unit);
    packet
}

#[test]
fn our_own_parser_reads_the_headers() {
    let doubled = |kind| match kind {
        VAConfigAttribPredictionDirection => Some(VA_PREDICTION_DIRECTION_BI_NOT_EMPTY),
        kind => driver(kind),
    };
    let drivers: [&dyn Fn(VAConfigAttribType) -> Option<u32>; 2] = [&driver, &doubled];
    for driver in drivers {
        let codec = Hevc::new(&config(), driver).unwrap();
        let record = codec.codec_config(Look::of_colors(false, [1; 3]));
        let mut planner = HevcPlanner::new(&record, Limits::default()).unwrap();
        let mut jobs = Vec::new();
        for since_key in 0..3 {
            let data = paper_packet(&codec, &planned(since_key));
            let packet = Packet {
                track: 0,
                offset: 0,
                pts: Some(i64::from(since_key)),
                dts: None,
                key: since_key == 0,
                new_config: None,
                data: data.into(),
            };
            planner.send(&packet).unwrap();
            while let Some(step) = planner.next_step() {
                if let Step::Decode(job) = step {
                    jobs.push(job);
                }
            }
        }
        planner.flush().unwrap();
        while let Some(step) = planner.next_step() {
            if let Step::Decode(job) = step {
                jobs.push(job);
            }
        }
        let orders: Vec<_> = jobs.iter().map(|job| (job.order, job.references.len())).collect();
        assert_eq!(orders, [(0, 0), (1, 1), (2, 1)]);
        let sequence = &jobs[0].sequence;
        assert_eq!((sequence.width, sequence.height), (1920, 1088));
        assert!(sequence.has_asymmetric_partitions);
    }
}
