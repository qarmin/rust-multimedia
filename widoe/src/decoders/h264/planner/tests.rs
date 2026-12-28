use std::borrow::Cow;

use super::*;
use crate::decoders::{
    common::error::Error,
    h264::decoder::tests::{IDR_SLICE, fields, sets_of_fields, unit},
};

const START_CODE: &[u8] = &[0, 0, 1];

fn with_start_codes(units: &[Vec<u8>]) -> Vec<u8> {
    units.iter().flat_map(|unit| [START_CODE, &unit[..]].concat()).collect()
}

fn planner() -> H264Planner {
    H264Planner::new(&with_start_codes(&sets_of_fields()), Limits::default()).unwrap()
}

fn send(planner: &mut H264Planner, unit: Vec<u8>, pts: i64) -> Result<Vec<Step<PictureJob>>> {
    let data = with_start_codes(&[unit]);
    planner.send(&Packet {
        track: 0,
        offset: 0,
        pts: Some(pts),
        dts: None,
        key: false,
        new_config: None,
        data: Cow::Borrowed(&data),
    })?;
    Ok(std::iter::from_fn(|| planner.next_step()).collect())
}

#[test]
fn two_fields_become_jobs_for_one_surface() {
    let mut planner = planner();
    let [first, second] = fields();

    let steps = send(&mut planner, first.clone(), 7).unwrap();
    let [Step::Decode(top)] = &steps[..] else {
        panic!("{steps:?}");
    };
    assert_eq!((top.field, top.is_second_field), (Some(Field::Top), false));
    assert!(top.is_idr && top.is_reference && top.references.is_empty());
    let sequence = &top.sequence;
    assert_eq!([sequence.profile, sequence.constraints, sequence.level], [77, 0, 30]);
    assert_eq!((sequence.width, sequence.height, sequence.order_kind), (1, 2, 2));
    assert_eq!(top.slices.len(), 1);
    assert_eq!(top.slices[0].unit, first);
    assert_eq!((top.slices[0].kind, top.slices[0].data_position), (SliceType::I, 27));

    let steps = send(&mut planner, second, 8).unwrap();
    let [Step::Decode(bottom), Step::Show(shown)] = &steps[..] else {
        panic!("{steps:?}");
    };
    assert_eq!((bottom.field, bottom.is_second_field), (Some(Field::Bottom), true));
    assert_eq!(bottom.surface, top.surface);
    let reference = StoredFrame {
        surface: top.surface,
        is_long: false,
        index: 0,
        fields: [true, false],
        orders: [0; 2],
    };
    assert_eq!(bottom.references, [reference]);
    let slice = &bottom.slices[0];
    assert_eq!((slice.kind, slice.data_position), (SliceType::P, 28));
    // the stream has only one field to refer to, which stands in for the other one too
    let entry = ListEntry {
        frame: reference,
        field: Some(Field::Top),
    };
    assert_eq!(slice.lists, [vec![entry; 2], Vec::new()]);
    assert_eq!((shown.surface, shown.pts, shown.only), (top.surface, Some(7), None));
    assert_eq!((shown.shape.width, shown.shape.height), (16, 32));
}

#[test]
fn surfaces_are_released_when_nothing_refers_to_them() {
    let mut planner = planner();
    let mut released = Vec::new();
    let mut decoded = Vec::new();
    for pts in 0..3 {
        for field in fields() {
            for step in send(&mut planner, field, pts).unwrap() {
                match step {
                    Step::Decode(job) => decoded.push(job.surface),
                    Step::Release(surface) => released.push(surface),
                    Step::Show(_) => {}
                }
            }
        }
    }
    decoded.dedup();
    assert_eq!(decoded, [1, 2, 3]);
    assert_eq!(released, [1, 2]);
}

#[test]
fn slices_behind_the_picture_never_reach_a_driver() {
    let slice = unit(IDR_SLICE, |bits| {
        // the second macroblock of a field that has one
        bits.ue(1).ue(7).ue(0).u(4, 0).u(2, 0b10).ue(0).u(2, 0).se(0);
        bits.ue(3).ue(0).se(0).u(1, 1);
    });
    let error = send(&mut planner(), slice, 0).unwrap_err();
    assert!(matches!(error, Error::Malformed { .. }), "{error}");
}
