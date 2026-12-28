//! Structures and constants of libva 2.23 (VA-API 1.23, <https://github.com/intel/libva>), whose headers are under the
//! MIT licence of Intel and others, see `LICENSE_THIRD_PARTY`. Written by `scripts/extract_bindings.py`, do not edit.

use std::ffi::c_void;

use super::{Bits, Plain};

pub type VAAV1TransformationType = u32;
pub type VABufferID = u32;
pub type VABufferType = u32;
pub type VAConfigAttribType = u32;
pub type VAEncMiscParameterType = u32;
pub type VAEncPackedHeaderType = u32;
pub type VAEncTransformationTypeAV1 = u32;
pub type VAEntrypoint = u32;
pub type VAImageID = u32;
pub type VAProfile = i32;
pub type VASurfaceID = u32;

pub const VA_STATUS_SUCCESS: u32 = 0;
pub const VA_STATUS_ERROR_DECODING_ERROR: u32 = 23;
pub const VA_FOURCC_NV12: u32 = 842094158;
pub const VA_FOURCC_P010: u32 = 808530000;
pub const VA_LSB_FIRST: u32 = 1;
pub const VA_INVALID_ID: u32 = 4294967295;
pub const VA_INVALID_SURFACE: u32 = 4294967295;
pub const VA_PROGRESSIVE: u32 = 1;
pub const VA_ATTRIB_NOT_SUPPORTED: u32 = 2147483648;
pub const VA_SLICE_DATA_FLAG_ALL: u32 = 0;
pub const VA_RT_FORMAT_YUV420: u32 = 1;
pub const VA_RT_FORMAT_YUV420_10: u32 = 256;
pub const VAConfigAttribRTFormat: VAConfigAttribType = 0;
pub const VAConfigAttribMaxPictureWidth: VAConfigAttribType = 18;
pub const VAConfigAttribMaxPictureHeight: VAConfigAttribType = 19;
pub const VAConfigAttribRateControl: VAConfigAttribType = 5;
pub const VAConfigAttribEncPackedHeaders: VAConfigAttribType = 10;
pub const VAConfigAttribPredictionDirection: VAConfigAttribType = 39;
pub const VA_PREDICTION_DIRECTION_BI_NOT_EMPTY: u32 = 4;
pub const VA_FEATURE_REQUIRED: u32 = 2;
pub const VAConfigAttribEncHEVCFeatures: VAConfigAttribType = 50;
pub const VAConfigAttribEncHEVCBlockSizes: VAConfigAttribType = 51;
pub const VAConfigAttribEncQualityRange: VAConfigAttribType = 21;
pub const VAConfigAttribEncAV1: VAConfigAttribType = 52;
pub const VAConfigAttribEncAV1Ext1: VAConfigAttribType = 53;
pub const VAConfigAttribEncAV1Ext2: VAConfigAttribType = 54;
pub const VA_RC_CQP: u32 = 16;
pub const VA_ENC_PACKED_HEADER_SEQUENCE: u32 = 1;
pub const VA_ENC_PACKED_HEADER_PICTURE: u32 = 2;
pub const VA_ENC_PACKED_HEADER_SLICE: u32 = 4;
pub const VAEncPackedHeaderSequence: VAEncPackedHeaderType = 1;
pub const VAEncPackedHeaderPicture: VAEncPackedHeaderType = 2;
pub const VAEncPackedHeaderSlice: VAEncPackedHeaderType = 3;
pub const VAEntrypointVLD: VAEntrypoint = 1;
pub const VAEntrypointEncSlice: VAEntrypoint = 6;
pub const VAEntrypointEncSliceLP: VAEntrypoint = 8;
pub const VAProfileH264ConstrainedBaseline: VAProfile = 13;
pub const VAProfileH264Main: VAProfile = 6;
pub const VAProfileH264High: VAProfile = 7;
pub const VAProfileH264High10: VAProfile = 36;
pub const VAProfileHEVCMain: VAProfile = 17;
pub const VAProfileHEVCMain10: VAProfile = 18;
pub const VAProfileVP9Profile0: VAProfile = 19;
pub const VAProfileVP9Profile2: VAProfile = 21;
pub const VAProfileAV1Profile0: VAProfile = 32;
pub const VAPictureParameterBufferType: VABufferType = 0;
pub const VAIQMatrixBufferType: VABufferType = 1;
pub const VASliceParameterBufferType: VABufferType = 4;
pub const VASliceDataBufferType: VABufferType = 5;
pub const VA_PICTURE_H264_INVALID: u32 = 1;
pub const VA_PICTURE_H264_TOP_FIELD: u32 = 2;
pub const VA_PICTURE_H264_BOTTOM_FIELD: u32 = 4;
pub const VA_PICTURE_H264_SHORT_TERM_REFERENCE: u32 = 8;
pub const VA_PICTURE_H264_LONG_TERM_REFERENCE: u32 = 16;
pub const VA_PICTURE_HEVC_INVALID: u32 = 1;
pub const VA_PICTURE_HEVC_LONG_TERM_REFERENCE: u32 = 8;
pub const VA_PICTURE_HEVC_RPS_ST_CURR_BEFORE: u32 = 16;
pub const VA_PICTURE_HEVC_RPS_ST_CURR_AFTER: u32 = 32;
pub const VA_PICTURE_HEVC_RPS_LT_CURR: u32 = 64;
pub const VAEncCodedBufferType: VABufferType = 21;
pub const VAEncSequenceParameterBufferType: VABufferType = 22;
pub const VAEncPictureParameterBufferType: VABufferType = 23;
pub const VAEncSliceParameterBufferType: VABufferType = 24;
pub const VAEncPackedHeaderParameterBufferType: VABufferType = 25;
pub const VAEncPackedHeaderDataBufferType: VABufferType = 26;
pub const VAEncMiscParameterBufferType: VABufferType = 27;
pub const VAEncMiscParameterTypeQualityLevel: VAEncMiscParameterType = 6;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VAConfigAttrib {
    pub type_: VAConfigAttribType,
    pub value: u32,
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VAConfigAttrib>() == 8);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VAConfigAttrib {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VAImageFormat {
    pub fourcc: u32,
    pub byte_order: u32,
    pub bits_per_pixel: u32,
    pub depth: u32,
    pub red_mask: u32,
    pub green_mask: u32,
    pub blue_mask: u32,
    pub alpha_mask: u32,
    pub va_reserved: [u32; 4],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VAImageFormat>() == 48);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VAImageFormat {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VAImage {
    pub image_id: VAImageID,
    pub format: VAImageFormat,
    pub buf: VABufferID,
    pub width: u16,
    pub height: u16,
    pub data_size: u32,
    pub num_planes: u32,
    pub pitches: [u32; 3],
    pub offsets: [u32; 3],
    pub num_palette_entries: i32,
    pub entry_bytes: i32,
    pub component_order: [i8; 4],
    pub va_reserved: [u32; 4],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VAImage>() == 120);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VAImage {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VAPictureH264 {
    pub picture_id: VASurfaceID,
    pub frame_idx: u32,
    pub flags: u32,
    pub TopFieldOrderCnt: i32,
    pub BottomFieldOrderCnt: i32,
    pub va_reserved: [u32; 4],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VAPictureH264>() == 36);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VAPictureH264 {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VAPictureParameterBufferH264 {
    pub CurrPic: VAPictureH264,
    pub ReferenceFrames: [VAPictureH264; 16],
    pub picture_width_in_mbs_minus1: u16,
    pub picture_height_in_mbs_minus1: u16,
    pub bit_depth_luma_minus8: u8,
    pub bit_depth_chroma_minus8: u8,
    pub num_ref_frames: u8,
    pub seq_fields: u32,
    pub num_slice_groups_minus1: u8,
    pub slice_group_map_type: u8,
    pub slice_group_change_rate_minus1: u16,
    pub pic_init_qp_minus26: i8,
    pub pic_init_qs_minus26: i8,
    pub chroma_qp_index_offset: i8,
    pub second_chroma_qp_index_offset: i8,
    pub pic_fields: u32,
    pub frame_num: u16,
    pub va_reserved: [u32; 8],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VAPictureParameterBufferH264>() == 672);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VAPictureParameterBufferH264 {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VAIQMatrixBufferH264 {
    pub ScalingList4x4: [[u8; 16]; 6],
    pub ScalingList8x8: [[u8; 64]; 2],
    pub va_reserved: [u32; 4],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VAIQMatrixBufferH264>() == 240);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VAIQMatrixBufferH264 {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VASliceParameterBufferH264 {
    pub slice_data_size: u32,
    pub slice_data_offset: u32,
    pub slice_data_flag: u32,
    pub slice_data_bit_offset: u16,
    pub first_mb_in_slice: u16,
    pub slice_type: u8,
    pub direct_spatial_mv_pred_flag: u8,
    pub num_ref_idx_l0_active_minus1: u8,
    pub num_ref_idx_l1_active_minus1: u8,
    pub cabac_init_idc: u8,
    pub slice_qp_delta: i8,
    pub disable_deblocking_filter_idc: u8,
    pub slice_alpha_c0_offset_div2: i8,
    pub slice_beta_offset_div2: i8,
    pub RefPicList0: [VAPictureH264; 32],
    pub RefPicList1: [VAPictureH264; 32],
    pub luma_log2_weight_denom: u8,
    pub chroma_log2_weight_denom: u8,
    pub luma_weight_l0_flag: u8,
    pub luma_weight_l0: [i16; 32],
    pub luma_offset_l0: [i16; 32],
    pub chroma_weight_l0_flag: u8,
    pub chroma_weight_l0: [[i16; 2]; 32],
    pub chroma_offset_l0: [[i16; 2]; 32],
    pub luma_weight_l1_flag: u8,
    pub luma_weight_l1: [i16; 32],
    pub luma_offset_l1: [i16; 32],
    pub chroma_weight_l1_flag: u8,
    pub chroma_weight_l1: [[i16; 2]; 32],
    pub chroma_offset_l1: [[i16; 2]; 32],
    pub va_reserved: [u32; 4],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VASliceParameterBufferH264>() == 3128);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VASliceParameterBufferH264 {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VAPictureHEVC {
    pub picture_id: VASurfaceID,
    pub pic_order_cnt: i32,
    pub flags: u32,
    pub va_reserved: [u32; 4],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VAPictureHEVC>() == 28);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VAPictureHEVC {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VAPictureParameterBufferHEVC {
    pub CurrPic: VAPictureHEVC,
    pub ReferenceFrames: [VAPictureHEVC; 15],
    pub pic_width_in_luma_samples: u16,
    pub pic_height_in_luma_samples: u16,
    pub pic_fields: u32,
    pub sps_max_dec_pic_buffering_minus1: u8,
    pub bit_depth_luma_minus8: u8,
    pub bit_depth_chroma_minus8: u8,
    pub pcm_sample_bit_depth_luma_minus1: u8,
    pub pcm_sample_bit_depth_chroma_minus1: u8,
    pub log2_min_luma_coding_block_size_minus3: u8,
    pub log2_diff_max_min_luma_coding_block_size: u8,
    pub log2_min_transform_block_size_minus2: u8,
    pub log2_diff_max_min_transform_block_size: u8,
    pub log2_min_pcm_luma_coding_block_size_minus3: u8,
    pub log2_diff_max_min_pcm_luma_coding_block_size: u8,
    pub max_transform_hierarchy_depth_intra: u8,
    pub max_transform_hierarchy_depth_inter: u8,
    pub init_qp_minus26: i8,
    pub diff_cu_qp_delta_depth: u8,
    pub pps_cb_qp_offset: i8,
    pub pps_cr_qp_offset: i8,
    pub log2_parallel_merge_level_minus2: u8,
    pub num_tile_columns_minus1: u8,
    pub num_tile_rows_minus1: u8,
    pub column_width_minus1: [u16; 19],
    pub row_height_minus1: [u16; 21],
    pub slice_parsing_fields: u32,
    pub log2_max_pic_order_cnt_lsb_minus4: u8,
    pub num_short_term_ref_pic_sets: u8,
    pub num_long_term_ref_pic_sps: u8,
    pub num_ref_idx_l0_default_active_minus1: u8,
    pub num_ref_idx_l1_default_active_minus1: u8,
    pub pps_beta_offset_div2: i8,
    pub pps_tc_offset_div2: i8,
    pub num_extra_slice_header_bits: u8,
    pub st_rps_bits: u32,
    pub va_reserved: [u32; 8],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VAPictureParameterBufferHEVC>() == 604);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VAPictureParameterBufferHEVC {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VAIQMatrixBufferHEVC {
    pub ScalingList4x4: [[u8; 16]; 6],
    pub ScalingList8x8: [[u8; 64]; 6],
    pub ScalingList16x16: [[u8; 64]; 6],
    pub ScalingList32x32: [[u8; 64]; 2],
    pub ScalingListDC16x16: [u8; 6],
    pub ScalingListDC32x32: [u8; 2],
    pub va_reserved: [u32; 4],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VAIQMatrixBufferHEVC>() == 1016);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VAIQMatrixBufferHEVC {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VASliceParameterBufferHEVC {
    pub slice_data_size: u32,
    pub slice_data_offset: u32,
    pub slice_data_flag: u32,
    pub slice_data_byte_offset: u32,
    pub slice_segment_address: u32,
    pub RefPicList: [[u8; 15]; 2],
    pub LongSliceFlags: u32,
    pub collocated_ref_idx: u8,
    pub num_ref_idx_l0_active_minus1: u8,
    pub num_ref_idx_l1_active_minus1: u8,
    pub slice_qp_delta: i8,
    pub slice_cb_qp_offset: i8,
    pub slice_cr_qp_offset: i8,
    pub slice_beta_offset_div2: i8,
    pub slice_tc_offset_div2: i8,
    pub luma_log2_weight_denom: u8,
    pub delta_chroma_log2_weight_denom: i8,
    pub delta_luma_weight_l0: [i8; 15],
    pub luma_offset_l0: [i8; 15],
    pub delta_chroma_weight_l0: [[i8; 2]; 15],
    pub ChromaOffsetL0: [[i8; 2]; 15],
    pub delta_luma_weight_l1: [i8; 15],
    pub luma_offset_l1: [i8; 15],
    pub delta_chroma_weight_l1: [[i8; 2]; 15],
    pub ChromaOffsetL1: [[i8; 2]; 15],
    pub five_minus_max_num_merge_cand: u8,
    pub num_entry_point_offsets: u16,
    pub entry_offset_to_subset_array: u16,
    pub slice_data_num_emu_prevn_bytes: u16,
    pub va_reserved: [u32; 2],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VASliceParameterBufferHEVC>() == 264);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VASliceParameterBufferHEVC {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VADecPictureParameterBufferVP9 {
    pub frame_width: u16,
    pub frame_height: u16,
    pub reference_frames: [VASurfaceID; 8],
    pub pic_fields: u32,
    pub filter_level: u8,
    pub sharpness_level: u8,
    pub log2_tile_rows: u8,
    pub log2_tile_columns: u8,
    pub frame_header_length_in_bytes: u8,
    pub first_partition_size: u16,
    pub mb_segment_tree_probs: [u8; 7],
    pub segment_pred_probs: [u8; 3],
    pub profile: u8,
    pub bit_depth: u8,
    pub va_reserved: [u32; 8],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VADecPictureParameterBufferVP9>() == 92);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VADecPictureParameterBufferVP9 {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VASegmentParameterVP9 {
    pub segment_flags: u16,
    pub filter_level: [[u8; 2]; 4],
    pub luma_ac_quant_scale: i16,
    pub luma_dc_quant_scale: i16,
    pub chroma_ac_quant_scale: i16,
    pub chroma_dc_quant_scale: i16,
    pub va_reserved: [u32; 4],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VASegmentParameterVP9>() == 36);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VASegmentParameterVP9 {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VASliceParameterBufferVP9 {
    pub slice_data_size: u32,
    pub slice_data_offset: u32,
    pub slice_data_flag: u32,
    pub seg_param: [VASegmentParameterVP9; 8],
    pub va_reserved: [u32; 4],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VASliceParameterBufferVP9>() == 316);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VASliceParameterBufferVP9 {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VASegmentationStructAV1 {
    pub segment_info_fields: u32,
    pub feature_data: [[i16; 8]; 8],
    pub feature_mask: [u8; 8],
    pub va_reserved: [u32; 4],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VASegmentationStructAV1>() == 156);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VASegmentationStructAV1 {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VAFilmGrainStructAV1 {
    pub film_grain_info_fields: u32,
    pub grain_seed: u16,
    pub num_y_points: u8,
    pub point_y_value: [u8; 14],
    pub point_y_scaling: [u8; 14],
    pub num_cb_points: u8,
    pub point_cb_value: [u8; 10],
    pub point_cb_scaling: [u8; 10],
    pub num_cr_points: u8,
    pub point_cr_value: [u8; 10],
    pub point_cr_scaling: [u8; 10],
    pub ar_coeffs_y: [i8; 24],
    pub ar_coeffs_cb: [i8; 25],
    pub ar_coeffs_cr: [i8; 25],
    pub cb_mult: u8,
    pub cb_luma_mult: u8,
    pub cb_offset: u16,
    pub cr_mult: u8,
    pub cr_luma_mult: u8,
    pub cr_offset: u16,
    pub va_reserved: [u32; 4],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VAFilmGrainStructAV1>() == 176);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VAFilmGrainStructAV1 {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VAWarpedMotionParamsAV1 {
    pub wmtype: VAAV1TransformationType,
    pub wmmat: [i32; 8],
    pub invalid: u8,
    pub va_reserved: [u32; 4],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VAWarpedMotionParamsAV1>() == 56);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VAWarpedMotionParamsAV1 {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VADecPictureParameterBufferAV1 {
    pub profile: u8,
    pub order_hint_bits_minus_1: u8,
    pub bit_depth_idx: u8,
    pub matrix_coefficients: u8,
    pub seq_info_fields: u32,
    pub current_frame: VASurfaceID,
    pub current_display_picture: VASurfaceID,
    pub anchor_frames_num: u8,
    pub anchor_frames_list: *mut c_void,
    pub frame_width_minus1: u16,
    pub frame_height_minus1: u16,
    pub output_frame_width_in_tiles_minus_1: u16,
    pub output_frame_height_in_tiles_minus_1: u16,
    pub ref_frame_map: [VASurfaceID; 8],
    pub ref_frame_idx: [u8; 7],
    pub primary_ref_frame: u8,
    pub order_hint: u8,
    pub seg_info: VASegmentationStructAV1,
    pub film_grain_info: VAFilmGrainStructAV1,
    pub tile_cols: u8,
    pub tile_rows: u8,
    pub width_in_sbs_minus_1: [u16; 63],
    pub height_in_sbs_minus_1: [u16; 63],
    pub tile_count_minus_1: u16,
    pub context_update_tile_id: u16,
    pub pic_info_fields: u32,
    pub superres_scale_denominator: u8,
    pub interp_filter: u8,
    pub filter_level: [u8; 2],
    pub filter_level_u: u8,
    pub filter_level_v: u8,
    pub loop_filter_info_fields: u8,
    pub ref_deltas: [i8; 8],
    pub mode_deltas: [i8; 2],
    pub base_qindex: u8,
    pub y_dc_delta_q: i8,
    pub u_dc_delta_q: i8,
    pub u_ac_delta_q: i8,
    pub v_dc_delta_q: i8,
    pub v_ac_delta_q: i8,
    pub qmatrix_fields: u16,
    pub mode_control_fields: u32,
    pub cdef_damping_minus_3: u8,
    pub cdef_bits: u8,
    pub cdef_y_strengths: [u8; 8],
    pub cdef_uv_strengths: [u8; 8],
    pub loop_restoration_fields: u16,
    pub wm: [VAWarpedMotionParamsAV1; 7],
    pub va_reserved: [u32; 8],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VADecPictureParameterBufferAV1>() == 1160);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VADecPictureParameterBufferAV1 {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VASliceParameterBufferAV1 {
    pub slice_data_size: u32,
    pub slice_data_offset: u32,
    pub slice_data_flag: u32,
    pub tile_row: u16,
    pub tile_column: u16,
    pub tg_start: u16,
    pub tg_end: u16,
    pub anchor_frame_idx: u8,
    pub tile_idx_in_tile_list: u16,
    pub va_reserved: [u32; 4],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VASliceParameterBufferAV1>() == 40);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VASliceParameterBufferAV1 {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VACodedBufferSegment {
    pub size: u32,
    pub bit_offset: u32,
    pub status: u32,
    pub reserved: u32,
    pub buf: *mut c_void,
    pub next: *mut c_void,
    pub va_reserved: [u32; 4],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VACodedBufferSegment>() == 48);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VACodedBufferSegment {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VAEncPackedHeaderParameterBuffer {
    pub type_: u32,
    pub bit_length: u32,
    pub has_emulation_bytes: u8,
    pub va_reserved: [u32; 4],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VAEncPackedHeaderParameterBuffer>() == 28);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VAEncPackedHeaderParameterBuffer {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VAEncSequenceParameterBufferH264 {
    pub seq_parameter_set_id: u8,
    pub level_idc: u8,
    pub intra_period: u32,
    pub intra_idr_period: u32,
    pub ip_period: u32,
    pub bits_per_second: u32,
    pub max_num_ref_frames: u32,
    pub picture_width_in_mbs: u16,
    pub picture_height_in_mbs: u16,
    pub seq_fields: u32,
    pub bit_depth_luma_minus8: u8,
    pub bit_depth_chroma_minus8: u8,
    pub num_ref_frames_in_pic_order_cnt_cycle: u8,
    pub offset_for_non_ref_pic: i32,
    pub offset_for_top_to_bottom_field: i32,
    pub offset_for_ref_frame: [i32; 256],
    pub frame_cropping_flag: u8,
    pub frame_crop_left_offset: u32,
    pub frame_crop_right_offset: u32,
    pub frame_crop_top_offset: u32,
    pub frame_crop_bottom_offset: u32,
    pub vui_parameters_present_flag: u8,
    pub vui_fields: u32,
    pub aspect_ratio_idc: u8,
    pub sar_width: u32,
    pub sar_height: u32,
    pub num_units_in_tick: u32,
    pub time_scale: u32,
    pub va_reserved: [u32; 4],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VAEncSequenceParameterBufferH264>() == 1132);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VAEncSequenceParameterBufferH264 {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VAEncPictureParameterBufferH264 {
    pub CurrPic: VAPictureH264,
    pub ReferenceFrames: [VAPictureH264; 16],
    pub coded_buf: VABufferID,
    pub pic_parameter_set_id: u8,
    pub seq_parameter_set_id: u8,
    pub last_picture: u8,
    pub frame_num: u16,
    pub pic_init_qp: u8,
    pub num_ref_idx_l0_active_minus1: u8,
    pub num_ref_idx_l1_active_minus1: u8,
    pub chroma_qp_index_offset: i8,
    pub second_chroma_qp_index_offset: i8,
    pub pic_fields: u32,
    pub va_reserved: [u32; 4],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VAEncPictureParameterBufferH264>() == 648);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VAEncPictureParameterBufferH264 {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VAEncSliceParameterBufferH264 {
    pub macroblock_address: u32,
    pub num_macroblocks: u32,
    pub macroblock_info: VABufferID,
    pub slice_type: u8,
    pub pic_parameter_set_id: u8,
    pub idr_pic_id: u16,
    pub pic_order_cnt_lsb: u16,
    pub delta_pic_order_cnt_bottom: i32,
    pub delta_pic_order_cnt: [i32; 2],
    pub direct_spatial_mv_pred_flag: u8,
    pub num_ref_idx_active_override_flag: u8,
    pub num_ref_idx_l0_active_minus1: u8,
    pub num_ref_idx_l1_active_minus1: u8,
    pub RefPicList0: [VAPictureH264; 32],
    pub RefPicList1: [VAPictureH264; 32],
    pub luma_log2_weight_denom: u8,
    pub chroma_log2_weight_denom: u8,
    pub luma_weight_l0_flag: u8,
    pub luma_weight_l0: [i16; 32],
    pub luma_offset_l0: [i16; 32],
    pub chroma_weight_l0_flag: u8,
    pub chroma_weight_l0: [[i16; 2]; 32],
    pub chroma_offset_l0: [[i16; 2]; 32],
    pub luma_weight_l1_flag: u8,
    pub luma_weight_l1: [i16; 32],
    pub luma_offset_l1: [i16; 32],
    pub chroma_weight_l1_flag: u8,
    pub chroma_weight_l1: [[i16; 2]; 32],
    pub chroma_offset_l1: [[i16; 2]; 32],
    pub cabac_init_idc: u8,
    pub slice_qp_delta: i8,
    pub disable_deblocking_filter_idc: u8,
    pub slice_alpha_c0_offset_div2: i8,
    pub slice_beta_offset_div2: i8,
    pub va_reserved: [u32; 4],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VAEncSliceParameterBufferH264>() == 3140);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VAEncSliceParameterBufferH264 {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VAEncSequenceParameterBufferHEVC {
    pub general_profile_idc: u8,
    pub general_level_idc: u8,
    pub general_tier_flag: u8,
    pub intra_period: u32,
    pub intra_idr_period: u32,
    pub ip_period: u32,
    pub bits_per_second: u32,
    pub pic_width_in_luma_samples: u16,
    pub pic_height_in_luma_samples: u16,
    pub seq_fields: u32,
    pub log2_min_luma_coding_block_size_minus3: u8,
    pub log2_diff_max_min_luma_coding_block_size: u8,
    pub log2_min_transform_block_size_minus2: u8,
    pub log2_diff_max_min_transform_block_size: u8,
    pub max_transform_hierarchy_depth_inter: u8,
    pub max_transform_hierarchy_depth_intra: u8,
    pub pcm_sample_bit_depth_luma_minus1: u32,
    pub pcm_sample_bit_depth_chroma_minus1: u32,
    pub log2_min_pcm_luma_coding_block_size_minus3: u32,
    pub log2_max_pcm_luma_coding_block_size_minus3: u32,
    pub vui_parameters_present_flag: u8,
    pub vui_fields: u32,
    pub aspect_ratio_idc: u8,
    pub sar_width: u32,
    pub sar_height: u32,
    pub vui_num_units_in_tick: u32,
    pub vui_time_scale: u32,
    pub min_spatial_segmentation_idc: u16,
    pub max_bytes_per_pic_denom: u8,
    pub max_bits_per_min_cu_denom: u8,
    pub scc_fields: u32,
    pub va_reserved: [u32; 7],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VAEncSequenceParameterBufferHEVC>() == 116);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VAEncSequenceParameterBufferHEVC {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VAEncPictureParameterBufferHEVC {
    pub decoded_curr_pic: VAPictureHEVC,
    pub reference_frames: [VAPictureHEVC; 15],
    pub coded_buf: VABufferID,
    pub collocated_ref_pic_index: u8,
    pub last_picture: u8,
    pub pic_init_qp: u8,
    pub diff_cu_qp_delta_depth: u8,
    pub pps_cb_qp_offset: i8,
    pub pps_cr_qp_offset: i8,
    pub num_tile_columns_minus1: u8,
    pub num_tile_rows_minus1: u8,
    pub column_width_minus1: [u8; 19],
    pub row_height_minus1: [u8; 21],
    pub log2_parallel_merge_level_minus2: u8,
    pub ctu_max_bitsize_allowed: u8,
    pub num_ref_idx_l0_default_active_minus1: u8,
    pub num_ref_idx_l1_default_active_minus1: u8,
    pub slice_pic_parameter_set_id: u8,
    pub nal_unit_type: u8,
    pub pic_fields: u32,
    pub hierarchical_level_plus1: u8,
    pub va_byte_reserved: u8,
    pub scc_fields: u16,
    pub va_reserved: [u32; 15],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VAEncPictureParameterBufferHEVC>() == 576);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VAEncPictureParameterBufferHEVC {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VAEncSliceParameterBufferHEVC {
    pub slice_segment_address: u32,
    pub num_ctu_in_slice: u32,
    pub slice_type: u8,
    pub slice_pic_parameter_set_id: u8,
    pub num_ref_idx_l0_active_minus1: u8,
    pub num_ref_idx_l1_active_minus1: u8,
    pub ref_pic_list0: [VAPictureHEVC; 15],
    pub ref_pic_list1: [VAPictureHEVC; 15],
    pub luma_log2_weight_denom: u8,
    pub delta_chroma_log2_weight_denom: i8,
    pub delta_luma_weight_l0: [i8; 15],
    pub luma_offset_l0: [i8; 15],
    pub delta_chroma_weight_l0: [[i8; 2]; 15],
    pub chroma_offset_l0: [[i8; 2]; 15],
    pub delta_luma_weight_l1: [i8; 15],
    pub luma_offset_l1: [i8; 15],
    pub delta_chroma_weight_l1: [[i8; 2]; 15],
    pub chroma_offset_l1: [[i8; 2]; 15],
    pub max_num_merge_cand: u8,
    pub slice_qp_delta: i8,
    pub slice_cb_qp_offset: i8,
    pub slice_cr_qp_offset: i8,
    pub slice_beta_offset_div2: i8,
    pub slice_tc_offset_div2: i8,
    pub slice_fields: u32,
    pub pred_weight_table_bit_offset: u32,
    pub pred_weight_table_bit_length: u32,
    pub va_reserved: [u32; 6],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VAEncSliceParameterBufferHEVC>() == 1076);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VAEncSliceParameterBufferHEVC {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VAEncSequenceParameterBufferAV1 {
    pub seq_profile: u8,
    pub seq_level_idx: u8,
    pub seq_tier: u8,
    pub hierarchical_flag: u8,
    pub intra_period: u32,
    pub ip_period: u32,
    pub bits_per_second: u32,
    pub seq_fields: u32,
    pub order_hint_bits_minus_1: u8,
    pub va_reserved: [u32; 16],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VAEncSequenceParameterBufferAV1>() == 88);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VAEncSequenceParameterBufferAV1 {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VAEncSegParamAV1 {
    pub seg_flags: u8,
    pub segment_number: u8,
    pub feature_data: [[i16; 8]; 8],
    pub feature_mask: [u8; 8],
    pub va_reserved: [u32; 4],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VAEncSegParamAV1>() == 156);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VAEncSegParamAV1 {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VAEncWarpedMotionParamsAV1 {
    pub wmtype: VAEncTransformationTypeAV1,
    pub wmmat: [i32; 8],
    pub invalid: u8,
    pub va_reserved: [u32; 4],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VAEncWarpedMotionParamsAV1>() == 56);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VAEncWarpedMotionParamsAV1 {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VAEncPictureParameterBufferAV1 {
    pub frame_width_minus_1: u16,
    pub frame_height_minus_1: u16,
    pub reconstructed_frame: VASurfaceID,
    pub coded_buf: VABufferID,
    pub reference_frames: [VASurfaceID; 8],
    pub ref_frame_idx: [u8; 7],
    pub hierarchical_level_plus1: u8,
    pub primary_ref_frame: u8,
    pub order_hint: u8,
    pub refresh_frame_flags: u8,
    pub reserved8bits1: u8,
    pub ref_frame_ctrl_l0: u32,
    pub ref_frame_ctrl_l1: u32,
    pub picture_flags: u32,
    pub seg_id_block_size: u8,
    pub num_tile_groups_minus1: u8,
    pub temporal_id: u8,
    pub filter_level: [u8; 2],
    pub filter_level_u: u8,
    pub filter_level_v: u8,
    pub loop_filter_flags: u8,
    pub superres_scale_denominator: u8,
    pub interpolation_filter: u8,
    pub ref_deltas: [i8; 8],
    pub mode_deltas: [i8; 2],
    pub base_qindex: u8,
    pub y_dc_delta_q: i8,
    pub u_dc_delta_q: i8,
    pub u_ac_delta_q: i8,
    pub v_dc_delta_q: i8,
    pub v_ac_delta_q: i8,
    pub min_base_qindex: u8,
    pub max_base_qindex: u8,
    pub qmatrix_flags: u16,
    pub reserved16bits1: u16,
    pub mode_control_flags: u32,
    pub segments: VAEncSegParamAV1,
    pub tile_cols: u8,
    pub tile_rows: u8,
    pub reserved16bits2: u16,
    pub width_in_sbs_minus_1: [u16; 63],
    pub height_in_sbs_minus_1: [u16; 63],
    pub context_update_tile_id: u16,
    pub cdef_damping_minus_3: u8,
    pub cdef_bits: u8,
    pub cdef_y_strengths: [u8; 8],
    pub cdef_uv_strengths: [u8; 8],
    pub loop_restoration_flags: u16,
    pub wm: [VAEncWarpedMotionParamsAV1; 7],
    pub bit_offset_qindex: u32,
    pub bit_offset_segmentation: u32,
    pub bit_offset_loopfilter_params: u32,
    pub bit_offset_cdef_params: u32,
    pub size_in_bits_cdef_params: u32,
    pub byte_offset_frame_hdr_obu_size: u32,
    pub size_in_bits_frame_hdr_obu: u32,
    pub tile_group_obu_hdr_info: u8,
    pub number_skip_frames: u8,
    pub reserved16bits3: u16,
    pub skip_frames_reduced_size: i32,
    pub va_reserved: [u32; 16],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VAEncPictureParameterBufferAV1>() == 1032);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VAEncPictureParameterBufferAV1 {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VAEncTileGroupBufferAV1 {
    pub tg_start: u8,
    pub tg_end: u8,
    pub va_reserved: [u32; 4],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<VAEncTileGroupBufferAV1>() == 20);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for VAEncTileGroupBufferAV1 {}

/// Of `seq_fields` in [`VAPictureParameterBufferH264`](super::VAPictureParameterBufferH264).
pub mod picture_parameter_buffer_h264_seq_fields {
    use super::Bits;
    pub const CHROMA_FORMAT_IDC: Bits = Bits::new(0, 2);
    pub const RESIDUAL_COLOUR_TRANSFORM_FLAG: Bits = Bits::new(2, 1);
    pub const GAPS_IN_FRAME_NUM_VALUE_ALLOWED_FLAG: Bits = Bits::new(3, 1);
    pub const FRAME_MBS_ONLY_FLAG: Bits = Bits::new(4, 1);
    pub const MB_ADAPTIVE_FRAME_FIELD_FLAG: Bits = Bits::new(5, 1);
    pub const DIRECT_8X8_INFERENCE_FLAG: Bits = Bits::new(6, 1);
    pub const MINLUMABIPREDSIZE8X8: Bits = Bits::new(7, 1);
    pub const LOG2_MAX_FRAME_NUM_MINUS4: Bits = Bits::new(8, 4);
    pub const PIC_ORDER_CNT_TYPE: Bits = Bits::new(12, 2);
    pub const LOG2_MAX_PIC_ORDER_CNT_LSB_MINUS4: Bits = Bits::new(14, 4);
    pub const DELTA_PIC_ORDER_ALWAYS_ZERO_FLAG: Bits = Bits::new(18, 1);
}

/// Of `pic_fields` in [`VAPictureParameterBufferH264`](super::VAPictureParameterBufferH264).
pub mod picture_parameter_buffer_h264_pic_fields {
    use super::Bits;
    pub const ENTROPY_CODING_MODE_FLAG: Bits = Bits::new(0, 1);
    pub const WEIGHTED_PRED_FLAG: Bits = Bits::new(1, 1);
    pub const WEIGHTED_BIPRED_IDC: Bits = Bits::new(2, 2);
    pub const TRANSFORM_8X8_MODE_FLAG: Bits = Bits::new(4, 1);
    pub const FIELD_PIC_FLAG: Bits = Bits::new(5, 1);
    pub const CONSTRAINED_INTRA_PRED_FLAG: Bits = Bits::new(6, 1);
    pub const PIC_ORDER_PRESENT_FLAG: Bits = Bits::new(7, 1);
    pub const DEBLOCKING_FILTER_CONTROL_PRESENT_FLAG: Bits = Bits::new(8, 1);
    pub const REDUNDANT_PIC_CNT_PRESENT_FLAG: Bits = Bits::new(9, 1);
    pub const REFERENCE_PIC_FLAG: Bits = Bits::new(10, 1);
}

/// Of `pic_fields` in [`VAPictureParameterBufferHEVC`](super::VAPictureParameterBufferHEVC).
pub mod picture_parameter_buffer_hevc_pic_fields {
    use super::Bits;
    pub const CHROMA_FORMAT_IDC: Bits = Bits::new(0, 2);
    pub const SEPARATE_COLOUR_PLANE_FLAG: Bits = Bits::new(2, 1);
    pub const PCM_ENABLED_FLAG: Bits = Bits::new(3, 1);
    pub const SCALING_LIST_ENABLED_FLAG: Bits = Bits::new(4, 1);
    pub const TRANSFORM_SKIP_ENABLED_FLAG: Bits = Bits::new(5, 1);
    pub const AMP_ENABLED_FLAG: Bits = Bits::new(6, 1);
    pub const STRONG_INTRA_SMOOTHING_ENABLED_FLAG: Bits = Bits::new(7, 1);
    pub const SIGN_DATA_HIDING_ENABLED_FLAG: Bits = Bits::new(8, 1);
    pub const CONSTRAINED_INTRA_PRED_FLAG: Bits = Bits::new(9, 1);
    pub const CU_QP_DELTA_ENABLED_FLAG: Bits = Bits::new(10, 1);
    pub const WEIGHTED_PRED_FLAG: Bits = Bits::new(11, 1);
    pub const WEIGHTED_BIPRED_FLAG: Bits = Bits::new(12, 1);
    pub const TRANSQUANT_BYPASS_ENABLED_FLAG: Bits = Bits::new(13, 1);
    pub const TILES_ENABLED_FLAG: Bits = Bits::new(14, 1);
    pub const ENTROPY_CODING_SYNC_ENABLED_FLAG: Bits = Bits::new(15, 1);
    pub const PPS_LOOP_FILTER_ACROSS_SLICES_ENABLED_FLAG: Bits = Bits::new(16, 1);
    pub const LOOP_FILTER_ACROSS_TILES_ENABLED_FLAG: Bits = Bits::new(17, 1);
    pub const PCM_LOOP_FILTER_DISABLED_FLAG: Bits = Bits::new(18, 1);
    pub const NOPICREORDERINGFLAG: Bits = Bits::new(19, 1);
    pub const NOBIPREDFLAG: Bits = Bits::new(20, 1);
}

/// Of `slice_parsing_fields` in [`VAPictureParameterBufferHEVC`](super::VAPictureParameterBufferHEVC).
pub mod picture_parameter_buffer_hevc_slice_parsing_fields {
    use super::Bits;
    pub const LISTS_MODIFICATION_PRESENT_FLAG: Bits = Bits::new(0, 1);
    pub const LONG_TERM_REF_PICS_PRESENT_FLAG: Bits = Bits::new(1, 1);
    pub const SPS_TEMPORAL_MVP_ENABLED_FLAG: Bits = Bits::new(2, 1);
    pub const CABAC_INIT_PRESENT_FLAG: Bits = Bits::new(3, 1);
    pub const OUTPUT_FLAG_PRESENT_FLAG: Bits = Bits::new(4, 1);
    pub const DEPENDENT_SLICE_SEGMENTS_ENABLED_FLAG: Bits = Bits::new(5, 1);
    pub const PPS_SLICE_CHROMA_QP_OFFSETS_PRESENT_FLAG: Bits = Bits::new(6, 1);
    pub const SAMPLE_ADAPTIVE_OFFSET_ENABLED_FLAG: Bits = Bits::new(7, 1);
    pub const DEBLOCKING_FILTER_OVERRIDE_ENABLED_FLAG: Bits = Bits::new(8, 1);
    pub const PPS_DISABLE_DEBLOCKING_FILTER_FLAG: Bits = Bits::new(9, 1);
    pub const SLICE_SEGMENT_HEADER_EXTENSION_PRESENT_FLAG: Bits = Bits::new(10, 1);
    pub const RAPPICFLAG: Bits = Bits::new(11, 1);
    pub const IDRPICFLAG: Bits = Bits::new(12, 1);
    pub const INTRAPICFLAG: Bits = Bits::new(13, 1);
}

/// Of `LongSliceFlags` in [`VASliceParameterBufferHEVC`](super::VASliceParameterBufferHEVC).
pub mod slice_parameter_buffer_hevc_longsliceflags {
    use super::Bits;
    pub const LASTSLICEOFPIC: Bits = Bits::new(0, 1);
    pub const DEPENDENT_SLICE_SEGMENT_FLAG: Bits = Bits::new(1, 1);
    pub const SLICE_TYPE: Bits = Bits::new(2, 2);
    pub const COLOR_PLANE_ID: Bits = Bits::new(4, 2);
    pub const SLICE_SAO_LUMA_FLAG: Bits = Bits::new(6, 1);
    pub const SLICE_SAO_CHROMA_FLAG: Bits = Bits::new(7, 1);
    pub const MVD_L1_ZERO_FLAG: Bits = Bits::new(8, 1);
    pub const CABAC_INIT_FLAG: Bits = Bits::new(9, 1);
    pub const SLICE_TEMPORAL_MVP_ENABLED_FLAG: Bits = Bits::new(10, 1);
    pub const SLICE_DEBLOCKING_FILTER_DISABLED_FLAG: Bits = Bits::new(11, 1);
    pub const COLLOCATED_FROM_L0_FLAG: Bits = Bits::new(12, 1);
    pub const SLICE_LOOP_FILTER_ACROSS_SLICES_ENABLED_FLAG: Bits = Bits::new(13, 1);
}

/// Of `pic_fields` in [`VADecPictureParameterBufferVP9`](super::VADecPictureParameterBufferVP9).
pub mod dec_picture_parameter_buffer_vp9_pic_fields {
    use super::Bits;
    pub const SUBSAMPLING_X: Bits = Bits::new(0, 1);
    pub const SUBSAMPLING_Y: Bits = Bits::new(1, 1);
    pub const FRAME_TYPE: Bits = Bits::new(2, 1);
    pub const SHOW_FRAME: Bits = Bits::new(3, 1);
    pub const ERROR_RESILIENT_MODE: Bits = Bits::new(4, 1);
    pub const INTRA_ONLY: Bits = Bits::new(5, 1);
    pub const ALLOW_HIGH_PRECISION_MV: Bits = Bits::new(6, 1);
    pub const MCOMP_FILTER_TYPE: Bits = Bits::new(7, 3);
    pub const FRAME_PARALLEL_DECODING_MODE: Bits = Bits::new(10, 1);
    pub const RESET_FRAME_CONTEXT: Bits = Bits::new(11, 2);
    pub const REFRESH_FRAME_CONTEXT: Bits = Bits::new(13, 1);
    pub const FRAME_CONTEXT_IDX: Bits = Bits::new(14, 2);
    pub const SEGMENTATION_ENABLED: Bits = Bits::new(16, 1);
    pub const SEGMENTATION_TEMPORAL_UPDATE: Bits = Bits::new(17, 1);
    pub const SEGMENTATION_UPDATE_MAP: Bits = Bits::new(18, 1);
    pub const LAST_REF_FRAME: Bits = Bits::new(19, 3);
    pub const LAST_REF_FRAME_SIGN_BIAS: Bits = Bits::new(22, 1);
    pub const GOLDEN_REF_FRAME: Bits = Bits::new(23, 3);
    pub const GOLDEN_REF_FRAME_SIGN_BIAS: Bits = Bits::new(26, 1);
    pub const ALT_REF_FRAME: Bits = Bits::new(27, 3);
    pub const ALT_REF_FRAME_SIGN_BIAS: Bits = Bits::new(30, 1);
    pub const LOSSLESS_FLAG: Bits = Bits::new(31, 1);
}

/// Of `segment_flags` in [`VASegmentParameterVP9`](super::VASegmentParameterVP9).
pub mod segment_parameter_vp9_segment_flags {
    use super::Bits;
    pub const SEGMENT_REFERENCE_ENABLED: Bits = Bits::new(0, 1);
    pub const SEGMENT_REFERENCE: Bits = Bits::new(1, 2);
    pub const SEGMENT_REFERENCE_SKIPPED: Bits = Bits::new(3, 1);
}

/// Of `seq_info_fields` in [`VADecPictureParameterBufferAV1`](super::VADecPictureParameterBufferAV1).
pub mod dec_picture_parameter_buffer_av1_seq_info_fields {
    use super::Bits;
    pub const STILL_PICTURE: Bits = Bits::new(0, 1);
    pub const USE_128X128_SUPERBLOCK: Bits = Bits::new(1, 1);
    pub const ENABLE_FILTER_INTRA: Bits = Bits::new(2, 1);
    pub const ENABLE_INTRA_EDGE_FILTER: Bits = Bits::new(3, 1);
    pub const ENABLE_INTERINTRA_COMPOUND: Bits = Bits::new(4, 1);
    pub const ENABLE_MASKED_COMPOUND: Bits = Bits::new(5, 1);
    pub const ENABLE_DUAL_FILTER: Bits = Bits::new(6, 1);
    pub const ENABLE_ORDER_HINT: Bits = Bits::new(7, 1);
    pub const ENABLE_JNT_COMP: Bits = Bits::new(8, 1);
    pub const ENABLE_CDEF: Bits = Bits::new(9, 1);
    pub const MONO_CHROME: Bits = Bits::new(10, 1);
    pub const COLOR_RANGE: Bits = Bits::new(11, 1);
    pub const SUBSAMPLING_X: Bits = Bits::new(12, 1);
    pub const SUBSAMPLING_Y: Bits = Bits::new(13, 1);
    pub const CHROMA_SAMPLE_POSITION: Bits = Bits::new(14, 1);
    pub const FILM_GRAIN_PARAMS_PRESENT: Bits = Bits::new(15, 1);
}

/// Of `segment_info_fields` in [`VASegmentationStructAV1`](super::VASegmentationStructAV1).
pub mod segmentation_struct_av1_segment_info_fields {
    use super::Bits;
    pub const ENABLED: Bits = Bits::new(0, 1);
    pub const UPDATE_MAP: Bits = Bits::new(1, 1);
    pub const TEMPORAL_UPDATE: Bits = Bits::new(2, 1);
    pub const UPDATE_DATA: Bits = Bits::new(3, 1);
}

/// Of `film_grain_info_fields` in [`VAFilmGrainStructAV1`](super::VAFilmGrainStructAV1).
pub mod film_grain_struct_av1_film_grain_info_fields {
    use super::Bits;
    pub const APPLY_GRAIN: Bits = Bits::new(0, 1);
    pub const CHROMA_SCALING_FROM_LUMA: Bits = Bits::new(1, 1);
    pub const GRAIN_SCALING_MINUS_8: Bits = Bits::new(2, 2);
    pub const AR_COEFF_LAG: Bits = Bits::new(4, 2);
    pub const AR_COEFF_SHIFT_MINUS_6: Bits = Bits::new(6, 2);
    pub const GRAIN_SCALE_SHIFT: Bits = Bits::new(8, 2);
    pub const OVERLAP_FLAG: Bits = Bits::new(10, 1);
    pub const CLIP_TO_RESTRICTED_RANGE: Bits = Bits::new(11, 1);
}

/// Of `pic_info_fields` in [`VADecPictureParameterBufferAV1`](super::VADecPictureParameterBufferAV1).
pub mod dec_picture_parameter_buffer_av1_pic_info_fields {
    use super::Bits;
    pub const FRAME_TYPE: Bits = Bits::new(0, 2);
    pub const SHOW_FRAME: Bits = Bits::new(2, 1);
    pub const SHOWABLE_FRAME: Bits = Bits::new(3, 1);
    pub const ERROR_RESILIENT_MODE: Bits = Bits::new(4, 1);
    pub const DISABLE_CDF_UPDATE: Bits = Bits::new(5, 1);
    pub const ALLOW_SCREEN_CONTENT_TOOLS: Bits = Bits::new(6, 1);
    pub const FORCE_INTEGER_MV: Bits = Bits::new(7, 1);
    pub const ALLOW_INTRABC: Bits = Bits::new(8, 1);
    pub const USE_SUPERRES: Bits = Bits::new(9, 1);
    pub const ALLOW_HIGH_PRECISION_MV: Bits = Bits::new(10, 1);
    pub const IS_MOTION_MODE_SWITCHABLE: Bits = Bits::new(11, 1);
    pub const USE_REF_FRAME_MVS: Bits = Bits::new(12, 1);
    pub const DISABLE_FRAME_END_UPDATE_CDF: Bits = Bits::new(13, 1);
    pub const UNIFORM_TILE_SPACING_FLAG: Bits = Bits::new(14, 1);
    pub const ALLOW_WARPED_MOTION: Bits = Bits::new(15, 1);
    pub const LARGE_SCALE_TILE: Bits = Bits::new(16, 1);
}

/// Of `loop_filter_info_fields` in [`VADecPictureParameterBufferAV1`](super::VADecPictureParameterBufferAV1).
pub mod dec_picture_parameter_buffer_av1_loop_filter_info_fields {
    use super::Bits;
    pub const SHARPNESS_LEVEL: Bits = Bits::new(0, 3);
    pub const MODE_REF_DELTA_ENABLED: Bits = Bits::new(3, 1);
    pub const MODE_REF_DELTA_UPDATE: Bits = Bits::new(4, 1);
}

/// Of `qmatrix_fields` in [`VADecPictureParameterBufferAV1`](super::VADecPictureParameterBufferAV1).
pub mod dec_picture_parameter_buffer_av1_qmatrix_fields {
    use super::Bits;
    pub const USING_QMATRIX: Bits = Bits::new(0, 1);
    pub const QM_Y: Bits = Bits::new(1, 4);
    pub const QM_U: Bits = Bits::new(5, 4);
    pub const QM_V: Bits = Bits::new(9, 4);
}

/// Of `mode_control_fields` in [`VADecPictureParameterBufferAV1`](super::VADecPictureParameterBufferAV1).
pub mod dec_picture_parameter_buffer_av1_mode_control_fields {
    use super::Bits;
    pub const DELTA_Q_PRESENT_FLAG: Bits = Bits::new(0, 1);
    pub const LOG2_DELTA_Q_RES: Bits = Bits::new(1, 2);
    pub const DELTA_LF_PRESENT_FLAG: Bits = Bits::new(3, 1);
    pub const LOG2_DELTA_LF_RES: Bits = Bits::new(4, 2);
    pub const DELTA_LF_MULTI: Bits = Bits::new(6, 1);
    pub const TX_MODE: Bits = Bits::new(7, 2);
    pub const REFERENCE_SELECT: Bits = Bits::new(9, 1);
    pub const REDUCED_TX_SET_USED: Bits = Bits::new(10, 1);
    pub const SKIP_MODE_PRESENT: Bits = Bits::new(11, 1);
}

/// Of `loop_restoration_fields` in [`VADecPictureParameterBufferAV1`](super::VADecPictureParameterBufferAV1).
pub mod dec_picture_parameter_buffer_av1_loop_restoration_fields {
    use super::Bits;
    pub const YFRAME_RESTORATION_TYPE: Bits = Bits::new(0, 2);
    pub const CBFRAME_RESTORATION_TYPE: Bits = Bits::new(2, 2);
    pub const CRFRAME_RESTORATION_TYPE: Bits = Bits::new(4, 2);
    pub const LR_UNIT_SHIFT: Bits = Bits::new(6, 2);
    pub const LR_UV_SHIFT: Bits = Bits::new(8, 1);
}

/// Of `seq_fields` in [`VAEncSequenceParameterBufferH264`](super::VAEncSequenceParameterBufferH264).
pub mod enc_sequence_parameter_buffer_h264_seq_fields {
    use super::Bits;
    pub const CHROMA_FORMAT_IDC: Bits = Bits::new(0, 2);
    pub const FRAME_MBS_ONLY_FLAG: Bits = Bits::new(2, 1);
    pub const MB_ADAPTIVE_FRAME_FIELD_FLAG: Bits = Bits::new(3, 1);
    pub const SEQ_SCALING_MATRIX_PRESENT_FLAG: Bits = Bits::new(4, 1);
    pub const DIRECT_8X8_INFERENCE_FLAG: Bits = Bits::new(5, 1);
    pub const LOG2_MAX_FRAME_NUM_MINUS4: Bits = Bits::new(6, 4);
    pub const PIC_ORDER_CNT_TYPE: Bits = Bits::new(10, 2);
    pub const LOG2_MAX_PIC_ORDER_CNT_LSB_MINUS4: Bits = Bits::new(12, 4);
    pub const DELTA_PIC_ORDER_ALWAYS_ZERO_FLAG: Bits = Bits::new(16, 1);
}

/// Of `vui_fields` in [`VAEncSequenceParameterBufferH264`](super::VAEncSequenceParameterBufferH264).
pub mod enc_sequence_parameter_buffer_h264_vui_fields {
    use super::Bits;
    pub const ASPECT_RATIO_INFO_PRESENT_FLAG: Bits = Bits::new(0, 1);
    pub const TIMING_INFO_PRESENT_FLAG: Bits = Bits::new(1, 1);
    pub const BITSTREAM_RESTRICTION_FLAG: Bits = Bits::new(2, 1);
    pub const LOG2_MAX_MV_LENGTH_HORIZONTAL: Bits = Bits::new(3, 5);
    pub const LOG2_MAX_MV_LENGTH_VERTICAL: Bits = Bits::new(8, 5);
    pub const FIXED_FRAME_RATE_FLAG: Bits = Bits::new(13, 1);
    pub const LOW_DELAY_HRD_FLAG: Bits = Bits::new(14, 1);
    pub const MOTION_VECTORS_OVER_PIC_BOUNDARIES_FLAG: Bits = Bits::new(15, 1);
}

/// Of `pic_fields` in [`VAEncPictureParameterBufferH264`](super::VAEncPictureParameterBufferH264).
pub mod enc_picture_parameter_buffer_h264_pic_fields {
    use super::Bits;
    pub const IDR_PIC_FLAG: Bits = Bits::new(0, 1);
    pub const REFERENCE_PIC_FLAG: Bits = Bits::new(1, 2);
    pub const ENTROPY_CODING_MODE_FLAG: Bits = Bits::new(3, 1);
    pub const WEIGHTED_PRED_FLAG: Bits = Bits::new(4, 1);
    pub const WEIGHTED_BIPRED_IDC: Bits = Bits::new(5, 2);
    pub const CONSTRAINED_INTRA_PRED_FLAG: Bits = Bits::new(7, 1);
    pub const TRANSFORM_8X8_MODE_FLAG: Bits = Bits::new(8, 1);
    pub const DEBLOCKING_FILTER_CONTROL_PRESENT_FLAG: Bits = Bits::new(9, 1);
    pub const REDUNDANT_PIC_CNT_PRESENT_FLAG: Bits = Bits::new(10, 1);
    pub const PIC_ORDER_PRESENT_FLAG: Bits = Bits::new(11, 1);
    pub const PIC_SCALING_MATRIX_PRESENT_FLAG: Bits = Bits::new(12, 1);
}

/// Of `seq_fields` in [`VAEncSequenceParameterBufferHEVC`](super::VAEncSequenceParameterBufferHEVC).
pub mod enc_sequence_parameter_buffer_hevc_seq_fields {
    use super::Bits;
    pub const CHROMA_FORMAT_IDC: Bits = Bits::new(0, 2);
    pub const SEPARATE_COLOUR_PLANE_FLAG: Bits = Bits::new(2, 1);
    pub const BIT_DEPTH_LUMA_MINUS8: Bits = Bits::new(3, 3);
    pub const BIT_DEPTH_CHROMA_MINUS8: Bits = Bits::new(6, 3);
    pub const SCALING_LIST_ENABLED_FLAG: Bits = Bits::new(9, 1);
    pub const STRONG_INTRA_SMOOTHING_ENABLED_FLAG: Bits = Bits::new(10, 1);
    pub const AMP_ENABLED_FLAG: Bits = Bits::new(11, 1);
    pub const SAMPLE_ADAPTIVE_OFFSET_ENABLED_FLAG: Bits = Bits::new(12, 1);
    pub const PCM_ENABLED_FLAG: Bits = Bits::new(13, 1);
    pub const PCM_LOOP_FILTER_DISABLED_FLAG: Bits = Bits::new(14, 1);
    pub const SPS_TEMPORAL_MVP_ENABLED_FLAG: Bits = Bits::new(15, 1);
    pub const LOW_DELAY_SEQ: Bits = Bits::new(16, 1);
    pub const HIERACHICAL_FLAG: Bits = Bits::new(17, 1);
}

/// Of `vui_fields` in [`VAEncSequenceParameterBufferHEVC`](super::VAEncSequenceParameterBufferHEVC).
pub mod enc_sequence_parameter_buffer_hevc_vui_fields {
    use super::Bits;
    pub const ASPECT_RATIO_INFO_PRESENT_FLAG: Bits = Bits::new(0, 1);
    pub const NEUTRAL_CHROMA_INDICATION_FLAG: Bits = Bits::new(1, 1);
    pub const FIELD_SEQ_FLAG: Bits = Bits::new(2, 1);
    pub const VUI_TIMING_INFO_PRESENT_FLAG: Bits = Bits::new(3, 1);
    pub const BITSTREAM_RESTRICTION_FLAG: Bits = Bits::new(4, 1);
    pub const TILES_FIXED_STRUCTURE_FLAG: Bits = Bits::new(5, 1);
    pub const MOTION_VECTORS_OVER_PIC_BOUNDARIES_FLAG: Bits = Bits::new(6, 1);
    pub const RESTRICTED_REF_PIC_LISTS_FLAG: Bits = Bits::new(7, 1);
    pub const LOG2_MAX_MV_LENGTH_HORIZONTAL: Bits = Bits::new(8, 5);
    pub const LOG2_MAX_MV_LENGTH_VERTICAL: Bits = Bits::new(13, 5);
}

/// Of `scc_fields` in [`VAEncSequenceParameterBufferHEVC`](super::VAEncSequenceParameterBufferHEVC).
pub mod enc_sequence_parameter_buffer_hevc_scc_fields {
    use super::Bits;
    pub const PALETTE_MODE_ENABLED_FLAG: Bits = Bits::new(0, 1);
}

/// Of `pic_fields` in [`VAEncPictureParameterBufferHEVC`](super::VAEncPictureParameterBufferHEVC).
pub mod enc_picture_parameter_buffer_hevc_pic_fields {
    use super::Bits;
    pub const IDR_PIC_FLAG: Bits = Bits::new(0, 1);
    pub const CODING_TYPE: Bits = Bits::new(1, 3);
    pub const REFERENCE_PIC_FLAG: Bits = Bits::new(4, 1);
    pub const DEPENDENT_SLICE_SEGMENTS_ENABLED_FLAG: Bits = Bits::new(5, 1);
    pub const SIGN_DATA_HIDING_ENABLED_FLAG: Bits = Bits::new(6, 1);
    pub const CONSTRAINED_INTRA_PRED_FLAG: Bits = Bits::new(7, 1);
    pub const TRANSFORM_SKIP_ENABLED_FLAG: Bits = Bits::new(8, 1);
    pub const CU_QP_DELTA_ENABLED_FLAG: Bits = Bits::new(9, 1);
    pub const WEIGHTED_PRED_FLAG: Bits = Bits::new(10, 1);
    pub const WEIGHTED_BIPRED_FLAG: Bits = Bits::new(11, 1);
    pub const TRANSQUANT_BYPASS_ENABLED_FLAG: Bits = Bits::new(12, 1);
    pub const TILES_ENABLED_FLAG: Bits = Bits::new(13, 1);
    pub const ENTROPY_CODING_SYNC_ENABLED_FLAG: Bits = Bits::new(14, 1);
    pub const LOOP_FILTER_ACROSS_TILES_ENABLED_FLAG: Bits = Bits::new(15, 1);
    pub const PPS_LOOP_FILTER_ACROSS_SLICES_ENABLED_FLAG: Bits = Bits::new(16, 1);
    pub const SCALING_LIST_DATA_PRESENT_FLAG: Bits = Bits::new(17, 1);
    pub const SCREEN_CONTENT_FLAG: Bits = Bits::new(18, 1);
    pub const ENABLE_GPU_WEIGHTED_PREDICTION: Bits = Bits::new(19, 1);
    pub const NO_OUTPUT_OF_PRIOR_PICS_FLAG: Bits = Bits::new(20, 1);
}

/// Of `scc_fields` in [`VAEncPictureParameterBufferHEVC`](super::VAEncPictureParameterBufferHEVC).
pub mod enc_picture_parameter_buffer_hevc_scc_fields {
    use super::Bits;
    pub const PPS_CURR_PIC_REF_ENABLED_FLAG: Bits = Bits::new(0, 1);
}

/// Of `slice_fields` in [`VAEncSliceParameterBufferHEVC`](super::VAEncSliceParameterBufferHEVC).
pub mod enc_slice_parameter_buffer_hevc_slice_fields {
    use super::Bits;
    pub const LAST_SLICE_OF_PIC_FLAG: Bits = Bits::new(0, 1);
    pub const DEPENDENT_SLICE_SEGMENT_FLAG: Bits = Bits::new(1, 1);
    pub const COLOUR_PLANE_ID: Bits = Bits::new(2, 2);
    pub const SLICE_TEMPORAL_MVP_ENABLED_FLAG: Bits = Bits::new(4, 1);
    pub const SLICE_SAO_LUMA_FLAG: Bits = Bits::new(5, 1);
    pub const SLICE_SAO_CHROMA_FLAG: Bits = Bits::new(6, 1);
    pub const NUM_REF_IDX_ACTIVE_OVERRIDE_FLAG: Bits = Bits::new(7, 1);
    pub const MVD_L1_ZERO_FLAG: Bits = Bits::new(8, 1);
    pub const CABAC_INIT_FLAG: Bits = Bits::new(9, 1);
    pub const SLICE_DEBLOCKING_FILTER_DISABLED_FLAG: Bits = Bits::new(10, 2);
    pub const SLICE_LOOP_FILTER_ACROSS_SLICES_ENABLED_FLAG: Bits = Bits::new(12, 1);
    pub const COLLOCATED_FROM_L0_FLAG: Bits = Bits::new(13, 1);
}

/// Of `seq_fields` in [`VAEncSequenceParameterBufferAV1`](super::VAEncSequenceParameterBufferAV1).
pub mod enc_sequence_parameter_buffer_av1_seq_fields {
    use super::Bits;
    pub const STILL_PICTURE: Bits = Bits::new(0, 1);
    pub const USE_128X128_SUPERBLOCK: Bits = Bits::new(1, 1);
    pub const ENABLE_FILTER_INTRA: Bits = Bits::new(2, 1);
    pub const ENABLE_INTRA_EDGE_FILTER: Bits = Bits::new(3, 1);
    pub const ENABLE_INTERINTRA_COMPOUND: Bits = Bits::new(4, 1);
    pub const ENABLE_MASKED_COMPOUND: Bits = Bits::new(5, 1);
    pub const ENABLE_WARPED_MOTION: Bits = Bits::new(6, 1);
    pub const ENABLE_DUAL_FILTER: Bits = Bits::new(7, 1);
    pub const ENABLE_ORDER_HINT: Bits = Bits::new(8, 1);
    pub const ENABLE_JNT_COMP: Bits = Bits::new(9, 1);
    pub const ENABLE_REF_FRAME_MVS: Bits = Bits::new(10, 1);
    pub const ENABLE_SUPERRES: Bits = Bits::new(11, 1);
    pub const ENABLE_CDEF: Bits = Bits::new(12, 1);
    pub const ENABLE_RESTORATION: Bits = Bits::new(13, 1);
    pub const BIT_DEPTH_MINUS8: Bits = Bits::new(14, 3);
    pub const SUBSAMPLING_X: Bits = Bits::new(17, 1);
    pub const SUBSAMPLING_Y: Bits = Bits::new(18, 1);
    pub const MONO_CHROME: Bits = Bits::new(19, 1);
}

/// Of `ref_frame_ctrl_l0` in [`VAEncPictureParameterBufferAV1`](super::VAEncPictureParameterBufferAV1).
pub mod enc_picture_parameter_buffer_av1_ref_frame_ctrl_l0 {
    use super::Bits;
    pub const SEARCH_IDX0: Bits = Bits::new(0, 3);
    pub const SEARCH_IDX1: Bits = Bits::new(3, 3);
    pub const SEARCH_IDX2: Bits = Bits::new(6, 3);
    pub const SEARCH_IDX3: Bits = Bits::new(9, 3);
    pub const SEARCH_IDX4: Bits = Bits::new(12, 3);
    pub const SEARCH_IDX5: Bits = Bits::new(15, 3);
    pub const SEARCH_IDX6: Bits = Bits::new(18, 3);
}

/// Of `ref_frame_ctrl_l1` in [`VAEncPictureParameterBufferAV1`](super::VAEncPictureParameterBufferAV1).
pub mod enc_picture_parameter_buffer_av1_ref_frame_ctrl_l1 {
    use super::Bits;
    pub const SEARCH_IDX0: Bits = Bits::new(0, 3);
    pub const SEARCH_IDX1: Bits = Bits::new(3, 3);
    pub const SEARCH_IDX2: Bits = Bits::new(6, 3);
    pub const SEARCH_IDX3: Bits = Bits::new(9, 3);
    pub const SEARCH_IDX4: Bits = Bits::new(12, 3);
    pub const SEARCH_IDX5: Bits = Bits::new(15, 3);
    pub const SEARCH_IDX6: Bits = Bits::new(18, 3);
}

/// Of `picture_flags` in [`VAEncPictureParameterBufferAV1`](super::VAEncPictureParameterBufferAV1).
pub mod enc_picture_parameter_buffer_av1_picture_flags {
    use super::Bits;
    pub const FRAME_TYPE: Bits = Bits::new(0, 2);
    pub const ERROR_RESILIENT_MODE: Bits = Bits::new(2, 1);
    pub const DISABLE_CDF_UPDATE: Bits = Bits::new(3, 1);
    pub const USE_SUPERRES: Bits = Bits::new(4, 1);
    pub const ALLOW_HIGH_PRECISION_MV: Bits = Bits::new(5, 1);
    pub const USE_REF_FRAME_MVS: Bits = Bits::new(6, 1);
    pub const DISABLE_FRAME_END_UPDATE_CDF: Bits = Bits::new(7, 1);
    pub const REDUCED_TX_SET: Bits = Bits::new(8, 1);
    pub const ENABLE_FRAME_OBU: Bits = Bits::new(9, 1);
    pub const LONG_TERM_REFERENCE: Bits = Bits::new(10, 1);
    pub const DISABLE_FRAME_RECON: Bits = Bits::new(11, 1);
    pub const ALLOW_INTRABC: Bits = Bits::new(12, 1);
    pub const PALETTE_MODE_ENABLE: Bits = Bits::new(13, 1);
    pub const ALLOW_SCREEN_CONTENT_TOOLS: Bits = Bits::new(14, 1);
    pub const FORCE_INTEGER_MV: Bits = Bits::new(15, 1);
}

/// Of `loop_filter_flags` in [`VAEncPictureParameterBufferAV1`](super::VAEncPictureParameterBufferAV1).
pub mod enc_picture_parameter_buffer_av1_loop_filter_flags {
    use super::Bits;
    pub const SHARPNESS_LEVEL: Bits = Bits::new(0, 3);
    pub const MODE_REF_DELTA_ENABLED: Bits = Bits::new(3, 1);
    pub const MODE_REF_DELTA_UPDATE: Bits = Bits::new(4, 1);
}

/// Of `qmatrix_flags` in [`VAEncPictureParameterBufferAV1`](super::VAEncPictureParameterBufferAV1).
pub mod enc_picture_parameter_buffer_av1_qmatrix_flags {
    use super::Bits;
    pub const USING_QMATRIX: Bits = Bits::new(0, 1);
    pub const QM_Y: Bits = Bits::new(1, 4);
    pub const QM_U: Bits = Bits::new(5, 4);
    pub const QM_V: Bits = Bits::new(9, 4);
}

/// Of `mode_control_flags` in [`VAEncPictureParameterBufferAV1`](super::VAEncPictureParameterBufferAV1).
pub mod enc_picture_parameter_buffer_av1_mode_control_flags {
    use super::Bits;
    pub const DELTA_Q_PRESENT: Bits = Bits::new(0, 1);
    pub const DELTA_Q_RES: Bits = Bits::new(1, 2);
    pub const DELTA_LF_PRESENT: Bits = Bits::new(3, 1);
    pub const DELTA_LF_RES: Bits = Bits::new(4, 2);
    pub const DELTA_LF_MULTI: Bits = Bits::new(6, 1);
    pub const TX_MODE: Bits = Bits::new(7, 2);
    pub const REFERENCE_MODE: Bits = Bits::new(9, 2);
    pub const SKIP_MODE_PRESENT: Bits = Bits::new(11, 1);
}

/// Of `seg_flags` in [`VAEncSegParamAV1`](super::VAEncSegParamAV1).
pub mod enc_seg_param_av1_seg_flags {
    use super::Bits;
    pub const SEGMENTATION_ENABLED: Bits = Bits::new(0, 1);
    pub const SEGMENTATION_UPDATE_MAP: Bits = Bits::new(1, 1);
    pub const SEGMENTATION_TEMPORAL_UPDATE: Bits = Bits::new(2, 1);
}

/// Of `loop_restoration_flags` in [`VAEncPictureParameterBufferAV1`](super::VAEncPictureParameterBufferAV1).
pub mod enc_picture_parameter_buffer_av1_loop_restoration_flags {
    use super::Bits;
    pub const YFRAME_RESTORATION_TYPE: Bits = Bits::new(0, 2);
    pub const CBFRAME_RESTORATION_TYPE: Bits = Bits::new(2, 2);
    pub const CRFRAME_RESTORATION_TYPE: Bits = Bits::new(4, 2);
    pub const LR_UNIT_SHIFT: Bits = Bits::new(6, 2);
    pub const LR_UV_SHIFT: Bits = Bits::new(8, 1);
}

/// Of `tile_group_obu_hdr_info` in [`VAEncPictureParameterBufferAV1`](super::VAEncPictureParameterBufferAV1).
pub mod enc_picture_parameter_buffer_av1_tile_group_obu_hdr_info {
    use super::Bits;
    pub const OBU_EXTENSION_FLAG: Bits = Bits::new(0, 1);
    pub const OBU_HAS_SIZE_FIELD: Bits = Bits::new(1, 1);
    pub const TEMPORAL_ID: Bits = Bits::new(2, 3);
    pub const SPATIAL_ID: Bits = Bits::new(5, 2);
}
