use super::*;
use crate::hw::jobs::h264::job;

fn find(number: u32) -> Option<i32> {
    (number == 7).then_some(4)
}

#[test]
fn parameters_of_a_picture() {
    let parameters = picture_parameters(&job(), &find);
    assert_eq!(
        (
            parameters.log2_max_frame_num_minus4,
            parameters.log2_max_pic_order_cnt_lsb_minus4,
            parameters.frame_num,
        ),
        (0, 2, 3)
    );
    assert_eq!(
        (
            parameters.num_ref_idx_l0_active_minus1,
            parameters.num_ref_idx_l1_active_minus1
        ),
        (2, 0)
    );
    assert_eq!(
        (parameters.weighted_bipred_idc, parameters.pic_init_qp_minus26),
        (2, -3)
    );
    assert_eq!((parameters.bitfield_1, parameters.MbaffFrameFlag), (0b10, 0));
    let [first, second, ..] = parameters.dpb;
    assert_eq!((first.PicIdx, first.FrameIdx, first.used_for_reference), (4, 2, 3));
    assert_eq!((first.FieldOrderCnt, first.not_existing), ([4, 5], 0));
    assert_eq!((second.PicIdx, second.used_for_reference), (-1, 0));
}

#[test]
fn lost_pictures_and_single_fields_are_marked() {
    let mut job = job();
    job.references[0].surface = 5;
    job.references[0].fields = [false, true];
    let [first, ..] = picture_parameters(&job, &find).dpb;
    assert_eq!((first.PicIdx, first.not_existing, first.used_for_reference), (-1, 1, 2));
}

#[test]
fn a_field_is_told_from_a_frame() {
    let mut job = job();
    job.sequence.adaptive_fields = true;
    job.field = Some(Field::Bottom);
    job.is_second_field = true;
    let mut submission = Submission::new(2, (1920, 1088));
    H264::describe(&job, &find, &mut submission).unwrap();
    let parameters = submission.parameters;
    assert_eq!(
        (
            parameters.field_pic_flag,
            parameters.bottom_field_flag,
            parameters.second_field,
            parameters.intra_pic_flag,
        ),
        (1, 1, 1, 0)
    );
    // SAFETY: it was written just now.
    let of_codec = unsafe { parameters.CodecSpecific.h264 };
    assert_eq!((of_codec.bitfield_1, of_codec.MbaffFrameFlag), (0b11, 0));
}

#[test]
fn the_device_never_gets_more_surfaces_than_it_takes() {
    let mut job = job();
    assert_eq!(H264::format(&job).unwrap().surfaces, 11);
    (job.sequence.buffer_frames, job.sequence.reference_frames) = (16, 16);
    assert_eq!(H264::format(&job).unwrap().surfaces, MOST_SURFACES);
}
