#![expect(non_upper_case_globals, reason = "the attributes have the names of the headers")]

use super::*;
use crate::decoders::{
    av1::Av1Planner,
    common::{
        accelerated::{PicturePlanner, Step},
        limits::Limits,
        media::Packet,
    },
};

/// Headers of sequences and frames, all filters and transforms, and nothing that has to be used.
fn driver(kind: VAConfigAttribType) -> Option<u32> {
    match kind {
        VAConfigAttribEncPackedHeaders => Some(0b11),
        VAConfigAttribEncAV1 => Some(0x0155_5555),
        VAConfigAttribEncAV1Ext1 => Some(0x1F),
        VAConfigAttribEncAV1Ext2 => Some(0x7F),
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
        look: Look::of_colors(false, [1; 3]),
    }
}

/// A temporal delimiter with its size.
const DELIMITER: [u8; 2] = [0x12, 0];
const OBU_TILE_GROUP: u8 = 4;

/// What a driver would write, with a tile that holds nothing of use.
fn paper_stream(codec: &Av1, picture: &Planned) -> Vec<u8> {
    let quantizer = packets::av1_quantizer(picture.qp);
    let filters = Filters::of(quantizer, picture.is_key());
    let mut stream = DELIMITER.to_vec();
    if picture.is_key() {
        stream.extend(codec.stream.sequence_header(picture.look));
    }
    stream.extend(codec.stream.frame_header(picture, quantizer, filters));
    stream.extend([OBU_TILE_GROUP << 3 | 0b10, 4, 1, 2, 3, 4]);
    stream
}

#[test]
fn levels_follow_size_and_speed() {
    assert_eq!(Av1::new(&config(), &driver).unwrap().stream.level, 8);
    let large = EncoderConfig::new(3840, 2160, 25);
    assert_eq!(Av1::new(&large, &driver).unwrap().stream.level, 12);
    assert!(Av1::new(&EncoderConfig::new(7680, 4320, 25), &driver).is_err());
}

#[test]
fn drivers_that_need_more_are_refused() {
    let no_headers = |kind| {
        if kind == VAConfigAttribEncPackedHeaders {
            Some(1)
        } else {
            driver(kind)
        }
    };
    assert!(Av1::new(&config(), &no_headers).is_err());
    let needs_palettes = |kind| {
        if kind == VAConfigAttribEncAV1 {
            Some(VA_FEATURE_REQUIRED << 12)
        } else {
            driver(kind)
        }
    };
    assert!(Av1::new(&config(), &needs_palettes).is_err());
}

#[test]
fn our_own_parser_reads_the_headers() {
    let plain = |kind| {
        if kind == VAConfigAttribEncPackedHeaders {
            Some(0b11)
        } else {
            None
        }
    };
    let drivers: [&dyn Fn(VAConfigAttribType) -> Option<u32>; 2] = [&driver, &plain];
    for driver in drivers {
        let codec = Av1::new(&config(), driver).unwrap();
        let mut planner = Av1Planner::new(&codec.codec_config(planned(0).look), Limits::default());
        for since_key in 0..3 {
            let picture = planned(since_key);
            let packet = Packet {
                track: 0,
                offset: 0,
                pts: Some(i64::from(since_key)),
                dts: None,
                key: since_key == 0,
                new_config: None,
                data: paper_stream(&codec, &picture).into(),
            };
            planner.send(&packet).unwrap();
            let mut jobs = Vec::new();
            while let Some(step) = planner.next_step() {
                if let Step::Decode(job) = step {
                    jobs.push(job);
                }
            }
            assert_eq!(jobs.len(), 1);
            let job = &jobs[0];
            assert_eq!((job.size(), job.bit_depth(), job.tiles.len()), ((1920, 1080), 8, 1));
            let filters = Filters::of(packets::av1_quantizer(30), picture.is_key());
            assert_eq!(job.header.quant.yac, packets::av1_quantizer(30));
            assert_eq!(job.header.loopfilter.level_y, [filters.level; 2]);
            assert_eq!(job.header.cdef.y_strength[0], filters.strength());
        }
    }
}
