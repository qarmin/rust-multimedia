use super::*;
use crate::{
    decoders::{common::media::Chroma, hevc::PcmFacts},
    hw::jobs::hevc::{job, segment},
};

/// Surfaces of the driver count from 100.
fn find(number: u32) -> Option<VASurfaceID> {
    (number < 10).then_some(number + 100)
}

#[test]
fn parameters_of_a_picture() {
    let parameters = picture_parameters(&job(), &find).map_err(|error| error.to_string());
    let Ok(parameters) = parameters else {
        panic!("refused");
    };
    assert_eq!(
        (parameters.CurrPic.picture_id, parameters.CurrPic.pic_order_cnt),
        (103, 12)
    );
    let [first, second, third, ..] = parameters.ReferenceFrames;
    assert_eq!((first.picture_id, first.pic_order_cnt, first.flags), (101, 16, 32));
    assert_eq!((second.picture_id, second.pic_order_cnt, second.flags), (102, 8, 16));
    assert_eq!((third.picture_id, third.flags), (VA_INVALID_SURFACE, 1));
    // 4:2:0, partitions, smoothing, signs, QP of areas, weights of both, tiles, filter across slices
    let expected = 1 | 1 << 6 | 1 << 7 | 1 << 8 | 1 << 10 | 1 << 12 | 1 << 14 | 1 << 16;
    assert_eq!(parameters.pic_fields, expected);
    // temporal motion, choice of contexts, chroma offsets, sample offsets
    assert_eq!(parameters.slice_parsing_fields, 1 << 2 | 1 << 3 | 1 << 6 | 1 << 7);
    assert_eq!((parameters.init_qp_minus26, parameters.diff_cu_qp_delta_depth), (-6, 2));
    assert_eq!(
        (parameters.num_tile_columns_minus1, parameters.num_tile_rows_minus1),
        (1, 0)
    );
    assert_eq!(
        (
            parameters.column_width_minus1[..3].to_vec(),
            parameters.row_height_minus1[0]
        ),
        (vec![14, 14, 0], 16)
    );
    assert_eq!(
        (parameters.st_rps_bits, parameters.log2_max_pic_order_cnt_lsb_minus4),
        (11, 4)
    );
}

#[test]
fn parameters_of_a_slice() {
    let Ok(parameters) = slice_parameters(&segment(), true) else {
        panic!("refused");
    };
    assert_eq!((parameters.slice_data_size, parameters.slice_data_byte_offset), (4, 9));
    assert_eq!(
        parameters.RefPicList.map(|list| [list[0], list[1], list[2]]),
        [[1, 0, 0xFF], [0, 0xFF, 0xFF]]
    );
    // the last one, offsets of luma, other contexts, temporal motion from the second list, filter across slices
    assert_eq!(parameters.LongSliceFlags, 1 | 1 << 6 | 1 << 9 | 1 << 10 | 1 << 13);
    assert_eq!(
        (parameters.collocated_ref_idx, parameters.five_minus_max_num_merge_cand),
        (0, 2)
    );
    assert_eq!(
        (
            parameters.luma_log2_weight_denom,
            parameters.delta_chroma_log2_weight_denom
        ),
        (6, -1)
    );
    assert_eq!(
        (parameters.delta_luma_weight_l0[1], parameters.luma_offset_l0[1]),
        (-4, -7)
    );
    assert_eq!(
        (parameters.delta_chroma_weight_l0[1], parameters.ChromaOffsetL0[1]),
        ([1, -1], [4, -5])
    );
}

#[test]
fn only_what_drivers_know_is_accepted() {
    let format = Hevc::format(&job()).unwrap();
    assert_eq!(
        (format.size, format.surfaces, format.format),
        ((1920, 1080), 9, Format::P010)
    );
    assert_eq!(format.profiles, [VAProfileHEVCMain10]);
    let is_refused = |change: fn(&mut PictureJob)| {
        let mut job = job();
        change(&mut job);
        Hevc::format(&job).is_err()
    };
    assert!(is_refused(|job| job.sequence.is_extended = true));
    assert!(is_refused(|job| job.sequence.bit_depths = [10, 8]));
    assert!(is_refused(|job| job.sequence.chroma = Chroma::Yuv422));
    assert!(is_refused(|job| job.references = vec![job.references[0]; 16]));
    assert!(is_refused(|job| {
        job.picture.chroma_qp_offsets = [0, 7];
        job.segments[0].is_deblocking_disabled = false;
        job.segments[0].deblocking_offsets = [0, -1];
    }));
    assert!(!is_refused(|job| {
        job.picture.chroma_qp_offsets = [6, 6];
        job.segments[0].is_deblocking_disabled = false;
        job.segments[0].deblocking_offsets = [0, -1];
    }));
    // blocks of raw samples are fine
    assert!(!is_refused(|job| {
        job.sequence.pcm = Some(PcmFacts {
            bit_depths: [8; 2],
            log2_smallest: 3,
            log2_largest: 5,
            is_unfiltered: true,
        });
    }));
}
