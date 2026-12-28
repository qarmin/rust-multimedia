use super::*;
use crate::hw::jobs::hevc::job;

fn find(number: u32) -> Option<i32> {
    (number < 10).then_some(number as i32 + 10)
}

#[test]
fn parameters_of_a_picture() {
    let parameters = picture_parameters(&job(), &find).unwrap();
    assert_eq!(
        (
            parameters.pic_width_in_luma_samples,
            parameters.pic_height_in_luma_samples
        ),
        (1920, 1080)
    );
    assert_eq!(
        (parameters.bit_depth_luma_minus8, parameters.bit_depth_chroma_minus8),
        (2, 2)
    );
    assert_eq!((parameters.init_qp_minus26, parameters.pps_cr_qp_offset), (-6, -6));
    assert_eq!(
        (parameters.tiles_enabled_flag, parameters.num_tile_columns_minus1),
        (1, 1)
    );
    assert_eq!(parameters.column_width_minus1[..2], [14, 14]);
    assert_eq!(parameters.loop_filter_across_tiles_enabled_flag, 0);

    assert_eq!(parameters.RefPicIdx[..3], [11, 12, -1]);
    assert_eq!(parameters.PicOrderCntVal[..2], [16, 8]);
    assert_eq!(
        (parameters.RefPicSetStCurrBefore[0], parameters.RefPicSetStCurrAfter[0]),
        (1, 0)
    );
    assert_eq!(
        (
            parameters.NumPocTotalCurr,
            parameters.NumPocStCurrBefore,
            parameters.NumPocLtCurr
        ),
        (2, 1, 0)
    );
    assert_eq!(parameters.NumBitsForShortTermRPSInSlice, 11);
}

#[test]
fn missing_and_surplus_references_are_refused() {
    let mut lost = job();
    lost.references[0].surface = 50;
    assert!(picture_parameters(&lost, &find).is_err());
    let mut many = job();
    many.before = vec![0; 9];
    assert!(picture_parameters(&many, &find).is_err());
}
