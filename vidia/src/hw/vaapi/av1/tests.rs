use super::*;
use crate::{
    decoders::av1::RestorationType,
    hw::{
        frames::Format,
        jobs::av1::{change, job},
    },
};

#[expect(clippy::unnecessary_wraps, reason = "stands for a search that may fail")]
const fn find(number: u32) -> Option<VASurfaceID> {
    Some(100 + number)
}

#[test]
fn headers_reach_their_fields() {
    let job = job();
    let format = Av1::format(&job).unwrap();
    assert_eq!((format.size, format.format), ((64, 48), Format::Nv12));
    let parameters = picture_parameters(&job, &find).unwrap();
    assert_eq!(
        (parameters.frame_width_minus1, parameters.frame_height_minus1),
        (63, 47)
    );
    assert_eq!(parameters.current_frame, 100 + job.surface);
    assert_eq!(parameters.ref_frame_map, [VA_INVALID_SURFACE; 8]);
    assert_eq!((parameters.base_qindex, parameters.filter_level), (100, [5, 6]));
    assert_eq!((parameters.filter_level_u, parameters.filter_level_v), (1, 2));
    assert_eq!(
        u32::from(parameters.loop_filter_info_fields),
        filter::SHARPNESS_LEVEL.of(2_u32)
    );
    assert_eq!((parameters.cdef_damping_minus_3, parameters.cdef_bits), (1, 0));
    assert_eq!(
        (parameters.cdef_y_strengths[0], parameters.cdef_uv_strengths[0]),
        (4, 8)
    );
    assert_eq!((parameters.tile_cols, parameters.tile_rows), (1, 1));
    assert_eq!(
        (parameters.width_in_sbs_minus_1[0], parameters.primary_ref_frame),
        (0, 7)
    );
    assert_eq!(parameters.superres_scale_denominator, 8);
    assert_eq!(parameters.wm[0].wmmat, [0, 0, 1 << 16, 0, 0, 1 << 16, 0, 0]);
    let [tile] = &job.tiles[..] else {
        panic!("one tile expected")
    };
    assert_eq!(tile_parameters(tile).unwrap().slice_data_size, 3);
}

#[test]
fn restoration_has_other_numbers_than_the_header() {
    let mut job = job();
    change(&mut job, |header| {
        header.restoration.r#type = [
            RestorationType::Switchable,
            RestorationType::Wiener,
            RestorationType::None,
        ];
        header.restoration.unit_size = [8, 7];
    });
    let parameters = picture_parameters(&job, &find).unwrap();
    let expected = restoration::YFRAME_RESTORATION_TYPE.of(3_u32)
        | restoration::CBFRAME_RESTORATION_TYPE.of(1_u32)
        | restoration::LR_UNIT_SHIFT.of(2_u32)
        | restoration::LR_UV_SHIFT.of(1_u32);
    assert_eq!(u32::from(parameters.loop_restoration_fields), expected);
}

#[test]
fn what_drivers_do_differently_is_refused() {
    let mut grainy = job();
    change(&mut grainy, |header| header.film_grain.present = 1);
    Av1::format(&grainy).unwrap_err();

    let mut scaled = job();
    scaled.scales_references = true;
    Av1::format(&scaled).unwrap_err();

    let mut lost = job();
    change(&mut lost, |header| header.frame_type = FrameType::Inter);
    picture_parameters(&lost, &find).map(drop).unwrap_err();
    lost.stored = [Some(1); 8];
    picture_parameters(&lost, &find).unwrap();
}
