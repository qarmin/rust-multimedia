use super::*;
use crate::{
    decoders::common::media::Chroma,
    hw::jobs::h264::{job, slice},
};

/// Surfaces of the driver count from 100.
fn find(number: u32) -> Option<VASurfaceID> {
    (number < 10).then_some(number + 100)
}

#[test]
fn parameters_of_a_picture() {
    let parameters = picture_parameters(&job(), 108, &find);
    assert_eq!((parameters.CurrPic.picture_id, parameters.CurrPic.frame_idx), (108, 3));
    let [first, second, ..] = parameters.ReferenceFrames;
    assert_eq!((first.picture_id, first.frame_idx, first.flags), (107, 2, 8));
    assert_eq!((first.TopFieldOrderCnt, first.BottomFieldOrderCnt), (4, 5));
    assert_eq!((second.picture_id, second.flags), (VA_INVALID_SURFACE, 1));
    let size = (
        parameters.picture_width_in_mbs_minus1,
        parameters.picture_height_in_mbs_minus1,
    );
    assert_eq!(size, (119, 67));
    // 4:2:0, frames only, 8x8 inference, large blocks, 6 bits of order
    assert_eq!(parameters.seq_fields, 1 | 1 << 4 | 1 << 6 | 1 << 7 | 2 << 14);
    // CABAC, weights of P and implicit ones of B, 8x8 transform, control of the filter, a reference
    assert_eq!(parameters.pic_fields, 1 | 1 << 1 | 2 << 2 | 1 << 4 | 1 << 8 | 1 << 10);
    assert_eq!(
        (parameters.pic_init_qp_minus26, parameters.second_chroma_qp_index_offset),
        (-3, -1)
    );
}

#[test]
fn parameters_of_a_slice() {
    let parameters = slice_parameters(&slice(), None, &find).unwrap();
    assert_eq!((parameters.slice_data_size, parameters.slice_data_bit_offset), (4, 30));
    assert_eq!((parameters.slice_qp_delta, parameters.cabac_init_idc), (-3, 2));
    assert_eq!(
        (parameters.slice_alpha_c0_offset_div2, parameters.slice_beta_offset_div2),
        (1, -2)
    );
    assert_eq!(
        (parameters.RefPicList0[0].picture_id, parameters.RefPicList0[0].flags),
        (107, 8)
    );
    assert_eq!(parameters.RefPicList1[0].flags, VA_PICTURE_H264_INVALID);
    assert_eq!((parameters.luma_weight_l0[0], parameters.luma_offset_l0[0]), (33, -4));
    assert_eq!(
        (parameters.chroma_weight_l0[0], parameters.chroma_offset_l0[0]),
        ([65, 66], [1, 2])
    );
    assert_eq!((parameters.luma_weight_l0_flag, parameters.luma_weight_l1_flag), (1, 0));
}

#[test]
fn pictures_that_the_stream_lacks_are_replaced() {
    let mut slice = slice();
    slice.lists[0][0].frame.surface = 50;
    let parameters = slice_parameters(&slice, Some(103), &find).unwrap();
    assert_eq!(parameters.RefPicList0[0].picture_id, 103);
    assert!(
        slice_parameters(&slice, None, &find)
            .map(drop)
            .is_err_and(|error| error.to_string().contains("H.264"))
    );
}

#[test]
fn only_what_drivers_know_is_accepted() {
    let format = H264::format(&job()).unwrap();
    assert_eq!((format.size, format.surfaces), ((1920, 1088), 11));
    assert_eq!(format.profiles, [VAProfileH264High]);
    let refused = |change: fn(&mut PictureJob)| {
        let mut job = job();
        change(&mut job);
        H264::format(&job).unwrap_err()
    };
    refused(|job| job.sequence.chroma = Chroma::Yuv422);
    refused(|job| job.sequence.bit_depth = 12);
    refused(|job| job.sequence.profile = 88);
    refused(|job| job.picture.has_slice_groups = true);
    refused(|job| job.deviates_like_x264 = true);
    refused(|job| {
        let mut earlier = job.slices[0].clone();
        job.slices[0].first_macroblock = 9;
        earlier.first_macroblock = 3;
        job.slices.push(earlier);
    });
}
