use super::*;
use crate::{
    decoders::av1::RestorationType,
    hw::{
        frames::Format,
        jobs::av1::{change, job},
    },
};

fn find(number: u32) -> Option<u8> {
    (number < 50).then_some(number as u8 + 10)
}

#[test]
fn headers_reach_their_fields() {
    let job = job();
    let format = Av1::format(&job).unwrap();
    assert_eq!((format.size, format.format), ((64, 48), Format::Nv12));
    let parameters = picture_parameters(&job, &find, 6).unwrap();
    assert_eq!((parameters.width, parameters.height), (64, 48));
    assert_eq!((parameters.largest_width, parameters.largest_height), (64, 48));
    assert_eq!(u32::from(parameters.current), 10 + job.surface);
    assert_eq!((parameters.bit_depth, parameters.super_resolution), (8, 8));
    assert_eq!(parameters.stored, [0xFF; 8]);
    assert_eq!(parameters.references[0].slot, 0xFF);
    let tiles = &parameters.tiles;
    assert_eq!(
        (tiles.columns, tiles.rows, tiles.widths[0], tiles.heights[0]),
        (1, 1, 1, 1)
    );
    assert_eq!((parameters.primary_reference, parameters.report), (7, 6));
    // a key frame that is shown, 4:2:0
    assert_eq!(parameters.format, 0b11_0100);

    let filters = &parameters.filters;
    assert_eq!((filters.levels, filters.level_u, filters.level_v), ([5, 6], 1, 2));
    assert_eq!((filters.sharpness, filters.flags), (2, 0));
    assert_eq!(
        (parameters.quantizers.base, parameters.quantizers.matrices),
        (100, [0xFF; 3])
    );
    assert_eq!(parameters.directions.flags, 1);
    assert_eq!((parameters.directions.luma[0], parameters.directions.chroma[0]), (1, 2));
}

#[test]
fn both_parts_of_a_strength_change_places() {
    let mut job = job();
    change(&mut job, |header| {
        header.cdef.y_strength[0] = 0b10_1011;
        header.restoration.r#type[0] = RestorationType::Switchable;
        header.restoration.unit_size = [8, 7];
    });
    let parameters = picture_parameters(&job, &find, 1).unwrap();
    assert_eq!(parameters.directions.luma[0], 0b1100_1010);
    assert_eq!(parameters.filters.restoration[0], 3);
    assert_eq!(parameters.filters.log2_restoration_units, [8, 7, 7]);
}

#[test]
fn a_predicted_frame_needs_its_references() {
    let mut job = job();
    change(&mut job, |header| header.frame_type = FrameType::Inter);
    assert!(picture_parameters(&job, &find, 1).is_err());
    job.stored = [Some(1); 8];
    let parameters = picture_parameters(&job, &find, 1).unwrap();
    assert_eq!(parameters.stored, [11; 8]);
    let reference = &parameters.references[0];
    assert_eq!((reference.width, reference.height), (64, 48));
    assert_eq!(reference.motion, [0, 0, 1 << 16, 0, 0, 1 << 16]);
}

#[test]
fn tiles_lie_one_behind_the_other() {
    let mut job = job();
    let mut second = job.tiles[0].clone();
    second.column = 1;
    job.tiles.push(second);
    let submission = Av1::describe(&job, &find, 1).unwrap();
    assert_eq!((submission.parameters.len(), submission.slices.len()), (912, 32));
    assert_eq!(
        submission.slices[16..],
        [3, 0, 0, 0, 3, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0xFF, 0]
    );
    assert_eq!(submission.data[..7], [1, 2, 3, 1, 2, 3, 0]);
}
