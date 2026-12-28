use super::*;
use crate::{
    decoders::{common::media::Chroma, vp9::MapFacts},
    hw::jobs::vp9::job,
};

#[expect(clippy::unnecessary_wraps, reason = "stands for a search that may fail")]
const fn find(number: u32) -> Option<VASurfaceID> {
    Some(100 + number)
}

#[test]
fn header_reaches_its_fields() {
    let parameters = picture_parameters(&job(), &find).unwrap();
    assert_eq!((parameters.frame_width, parameters.frame_height), (1920, 1080));
    assert_eq!(parameters.reference_frames[..4], [101, 102, VA_INVALID_SURFACE, 104]);
    assert_eq!(
        (parameters.frame_header_length_in_bytes, parameters.first_partition_size),
        (2, 3)
    );
    let set = pic::SUBSAMPLING_X.of(true)
        | pic::SUBSAMPLING_Y.of(true)
        | pic::FRAME_TYPE.of(true)
        | pic::SHOW_FRAME.of(true)
        | pic::ALLOW_HIGH_PRECISION_MV.of(true)
        | pic::MCOMP_FILTER_TYPE.of(4_u32)
        | pic::REFRESH_FRAME_CONTEXT.of(true)
        | pic::FRAME_CONTEXT_IDX.of(1_u32)
        | pic::GOLDEN_REF_FRAME.of(1_u32)
        | pic::ALT_REF_FRAME.of(3_u32)
        | pic::ALT_REF_FRAME_SIGN_BIAS.of(true);
    assert_eq!(parameters.pic_fields, set);
    assert_eq!(parameters.mb_segment_tree_probs, [CERTAIN; 7]);
}

#[test]
fn missing_reference_is_refused() {
    let mut job = job();
    job.references[1] = 2;
    picture_parameters(&job, &find).map(drop).unwrap_err();
    job.kind = FrameType::Intra;
    picture_parameters(&job, &find).unwrap();
}

#[test]
fn only_a_segmented_frame_fills_all_segments() {
    let mut job = job();
    let parameters = slice_parameters(&job).unwrap();
    assert_eq!(parameters.slice_data_size, 6);
    assert_eq!(parameters.seg_param[0].luma_dc_quant_scale, 50);
    assert_eq!(parameters.seg_param[0].chroma_ac_quant_scale, 64);
    assert_eq!(parameters.seg_param[2].luma_dc_quant_scale, 0);

    job.is_segmented = true;
    job.map = Some(MapFacts {
        tree: [1, 2, 3, 4, 5, 6, 7],
        prediction: Some([8, 9, 10]),
    });
    let parameters = slice_parameters(&job).unwrap();
    assert_eq!(parameters.seg_param[2].segment_flags, 0b1111);
    assert_eq!(parameters.seg_param[7].luma_ac_quant_scale, 60);
    let parameters = picture_parameters(&job, &find).unwrap();
    assert_eq!(parameters.segment_pred_probs, [8, 9, 10]);
}

#[test]
fn other_chroma_and_depths_are_refused() {
    let mut job = job();
    assert_eq!(Vp9::format(&job).unwrap().profiles, PROFILES);
    job.bit_depth = 10;
    assert_eq!(Vp9::format(&job).unwrap().profiles, DEEP_PROFILES);
    job.bit_depth = 12;
    Vp9::format(&job).unwrap_err();
    job.bit_depth = 8;
    job.chroma = Chroma::Yuv444;
    Vp9::format(&job).unwrap_err();
}
