//! Structures and constants of the Video Codec SDK 13.0 of NVIDIA as in nv-codec-headers n13.0.19.0
//! (<https://github.com/FFmpeg/nv-codec-headers>), whose headers are under the MIT licence of NVIDIA, see
//! `LICENSE_THIRD_PARTY`. Written by `scripts/extract_bindings.py`, do not edit.

use std::ffi::{c_ulong, c_void};

use super::{Bits, Plain};

pub type CUdeviceptr = u64;
pub type CUmemorytype = u32;
pub type CUmemorytype_enum = u32;
pub type NV_ENC_AV1_PART_SIZE = u32;
pub type NV_ENC_BFRAME_REF_MODE = u32;
pub type NV_ENC_BIT_DEPTH = u32;
pub type NV_ENC_BUFFER_FORMAT = u32;
pub type NV_ENC_CAPS = u32;
pub type NV_ENC_DEVICE_TYPE = u32;
pub type NV_ENC_H264_ADAPTIVE_TRANSFORM_MODE = u32;
pub type NV_ENC_H264_BDIRECT_MODE = u32;
pub type NV_ENC_H264_ENTROPY_CODING_MODE = u32;
pub type NV_ENC_H264_FMO_MODE = u32;
pub type NV_ENC_HEVC_CUSIZE = u32;
pub type NV_ENC_LOOKAHEAD_LEVEL = u32;
pub type NV_ENC_MEMORY_HEAP = u32;
pub type NV_ENC_MULTI_PASS = u32;
pub type NV_ENC_MV_PRECISION = u32;
pub type NV_ENC_NUM_REF_FRAMES = u32;
pub type NV_ENC_OUTPUT_STATS_LEVEL = u32;
pub type NV_ENC_PARAMS_FRAME_FIELD_MODE = u32;
pub type NV_ENC_PARAMS_RC_MODE = u32;
pub type NV_ENC_PIC_STRUCT = u32;
pub type NV_ENC_PIC_TYPE = u32;
pub type NV_ENC_QP_MAP_MODE = u32;
pub type NV_ENC_STEREO_PACKING_MODE = u32;
pub type NV_ENC_TEMPORAL_FILTER_LEVEL = u32;
pub type NV_ENC_TUNING_INFO = u32;
pub type NV_ENC_VUI_COLOR_PRIMARIES = u32;
pub type NV_ENC_VUI_MATRIX_COEFFS = u32;
pub type NV_ENC_VUI_TRANSFER_CHARACTERISTIC = u32;
pub type NV_ENC_VUI_VIDEO_FORMAT = u32;
pub type _NVENCSTATUS = u32;
pub type _NV_ENC_BUFFER_FORMAT = u32;
pub type _NV_ENC_CAPS = u32;
pub type _NV_ENC_DEVICE_TYPE = u32;
pub type _NV_ENC_H264_ENTROPY_CODING_MODE = u32;
pub type _NV_ENC_MULTI_PASS = u32;
pub type _NV_ENC_PARAMS_FRAME_FIELD_MODE = u32;
pub type _NV_ENC_PARAMS_RC_MODE = u32;
pub type _NV_ENC_PIC_FLAGS = u32;
pub type _NV_ENC_PIC_STRUCT = u32;
pub type _NV_ENC_SPLIT_ENCODE_MODE = u32;
pub type _NV_ENC_TEMPORAL_FILTER_LEVEL = u32;
pub type _NV_ENC_VUI_VIDEO_FORMAT = u32;
pub type cudaError_enum = u32;
pub type cudaVideoChromaFormat = u32;
pub type cudaVideoChromaFormat_enum = u32;
pub type cudaVideoCodec = u32;
pub type cudaVideoCodec_enum = u32;
pub type cudaVideoCreateFlags_enum = u32;
pub type cudaVideoDeinterlaceMode = u32;
pub type cudaVideoDeinterlaceMode_enum = u32;
pub type cudaVideoSurfaceFormat = u32;
pub type cudaVideoSurfaceFormat_enum = u32;
pub type cuvidDecodeStatus = u32;
pub type cuvidDecodeStatus_enum = u32;
pub type tcu_ulong = c_ulong;

pub const CUDA_SUCCESS: cudaError_enum = 0;
pub const CU_MEMORYTYPE_HOST: CUmemorytype_enum = 1;
pub const CU_MEMORYTYPE_DEVICE: CUmemorytype_enum = 2;
pub const cudaVideoCodec_H264: cudaVideoCodec_enum = 4;
pub const cudaVideoCodec_HEVC: cudaVideoCodec_enum = 8;
pub const cudaVideoCodec_VP9: cudaVideoCodec_enum = 10;
pub const cudaVideoChromaFormat_420: cudaVideoChromaFormat_enum = 1;
pub const cudaVideoSurfaceFormat_NV12: cudaVideoSurfaceFormat_enum = 0;
pub const cudaVideoSurfaceFormat_P016: cudaVideoSurfaceFormat_enum = 1;
pub const cudaVideoCreate_PreferCUVID: cudaVideoCreateFlags_enum = 4;
pub const cudaVideoDeinterlaceMode_Weave: cudaVideoDeinterlaceMode_enum = 0;
pub const cuvidDecodeStatus_Error: cuvidDecodeStatus_enum = 8;
pub const cuvidDecodeStatus_Error_Concealed: cuvidDecodeStatus_enum = 9;
pub const NVENCAPI_MAJOR_VERSION: u32 = 13;
pub const NVENCAPI_MINOR_VERSION: u32 = 0;
pub const NVENC_INFINITE_GOPLENGTH: u32 = 4294967295;
pub const NV_ENC_SUCCESS: _NVENCSTATUS = 0;
pub const NV_ENC_CAPS_WIDTH_MIN: _NV_ENC_CAPS = 45;
pub const NV_ENC_CAPS_WIDTH_MAX: _NV_ENC_CAPS = 16;
pub const NV_ENC_CAPS_HEIGHT_MIN: _NV_ENC_CAPS = 46;
pub const NV_ENC_CAPS_HEIGHT_MAX: _NV_ENC_CAPS = 17;
pub const NV_ENC_CAPS_SUPPORT_10BIT_ENCODE: _NV_ENC_CAPS = 39;
pub const NV_ENC_DEVICE_TYPE_CUDA: _NV_ENC_DEVICE_TYPE = 1;
pub const NV_ENC_TUNING_INFO_HIGH_QUALITY: NV_ENC_TUNING_INFO = 1;
pub const NV_ENC_PARAMS_RC_CONSTQP: _NV_ENC_PARAMS_RC_MODE = 0;
pub const NV_ENC_MULTI_PASS_DISABLED: _NV_ENC_MULTI_PASS = 0;
pub const NV_ENC_PARAMS_FRAME_FIELD_MODE_FRAME: _NV_ENC_PARAMS_FRAME_FIELD_MODE = 1;
pub const NV_ENC_SPLIT_DISABLE_MODE: _NV_ENC_SPLIT_ENCODE_MODE = 15;
pub const NV_ENC_BUFFER_FORMAT_NV12: _NV_ENC_BUFFER_FORMAT = 1;
pub const NV_ENC_BUFFER_FORMAT_YUV420_10BIT: _NV_ENC_BUFFER_FORMAT = 65536;
pub const NV_ENC_PIC_STRUCT_FRAME: _NV_ENC_PIC_STRUCT = 1;
pub const NV_ENC_PIC_FLAG_FORCEIDR: _NV_ENC_PIC_FLAGS = 2;
pub const NV_ENC_VUI_VIDEO_FORMAT_UNSPECIFIED: _NV_ENC_VUI_VIDEO_FORMAT = 5;
pub const NV_ENC_TEMPORAL_FILTER_LEVEL_0: _NV_ENC_TEMPORAL_FILTER_LEVEL = 0;
pub const NV_ENC_H264_ENTROPY_CODING_MODE_CAVLC: _NV_ENC_H264_ENTROPY_CODING_MODE = 2;
pub const NV_ENC_PIC_FLAG_EOS: _NV_ENC_PIC_FLAGS = 8;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CUDA_MEMCPY2D {
    pub srcXInBytes: usize,
    pub srcY: usize,
    pub srcMemoryType: CUmemorytype,
    pub srcHost: *const c_void,
    pub srcDevice: CUdeviceptr,
    pub srcArray: *mut c_void,
    pub srcPitch: usize,
    pub dstXInBytes: usize,
    pub dstY: usize,
    pub dstMemoryType: CUmemorytype,
    pub dstHost: *mut c_void,
    pub dstDevice: CUdeviceptr,
    pub dstArray: *mut c_void,
    pub dstPitch: usize,
    pub WidthInBytes: usize,
    pub Height: usize,
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<CUDA_MEMCPY2D>() == 128);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for CUDA_MEMCPY2D {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CUVIDDECODECAPS {
    pub eCodecType: cudaVideoCodec,
    pub eChromaFormat: cudaVideoChromaFormat,
    pub nBitDepthMinus8: u32,
    pub reserved1: [u32; 3],
    pub bIsSupported: u8,
    pub nNumNVDECs: u8,
    pub nOutputFormatMask: u16,
    pub nMaxWidth: u32,
    pub nMaxHeight: u32,
    pub nMaxMBCount: u32,
    pub nMinWidth: u16,
    pub nMinHeight: u16,
    pub bIsHistogramSupported: u8,
    pub nCounterBitDepth: u8,
    pub nMaxHistogramBins: u16,
    pub reserved3: [u32; 10],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<CUVIDDECODECAPS>() == 88);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for CUVIDDECODECAPS {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CUVIDRECT {
    pub left: i16,
    pub top: i16,
    pub right: i16,
    pub bottom: i16,
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<CUVIDRECT>() == 8);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for CUVIDRECT {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CUVIDTARGETRECT {
    pub left: i16,
    pub top: i16,
    pub right: i16,
    pub bottom: i16,
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<CUVIDTARGETRECT>() == 8);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for CUVIDTARGETRECT {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CUVIDDECODECREATEINFO {
    pub ulWidth: tcu_ulong,
    pub ulHeight: tcu_ulong,
    pub ulNumDecodeSurfaces: tcu_ulong,
    pub CodecType: cudaVideoCodec,
    pub ChromaFormat: cudaVideoChromaFormat,
    pub ulCreationFlags: tcu_ulong,
    pub bitDepthMinus8: tcu_ulong,
    pub ulIntraDecodeOnly: tcu_ulong,
    pub ulMaxWidth: tcu_ulong,
    pub ulMaxHeight: tcu_ulong,
    pub Reserved1: tcu_ulong,
    pub display_area: CUVIDRECT,
    pub OutputFormat: cudaVideoSurfaceFormat,
    pub DeinterlaceMode: cudaVideoDeinterlaceMode,
    pub ulTargetWidth: tcu_ulong,
    pub ulTargetHeight: tcu_ulong,
    pub ulNumOutputSurfaces: tcu_ulong,
    pub vidLock: *mut c_void,
    pub target_rect: CUVIDTARGETRECT,
    pub enableHistogram: tcu_ulong,
    pub Reserved2: [tcu_ulong; 4],
}
#[cfg(all(target_pointer_width = "64", not(windows)))]
const _: () = assert!(size_of::<CUVIDDECODECREATEINFO>() == 176);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for CUVIDDECODECREATEINFO {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CUVIDH264DPBENTRY {
    pub PicIdx: i32,
    pub FrameIdx: i32,
    pub is_long_term: i32,
    pub not_existing: i32,
    pub used_for_reference: i32,
    pub FieldOrderCnt: [i32; 2],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<CUVIDH264DPBENTRY>() == 28);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for CUVIDH264DPBENTRY {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CUVIDH264PICPARAMS {
    pub log2_max_frame_num_minus4: i32,
    pub pic_order_cnt_type: i32,
    pub log2_max_pic_order_cnt_lsb_minus4: i32,
    pub delta_pic_order_always_zero_flag: i32,
    pub frame_mbs_only_flag: i32,
    pub direct_8x8_inference_flag: i32,
    pub num_ref_frames: i32,
    pub residual_colour_transform_flag: u8,
    pub bit_depth_luma_minus8: u8,
    pub bit_depth_chroma_minus8: u8,
    pub qpprime_y_zero_transform_bypass_flag: u8,
    pub entropy_coding_mode_flag: i32,
    pub pic_order_present_flag: i32,
    pub num_ref_idx_l0_active_minus1: i32,
    pub num_ref_idx_l1_active_minus1: i32,
    pub weighted_pred_flag: i32,
    pub weighted_bipred_idc: i32,
    pub pic_init_qp_minus26: i32,
    pub deblocking_filter_control_present_flag: i32,
    pub redundant_pic_cnt_present_flag: i32,
    pub transform_8x8_mode_flag: i32,
    pub MbaffFrameFlag: i32,
    pub constrained_intra_pred_flag: i32,
    pub chroma_qp_index_offset: i32,
    pub second_chroma_qp_index_offset: i32,
    pub ref_pic_flag: i32,
    pub frame_num: i32,
    pub CurrFieldOrderCnt: [i32; 2],
    pub dpb: [CUVIDH264DPBENTRY; 16],
    pub WeightScale4x4: [[u8; 16]; 6],
    pub WeightScale8x8: [[u8; 64]; 2],
    pub fmo_aso_enable: u8,
    pub num_slice_groups_minus1: u8,
    pub slice_group_map_type: u8,
    pub pic_init_qs_minus26: i8,
    pub slice_group_change_rate_minus1: u32,
    pub fmo: [u64; 1],
    pub bitfield_1: u32,
    pub Reserved: [u32; 11],
    pub anonymous_1: [u64; 18],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<CUVIDH264PICPARAMS>() == 984);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for CUVIDH264PICPARAMS {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CUVIDHEVCPICPARAMS {
    pub pic_width_in_luma_samples: i32,
    pub pic_height_in_luma_samples: i32,
    pub log2_min_luma_coding_block_size_minus3: u8,
    pub log2_diff_max_min_luma_coding_block_size: u8,
    pub log2_min_transform_block_size_minus2: u8,
    pub log2_diff_max_min_transform_block_size: u8,
    pub pcm_enabled_flag: u8,
    pub log2_min_pcm_luma_coding_block_size_minus3: u8,
    pub log2_diff_max_min_pcm_luma_coding_block_size: u8,
    pub pcm_sample_bit_depth_luma_minus1: u8,
    pub pcm_sample_bit_depth_chroma_minus1: u8,
    pub pcm_loop_filter_disabled_flag: u8,
    pub strong_intra_smoothing_enabled_flag: u8,
    pub max_transform_hierarchy_depth_intra: u8,
    pub max_transform_hierarchy_depth_inter: u8,
    pub amp_enabled_flag: u8,
    pub separate_colour_plane_flag: u8,
    pub log2_max_pic_order_cnt_lsb_minus4: u8,
    pub num_short_term_ref_pic_sets: u8,
    pub long_term_ref_pics_present_flag: u8,
    pub num_long_term_ref_pics_sps: u8,
    pub sps_temporal_mvp_enabled_flag: u8,
    pub sample_adaptive_offset_enabled_flag: u8,
    pub scaling_list_enable_flag: u8,
    pub IrapPicFlag: u8,
    pub IdrPicFlag: u8,
    pub bit_depth_luma_minus8: u8,
    pub bit_depth_chroma_minus8: u8,
    pub log2_max_transform_skip_block_size_minus2: u8,
    pub log2_sao_offset_scale_luma: u8,
    pub log2_sao_offset_scale_chroma: u8,
    pub high_precision_offsets_enabled_flag: u8,
    pub reserved1: [u8; 10],
    pub dependent_slice_segments_enabled_flag: u8,
    pub slice_segment_header_extension_present_flag: u8,
    pub sign_data_hiding_enabled_flag: u8,
    pub cu_qp_delta_enabled_flag: u8,
    pub diff_cu_qp_delta_depth: u8,
    pub init_qp_minus26: i8,
    pub pps_cb_qp_offset: i8,
    pub pps_cr_qp_offset: i8,
    pub constrained_intra_pred_flag: u8,
    pub weighted_pred_flag: u8,
    pub weighted_bipred_flag: u8,
    pub transform_skip_enabled_flag: u8,
    pub transquant_bypass_enabled_flag: u8,
    pub entropy_coding_sync_enabled_flag: u8,
    pub log2_parallel_merge_level_minus2: u8,
    pub num_extra_slice_header_bits: u8,
    pub loop_filter_across_tiles_enabled_flag: u8,
    pub loop_filter_across_slices_enabled_flag: u8,
    pub output_flag_present_flag: u8,
    pub num_ref_idx_l0_default_active_minus1: u8,
    pub num_ref_idx_l1_default_active_minus1: u8,
    pub lists_modification_present_flag: u8,
    pub cabac_init_present_flag: u8,
    pub pps_slice_chroma_qp_offsets_present_flag: u8,
    pub deblocking_filter_override_enabled_flag: u8,
    pub pps_deblocking_filter_disabled_flag: u8,
    pub pps_beta_offset_div2: i8,
    pub pps_tc_offset_div2: i8,
    pub tiles_enabled_flag: u8,
    pub uniform_spacing_flag: u8,
    pub num_tile_columns_minus1: u8,
    pub num_tile_rows_minus1: u8,
    pub column_width_minus1: [u16; 21],
    pub row_height_minus1: [u16; 21],
    pub sps_range_extension_flag: u8,
    pub transform_skip_rotation_enabled_flag: u8,
    pub transform_skip_context_enabled_flag: u8,
    pub implicit_rdpcm_enabled_flag: u8,
    pub explicit_rdpcm_enabled_flag: u8,
    pub extended_precision_processing_flag: u8,
    pub intra_smoothing_disabled_flag: u8,
    pub persistent_rice_adaptation_enabled_flag: u8,
    pub cabac_bypass_alignment_enabled_flag: u8,
    pub pps_range_extension_flag: u8,
    pub cross_component_prediction_enabled_flag: u8,
    pub chroma_qp_offset_list_enabled_flag: u8,
    pub diff_cu_chroma_qp_offset_depth: u8,
    pub chroma_qp_offset_list_len_minus1: u8,
    pub cb_qp_offset_list: [i8; 6],
    pub cr_qp_offset_list: [i8; 6],
    pub reserved2: [u8; 2],
    pub reserved3: [u32; 8],
    pub NumBitsForShortTermRPSInSlice: i32,
    pub NumDeltaPocsOfRefRpsIdx: i32,
    pub NumPocTotalCurr: i32,
    pub NumPocStCurrBefore: i32,
    pub NumPocStCurrAfter: i32,
    pub NumPocLtCurr: i32,
    pub CurrPicOrderCntVal: i32,
    pub RefPicIdx: [i32; 16],
    pub PicOrderCntVal: [i32; 16],
    pub IsLongTerm: [u8; 16],
    pub RefPicSetStCurrBefore: [u8; 8],
    pub RefPicSetStCurrAfter: [u8; 8],
    pub RefPicSetLtCurr: [u8; 8],
    pub RefPicSetInterLayer0: [u8; 8],
    pub RefPicSetInterLayer1: [u8; 8],
    pub reserved4: [u32; 12],
    pub ScalingList4x4: [[u8; 16]; 6],
    pub ScalingList8x8: [[u8; 64]; 6],
    pub ScalingList16x16: [[u8; 64]; 6],
    pub ScalingList32x32: [[u8; 64]; 2],
    pub ScalingListDCCoeff16x16: [u8; 6],
    pub ScalingListDCCoeff32x32: [u8; 2],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<CUVIDHEVCPICPARAMS>() == 1484);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for CUVIDHEVCPICPARAMS {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CUVIDVP9PICPARAMS {
    pub width: u32,
    pub height: u32,
    pub LastRefIdx: u8,
    pub GoldenRefIdx: u8,
    pub AltRefIdx: u8,
    pub colorSpace: u8,
    pub bitfield_1: u16,
    pub reserved16Bits: u16,
    pub refFrameSignBias: [u8; 4],
    pub bitDepthMinus8Luma: u8,
    pub bitDepthMinus8Chroma: u8,
    pub loopFilterLevel: u8,
    pub loopFilterSharpness: u8,
    pub modeRefLfEnabled: u8,
    pub log2_tile_columns: u8,
    pub log2_tile_rows: u8,
    pub bitfield_2: u8,
    pub segmentFeatureEnable: [[u8; 4]; 8],
    pub segmentFeatureData: [[i16; 4]; 8],
    pub mb_segment_tree_probs: [u8; 7],
    pub segment_pred_probs: [u8; 3],
    pub reservedSegment16Bits: [u8; 2],
    pub qpYAc: i32,
    pub qpYDc: i32,
    pub qpChDc: i32,
    pub qpChAc: i32,
    pub activeRefIdx: [u32; 3],
    pub resetFrameContext: u32,
    pub mcomp_filter_type: u32,
    pub mbRefLfDelta: [u32; 4],
    pub mbModeLfDelta: [u32; 2],
    pub frameTagSize: u32,
    pub offsetToDctParts: u32,
    pub reserved128Bits: [u32; 4],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<CUVIDVP9PICPARAMS>() == 220);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for CUVIDVP9PICPARAMS {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CUVIDPICPARAMS {
    pub PicWidthInMbs: i32,
    pub FrameHeightInMbs: i32,
    pub CurrPicIdx: i32,
    pub field_pic_flag: i32,
    pub bottom_field_flag: i32,
    pub second_field: i32,
    pub nBitstreamDataLen: u32,
    pub pBitstreamData: *const c_void,
    pub nNumSlices: u32,
    pub pSliceDataOffsets: *const c_void,
    pub ref_pic_flag: i32,
    pub intra_pic_flag: i32,
    pub Reserved: [u32; 30],
    pub CodecSpecific: CUVIDCODECPARAMS,
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<CUVIDPICPARAMS>() == 4280);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for CUVIDPICPARAMS {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CUVIDPROCPARAMS {
    pub progressive_frame: i32,
    pub second_field: i32,
    pub top_field_first: i32,
    pub unpaired_field: i32,
    pub reserved_flags: u32,
    pub reserved_zero: u32,
    pub raw_input_dptr: u64,
    pub raw_input_pitch: u32,
    pub raw_input_format: u32,
    pub raw_output_dptr: u64,
    pub raw_output_pitch: u32,
    pub Reserved1: u32,
    pub output_stream: *mut c_void,
    pub Reserved: [u32; 46],
    pub histogram_dptr: *mut c_void,
    pub Reserved2: [*mut c_void; 1],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<CUVIDPROCPARAMS>() == 264);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for CUVIDPROCPARAMS {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CUVIDGETDECODESTATUS {
    pub decodeStatus: cuvidDecodeStatus,
    pub reserved: [u32; 31],
    pub pReserved: [*mut c_void; 8],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<CUVIDGETDECODESTATUS>() == 192);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for CUVIDGETDECODESTATUS {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct GUID {
    pub Data1: u32,
    pub Data2: u16,
    pub Data3: u16,
    pub Data4: [u8; 8],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<GUID>() == 16);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for GUID {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_CAPS_PARAM {
    pub version: u32,
    pub capsToQuery: NV_ENC_CAPS,
    pub reserved: [u32; 62],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<NV_ENC_CAPS_PARAM>() == 256);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for NV_ENC_CAPS_PARAM {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_CREATE_INPUT_BUFFER {
    pub version: u32,
    pub width: u32,
    pub height: u32,
    pub memoryHeap: NV_ENC_MEMORY_HEAP,
    pub bufferFmt: NV_ENC_BUFFER_FORMAT,
    pub reserved: u32,
    pub inputBuffer: *mut c_void,
    pub pSysMemBuffer: *mut c_void,
    pub reserved1: [u32; 58],
    pub reserved2: [*mut c_void; 63],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<NV_ENC_CREATE_INPUT_BUFFER>() == 776);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for NV_ENC_CREATE_INPUT_BUFFER {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_CREATE_BITSTREAM_BUFFER {
    pub version: u32,
    pub size: u32,
    pub memoryHeap: NV_ENC_MEMORY_HEAP,
    pub reserved: u32,
    pub bitstreamBuffer: *mut c_void,
    pub bitstreamBufferPtr: *mut c_void,
    pub reserved1: [u32; 58],
    pub reserved2: [*mut c_void; 64],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<NV_ENC_CREATE_BITSTREAM_BUFFER>() == 776);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for NV_ENC_CREATE_BITSTREAM_BUFFER {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NVENC_EXTERNAL_ME_HINT_COUNTS_PER_BLOCKTYPE {
    pub bitfield_1: u32,
    pub reserved1: [u32; 3],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<NVENC_EXTERNAL_ME_HINT_COUNTS_PER_BLOCKTYPE>() == 16);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for NVENC_EXTERNAL_ME_HINT_COUNTS_PER_BLOCKTYPE {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_INITIALIZE_PARAMS {
    pub version: u32,
    pub encodeGUID: GUID,
    pub presetGUID: GUID,
    pub encodeWidth: u32,
    pub encodeHeight: u32,
    pub darWidth: u32,
    pub darHeight: u32,
    pub frameRateNum: u32,
    pub frameRateDen: u32,
    pub enableEncodeAsync: u32,
    pub enablePTD: u32,
    pub bitfield_1: u32,
    pub privDataSize: u32,
    pub reserved: u32,
    pub privData: *mut c_void,
    pub encodeConfig: *mut c_void,
    pub maxEncodeWidth: u32,
    pub maxEncodeHeight: u32,
    pub maxMEHintCountsPerBlock: [NVENC_EXTERNAL_ME_HINT_COUNTS_PER_BLOCKTYPE; 2],
    pub tuningInfo: NV_ENC_TUNING_INFO,
    pub bufferFormat: NV_ENC_BUFFER_FORMAT,
    pub numStateBuffers: u32,
    pub outputStatsLevel: NV_ENC_OUTPUT_STATS_LEVEL,
    pub reserved1: [u32; 284],
    pub reserved2: [*mut c_void; 64],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<NV_ENC_INITIALIZE_PARAMS>() == 1800);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for NV_ENC_INITIALIZE_PARAMS {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_RECONFIGURE_PARAMS {
    pub version: u32,
    pub reserved: u32,
    pub reInitEncodeParams: NV_ENC_INITIALIZE_PARAMS,
    pub bitfield_1: u32,
    pub reserved2: u32,
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<NV_ENC_RECONFIGURE_PARAMS>() == 1816);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for NV_ENC_RECONFIGURE_PARAMS {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_QP {
    pub qpInterP: u32,
    pub qpInterB: u32,
    pub qpIntra: u32,
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<NV_ENC_QP>() == 12);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for NV_ENC_QP {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_RC_PARAMS {
    pub version: u32,
    pub rateControlMode: NV_ENC_PARAMS_RC_MODE,
    pub constQP: NV_ENC_QP,
    pub averageBitRate: u32,
    pub maxBitRate: u32,
    pub vbvBufferSize: u32,
    pub vbvInitialDelay: u32,
    pub bitfield_1: u32,
    pub minQP: NV_ENC_QP,
    pub maxQP: NV_ENC_QP,
    pub initialRCQP: NV_ENC_QP,
    pub temporallayerIdxMask: u32,
    pub temporalLayerQP: [u8; 8],
    pub targetQuality: u8,
    pub targetQualityLSB: u8,
    pub lookaheadDepth: u16,
    pub lowDelayKeyFrameScale: u8,
    pub yDcQPIndexOffset: i8,
    pub uDcQPIndexOffset: i8,
    pub vDcQPIndexOffset: i8,
    pub qpMapMode: NV_ENC_QP_MAP_MODE,
    pub multiPass: NV_ENC_MULTI_PASS,
    pub alphaLayerBitrateRatio: u32,
    pub cbQPIndexOffset: i8,
    pub crQPIndexOffset: i8,
    pub reserved2: u16,
    pub lookaheadLevel: NV_ENC_LOOKAHEAD_LEVEL,
    pub viewBitrateRatios: [u8; 7],
    pub reserved3: u8,
    pub reserved1: u32,
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<NV_ENC_RC_PARAMS>() == 128);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for NV_ENC_RC_PARAMS {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_CONFIG_H264_VUI_PARAMETERS {
    pub overscanInfoPresentFlag: u32,
    pub overscanInfo: u32,
    pub videoSignalTypePresentFlag: u32,
    pub videoFormat: NV_ENC_VUI_VIDEO_FORMAT,
    pub videoFullRangeFlag: u32,
    pub colourDescriptionPresentFlag: u32,
    pub colourPrimaries: NV_ENC_VUI_COLOR_PRIMARIES,
    pub transferCharacteristics: NV_ENC_VUI_TRANSFER_CHARACTERISTIC,
    pub colourMatrix: NV_ENC_VUI_MATRIX_COEFFS,
    pub chromaSampleLocationFlag: u32,
    pub chromaSampleLocationTop: u32,
    pub chromaSampleLocationBot: u32,
    pub bitstreamRestrictionFlag: u32,
    pub timingInfoPresentFlag: u32,
    pub numUnitInTicks: u32,
    pub timeScale: u32,
    pub reserved: [u32; 12],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<NV_ENC_CONFIG_H264_VUI_PARAMETERS>() == 112);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for NV_ENC_CONFIG_H264_VUI_PARAMETERS {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_CONFIG_H264 {
    pub bitfield_1: u32,
    pub level: u32,
    pub idrPeriod: u32,
    pub separateColourPlaneFlag: u32,
    pub disableDeblockingFilterIDC: u32,
    pub numTemporalLayers: u32,
    pub spsId: u32,
    pub ppsId: u32,
    pub adaptiveTransformMode: NV_ENC_H264_ADAPTIVE_TRANSFORM_MODE,
    pub fmoMode: NV_ENC_H264_FMO_MODE,
    pub bdirectMode: NV_ENC_H264_BDIRECT_MODE,
    pub entropyCodingMode: NV_ENC_H264_ENTROPY_CODING_MODE,
    pub stereoMode: NV_ENC_STEREO_PACKING_MODE,
    pub intraRefreshPeriod: u32,
    pub intraRefreshCnt: u32,
    pub maxNumRefFrames: u32,
    pub sliceMode: u32,
    pub sliceModeData: u32,
    pub h264VUIParameters: NV_ENC_CONFIG_H264_VUI_PARAMETERS,
    pub ltrNumFrames: u32,
    pub ltrTrustMode: u32,
    pub chromaFormatIDC: u32,
    pub maxTemporalLayers: u32,
    pub useBFramesAsRef: NV_ENC_BFRAME_REF_MODE,
    pub numRefL0: NV_ENC_NUM_REF_FRAMES,
    pub numRefL1: NV_ENC_NUM_REF_FRAMES,
    pub outputBitDepth: NV_ENC_BIT_DEPTH,
    pub inputBitDepth: NV_ENC_BIT_DEPTH,
    pub tfLevel: NV_ENC_TEMPORAL_FILTER_LEVEL,
    pub reserved1: [u32; 264],
    pub reserved2: [*mut c_void; 64],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<NV_ENC_CONFIG_H264>() == 1792);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for NV_ENC_CONFIG_H264 {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_CONFIG_HEVC {
    pub level: u32,
    pub tier: u32,
    pub minCUSize: NV_ENC_HEVC_CUSIZE,
    pub maxCUSize: NV_ENC_HEVC_CUSIZE,
    pub bitfield_1: u32,
    pub idrPeriod: u32,
    pub intraRefreshPeriod: u32,
    pub intraRefreshCnt: u32,
    pub maxNumRefFramesInDPB: u32,
    pub ltrNumFrames: u32,
    pub vpsId: u32,
    pub spsId: u32,
    pub ppsId: u32,
    pub sliceMode: u32,
    pub sliceModeData: u32,
    pub maxTemporalLayersMinus1: u32,
    pub hevcVUIParameters: NV_ENC_CONFIG_H264_VUI_PARAMETERS,
    pub ltrTrustMode: u32,
    pub useBFramesAsRef: NV_ENC_BFRAME_REF_MODE,
    pub numRefL0: NV_ENC_NUM_REF_FRAMES,
    pub numRefL1: NV_ENC_NUM_REF_FRAMES,
    pub tfLevel: NV_ENC_TEMPORAL_FILTER_LEVEL,
    pub disableDeblockingFilterIDC: u32,
    pub outputBitDepth: NV_ENC_BIT_DEPTH,
    pub inputBitDepth: NV_ENC_BIT_DEPTH,
    pub numTemporalLayers: u32,
    pub numViews: u32,
    pub reserved1: [u32; 208],
    pub reserved2: [*mut c_void; 64],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<NV_ENC_CONFIG_HEVC>() == 1560);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for NV_ENC_CONFIG_HEVC {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_CONFIG_AV1 {
    pub level: u32,
    pub tier: u32,
    pub minPartSize: NV_ENC_AV1_PART_SIZE,
    pub maxPartSize: NV_ENC_AV1_PART_SIZE,
    pub bitfield_1: u32,
    pub idrPeriod: u32,
    pub intraRefreshPeriod: u32,
    pub intraRefreshCnt: u32,
    pub maxNumRefFramesInDPB: u32,
    pub numTileColumns: u32,
    pub numTileRows: u32,
    pub reserved2: u32,
    pub tileWidths: *mut c_void,
    pub tileHeights: *mut c_void,
    pub maxTemporalLayersMinus1: u32,
    pub colorPrimaries: NV_ENC_VUI_COLOR_PRIMARIES,
    pub transferCharacteristics: NV_ENC_VUI_TRANSFER_CHARACTERISTIC,
    pub matrixCoefficients: NV_ENC_VUI_MATRIX_COEFFS,
    pub colorRange: u32,
    pub chromaSamplePosition: u32,
    pub useBFramesAsRef: NV_ENC_BFRAME_REF_MODE,
    pub filmGrainParams: *mut c_void,
    pub numFwdRefs: NV_ENC_NUM_REF_FRAMES,
    pub numBwdRefs: NV_ENC_NUM_REF_FRAMES,
    pub outputBitDepth: NV_ENC_BIT_DEPTH,
    pub inputBitDepth: NV_ENC_BIT_DEPTH,
    pub ltrNumFrames: u32,
    pub numTemporalLayers: u32,
    pub tfLevel: NV_ENC_TEMPORAL_FILTER_LEVEL,
    pub reserved1: [u32; 230],
    pub reserved3: [*mut c_void; 62],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<NV_ENC_CONFIG_AV1>() == 1552);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for NV_ENC_CONFIG_AV1 {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_CONFIG {
    pub version: u32,
    pub profileGUID: GUID,
    pub gopLength: u32,
    pub frameIntervalP: i32,
    pub monoChromeEncoding: u32,
    pub frameFieldMode: NV_ENC_PARAMS_FRAME_FIELD_MODE,
    pub mvPrecision: NV_ENC_MV_PRECISION,
    pub rcParams: NV_ENC_RC_PARAMS,
    pub encodeCodecConfig: NV_ENC_CODEC_CONFIG,
    pub reserved: [u32; 278],
    pub reserved2: [*mut c_void; 64],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<NV_ENC_CONFIG>() == 3584);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for NV_ENC_CONFIG {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_PRESET_CONFIG {
    pub version: u32,
    pub reserved: u32,
    pub presetCfg: NV_ENC_CONFIG,
    pub reserved1: [u32; 256],
    pub reserved2: [*mut c_void; 64],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<NV_ENC_PRESET_CONFIG>() == 5128);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for NV_ENC_PRESET_CONFIG {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_PIC_PARAMS {
    pub version: u32,
    pub inputWidth: u32,
    pub inputHeight: u32,
    pub inputPitch: u32,
    pub encodePicFlags: u32,
    pub frameIdx: u32,
    pub inputTimeStamp: u64,
    pub inputDuration: u64,
    pub inputBuffer: *mut c_void,
    pub outputBitstream: *mut c_void,
    pub completionEvent: *mut c_void,
    pub bufferFmt: NV_ENC_BUFFER_FORMAT,
    pub pictureStruct: NV_ENC_PIC_STRUCT,
    pub pictureType: NV_ENC_PIC_TYPE,
    pub codecPicParams: [u64; 193],
    pub meHintCountsPerBlock: [NVENC_EXTERNAL_ME_HINT_COUNTS_PER_BLOCKTYPE; 2],
    pub meExternalHints: *mut c_void,
    pub reserved2: [u32; 7],
    pub reserved5: [*mut c_void; 2],
    pub qpDeltaMap: *mut c_void,
    pub qpDeltaMapSize: u32,
    pub reservedBitFields: u32,
    pub meHintRefPicDist: [u16; 2],
    pub reserved4: u32,
    pub alphaBuffer: *mut c_void,
    pub meExternalSbHints: *mut c_void,
    pub meSbHintsCount: u32,
    pub stateBufferIdx: u32,
    pub outputReconBuffer: *mut c_void,
    pub reserved3: [u32; 284],
    pub reserved6: [*mut c_void; 57],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<NV_ENC_PIC_PARAMS>() == 3360);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for NV_ENC_PIC_PARAMS {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_LOCK_BITSTREAM {
    pub version: u32,
    pub bitfield_1: u32,
    pub outputBitstream: *mut c_void,
    pub sliceOffsets: *mut c_void,
    pub frameIdx: u32,
    pub hwEncodeStatus: u32,
    pub numSlices: u32,
    pub bitstreamSizeInBytes: u32,
    pub outputTimeStamp: u64,
    pub outputDuration: u64,
    pub bitstreamBufferPtr: *mut c_void,
    pub pictureType: NV_ENC_PIC_TYPE,
    pub pictureStruct: NV_ENC_PIC_STRUCT,
    pub frameAvgQP: u32,
    pub frameSatd: u32,
    pub ltrFrameIdx: u32,
    pub ltrFrameBitmap: u32,
    pub temporalId: u32,
    pub intraMBCount: u32,
    pub interMBCount: u32,
    pub averageMVX: i32,
    pub averageMVY: i32,
    pub alphaLayerSizeInBytes: u32,
    pub outputStatsPtrSize: u32,
    pub reserved: u32,
    pub outputStatsPtr: *mut c_void,
    pub frameIdxDisplay: u32,
    pub reserved1: [u32; 219],
    pub reserved2: [*mut c_void; 63],
    pub reservedInternal: [u32; 8],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<NV_ENC_LOCK_BITSTREAM>() == 1544);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for NV_ENC_LOCK_BITSTREAM {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_LOCK_INPUT_BUFFER {
    pub version: u32,
    pub bitfield_1: u32,
    pub inputBuffer: *mut c_void,
    pub bufferDataPtr: *mut c_void,
    pub pitch: u32,
    pub reserved1: [u32; 251],
    pub reserved2: [*mut c_void; 64],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<NV_ENC_LOCK_INPUT_BUFFER>() == 1544);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for NV_ENC_LOCK_INPUT_BUFFER {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_SEQUENCE_PARAM_PAYLOAD {
    pub version: u32,
    pub inBufferSize: u32,
    pub spsId: u32,
    pub ppsId: u32,
    pub spsppsBuffer: *mut c_void,
    pub outSPSPPSPayloadSize: *mut c_void,
    pub reserved: [u32; 250],
    pub reserved2: [*mut c_void; 64],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<NV_ENC_SEQUENCE_PARAM_PAYLOAD>() == 1544);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for NV_ENC_SEQUENCE_PARAM_PAYLOAD {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_OPEN_ENCODE_SESSIONEX_PARAMS {
    pub version: u32,
    pub deviceType: NV_ENC_DEVICE_TYPE,
    pub device: *mut c_void,
    pub reserved: *mut c_void,
    pub apiVersion: u32,
    pub reserved1: [u32; 253],
    pub reserved2: [*mut c_void; 64],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<NV_ENC_OPEN_ENCODE_SESSIONEX_PARAMS>() == 1552);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for NV_ENC_OPEN_ENCODE_SESSIONEX_PARAMS {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENCODE_API_FUNCTION_LIST {
    pub version: u32,
    pub reserved: u32,
    pub nvEncOpenEncodeSession: *mut c_void,
    pub nvEncGetEncodeGUIDCount: *mut c_void,
    pub nvEncGetEncodeProfileGUIDCount: *mut c_void,
    pub nvEncGetEncodeProfileGUIDs: *mut c_void,
    pub nvEncGetEncodeGUIDs: *mut c_void,
    pub nvEncGetInputFormatCount: *mut c_void,
    pub nvEncGetInputFormats: *mut c_void,
    pub nvEncGetEncodeCaps: *mut c_void,
    pub nvEncGetEncodePresetCount: *mut c_void,
    pub nvEncGetEncodePresetGUIDs: *mut c_void,
    pub nvEncGetEncodePresetConfig: *mut c_void,
    pub nvEncInitializeEncoder: *mut c_void,
    pub nvEncCreateInputBuffer: *mut c_void,
    pub nvEncDestroyInputBuffer: *mut c_void,
    pub nvEncCreateBitstreamBuffer: *mut c_void,
    pub nvEncDestroyBitstreamBuffer: *mut c_void,
    pub nvEncEncodePicture: *mut c_void,
    pub nvEncLockBitstream: *mut c_void,
    pub nvEncUnlockBitstream: *mut c_void,
    pub nvEncLockInputBuffer: *mut c_void,
    pub nvEncUnlockInputBuffer: *mut c_void,
    pub nvEncGetEncodeStats: *mut c_void,
    pub nvEncGetSequenceParams: *mut c_void,
    pub nvEncRegisterAsyncEvent: *mut c_void,
    pub nvEncUnregisterAsyncEvent: *mut c_void,
    pub nvEncMapInputResource: *mut c_void,
    pub nvEncUnmapInputResource: *mut c_void,
    pub nvEncDestroyEncoder: *mut c_void,
    pub nvEncInvalidateRefFrames: *mut c_void,
    pub nvEncOpenEncodeSessionEx: *mut c_void,
    pub nvEncRegisterResource: *mut c_void,
    pub nvEncUnregisterResource: *mut c_void,
    pub nvEncReconfigureEncoder: *mut c_void,
    pub reserved1: *mut c_void,
    pub nvEncCreateMVBuffer: *mut c_void,
    pub nvEncDestroyMVBuffer: *mut c_void,
    pub nvEncRunMotionEstimationOnly: *mut c_void,
    pub nvEncGetLastErrorString: *mut c_void,
    pub nvEncSetIOCudaStreams: *mut c_void,
    pub nvEncGetEncodePresetConfigEx: *mut c_void,
    pub nvEncGetSequenceParamEx: *mut c_void,
    pub nvEncRestoreEncoderState: *mut c_void,
    pub nvEncLookaheadPicture: *mut c_void,
    pub reserved2: [*mut c_void; 275],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<NV_ENCODE_API_FUNCTION_LIST>() == 2552);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for NV_ENCODE_API_FUNCTION_LIST {}

#[repr(C)]
#[derive(Clone, Copy)]
pub union CUVIDCODECPARAMS {
    pub h264: CUVIDH264PICPARAMS,
    pub hevc: CUVIDHEVCPICPARAMS,
    pub vp9: CUVIDVP9PICPARAMS,
    pub whole: [u64; 512],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<CUVIDCODECPARAMS>() == 4096);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for CUVIDCODECPARAMS {}

#[repr(C)]
#[derive(Clone, Copy)]
pub union NV_ENC_CODEC_CONFIG {
    pub h264Config: NV_ENC_CONFIG_H264,
    pub hevcConfig: NV_ENC_CONFIG_HEVC,
    pub av1Config: NV_ENC_CONFIG_AV1,
    pub whole: [u64; 224],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<NV_ENC_CODEC_CONFIG>() == 1792);
// SAFETY: it has only numbers and pointers, for which zeros are valid.
unsafe impl Plain for NV_ENC_CODEC_CONFIG {}

/// Of `bitfield_1` in [`CUVIDH264PICPARAMS`](super::CUVIDH264PICPARAMS).
pub mod cuvidh264_picparams_bitfield_1 {
    use super::Bits;
    pub const MB_ADAPTIVE_FRAME_FIELD_FLAG: Bits = Bits::new(0, 2);
}

/// Of `bitfield_1` in [`CUVIDVP9PICPARAMS`](super::CUVIDVP9PICPARAMS).
pub mod cuvidvp9_picparams_bitfield_1 {
    use super::Bits;
    pub const PROFILE: Bits = Bits::new(0, 3);
    pub const FRAMECONTEXTIDX: Bits = Bits::new(3, 2);
    pub const FRAMETYPE: Bits = Bits::new(5, 1);
    pub const SHOWFRAME: Bits = Bits::new(6, 1);
    pub const ERRORRESILIENT: Bits = Bits::new(7, 1);
    pub const FRAMEPARALLELDECODING: Bits = Bits::new(8, 1);
    pub const SUBSAMPLINGX: Bits = Bits::new(9, 1);
    pub const SUBSAMPLINGY: Bits = Bits::new(10, 1);
    pub const INTRAONLY: Bits = Bits::new(11, 1);
    pub const ALLOW_HIGH_PRECISION_MV: Bits = Bits::new(12, 1);
    pub const REFRESHENTROPYPROBS: Bits = Bits::new(13, 1);
}

/// Of `bitfield_2` in [`CUVIDVP9PICPARAMS`](super::CUVIDVP9PICPARAMS).
pub mod cuvidvp9_picparams_bitfield_2 {
    use super::Bits;
    pub const SEGMENTENABLED: Bits = Bits::new(0, 1);
    pub const SEGMENTMAPUPDATE: Bits = Bits::new(1, 1);
    pub const SEGMENTMAPTEMPORALUPDATE: Bits = Bits::new(2, 1);
    pub const SEGMENTFEATUREMODE: Bits = Bits::new(3, 1);
}

/// Of `bitfield_1` in [`NV_ENC_INITIALIZE_PARAMS`](super::NV_ENC_INITIALIZE_PARAMS).
pub mod nv_enc_initialize_params_bitfield_1 {
    use super::Bits;
    pub const REPORTSLICEOFFSETS: Bits = Bits::new(0, 1);
    pub const ENABLESUBFRAMEWRITE: Bits = Bits::new(1, 1);
    pub const ENABLEEXTERNALMEHINTS: Bits = Bits::new(2, 1);
    pub const ENABLEMEONLYMODE: Bits = Bits::new(3, 1);
    pub const ENABLEWEIGHTEDPREDICTION: Bits = Bits::new(4, 1);
    pub const SPLITENCODEMODE: Bits = Bits::new(5, 4);
    pub const ENABLEOUTPUTINVIDMEM: Bits = Bits::new(9, 1);
    pub const ENABLERECONFRAMEOUTPUT: Bits = Bits::new(10, 1);
    pub const ENABLEOUTPUTSTATS: Bits = Bits::new(11, 1);
    pub const ENABLEUNIDIRECTIONALB: Bits = Bits::new(12, 1);
}

/// Of `bitfield_1` in [`NVENC_EXTERNAL_ME_HINT_COUNTS_PER_BLOCKTYPE`](super::NVENC_EXTERNAL_ME_HINT_COUNTS_PER_BLOCKTYPE).
pub mod nvenc_external_me_hint_counts_per_blocktype_bitfield_1 {
    use super::Bits;
    pub const NUMCANDSPERBLK16X16: Bits = Bits::new(0, 4);
    pub const NUMCANDSPERBLK16X8: Bits = Bits::new(4, 4);
    pub const NUMCANDSPERBLK8X16: Bits = Bits::new(8, 4);
    pub const NUMCANDSPERBLK8X8: Bits = Bits::new(12, 4);
    pub const NUMCANDSPERSB: Bits = Bits::new(16, 8);
}

/// Of `bitfield_1` in [`NV_ENC_RECONFIGURE_PARAMS`](super::NV_ENC_RECONFIGURE_PARAMS).
pub mod nv_enc_reconfigure_params_bitfield_1 {
    use super::Bits;
    pub const RESETENCODER: Bits = Bits::new(0, 1);
    pub const FORCEIDR: Bits = Bits::new(1, 1);
}

/// Of `bitfield_1` in [`NV_ENC_RC_PARAMS`](super::NV_ENC_RC_PARAMS).
pub mod nv_enc_rc_params_bitfield_1 {
    use super::Bits;
    pub const ENABLEMINQP: Bits = Bits::new(0, 1);
    pub const ENABLEMAXQP: Bits = Bits::new(1, 1);
    pub const ENABLEINITIALRCQP: Bits = Bits::new(2, 1);
    pub const ENABLEAQ: Bits = Bits::new(3, 1);
    pub const ENABLELOOKAHEAD: Bits = Bits::new(5, 1);
    pub const DISABLEIADAPT: Bits = Bits::new(6, 1);
    pub const DISABLEBADAPT: Bits = Bits::new(7, 1);
    pub const ENABLETEMPORALAQ: Bits = Bits::new(8, 1);
    pub const ZEROREORDERDELAY: Bits = Bits::new(9, 1);
    pub const ENABLENONREFP: Bits = Bits::new(10, 1);
    pub const STRICTGOPTARGET: Bits = Bits::new(11, 1);
    pub const AQSTRENGTH: Bits = Bits::new(12, 4);
    pub const ENABLEEXTLOOKAHEAD: Bits = Bits::new(16, 1);
}

/// Of `bitfield_1` in [`NV_ENC_CONFIG_H264`](super::NV_ENC_CONFIG_H264).
pub mod nv_enc_config_h264_bitfield_1 {
    use super::Bits;
    pub const ENABLETEMPORALSVC: Bits = Bits::new(0, 1);
    pub const ENABLESTEREOMVC: Bits = Bits::new(1, 1);
    pub const HIERARCHICALPFRAMES: Bits = Bits::new(2, 1);
    pub const HIERARCHICALBFRAMES: Bits = Bits::new(3, 1);
    pub const OUTPUTBUFFERINGPERIODSEI: Bits = Bits::new(4, 1);
    pub const OUTPUTPICTURETIMINGSEI: Bits = Bits::new(5, 1);
    pub const OUTPUTAUD: Bits = Bits::new(6, 1);
    pub const DISABLESPSPPS: Bits = Bits::new(7, 1);
    pub const OUTPUTFRAMEPACKINGSEI: Bits = Bits::new(8, 1);
    pub const OUTPUTRECOVERYPOINTSEI: Bits = Bits::new(9, 1);
    pub const ENABLEINTRAREFRESH: Bits = Bits::new(10, 1);
    pub const ENABLECONSTRAINEDENCODING: Bits = Bits::new(11, 1);
    pub const REPEATSPSPPS: Bits = Bits::new(12, 1);
    pub const ENABLEVFR: Bits = Bits::new(13, 1);
    pub const ENABLELTR: Bits = Bits::new(14, 1);
    pub const QPPRIMEYZEROTRANSFORMBYPASSFLAG: Bits = Bits::new(15, 1);
    pub const USECONSTRAINEDINTRAPRED: Bits = Bits::new(16, 1);
    pub const ENABLEFILLERDATAINSERTION: Bits = Bits::new(17, 1);
    pub const DISABLESVCPREFIXNALU: Bits = Bits::new(18, 1);
    pub const ENABLESCALABILITYINFOSEI: Bits = Bits::new(19, 1);
    pub const SINGLESLICEINTRAREFRESH: Bits = Bits::new(20, 1);
    pub const ENABLETIMECODE: Bits = Bits::new(21, 1);
}

/// Of `bitfield_1` in [`NV_ENC_CONFIG_HEVC`](super::NV_ENC_CONFIG_HEVC).
pub mod nv_enc_config_hevc_bitfield_1 {
    use super::Bits;
    pub const USECONSTRAINEDINTRAPRED: Bits = Bits::new(0, 1);
    pub const DISABLEDEBLOCKACROSSSLICEBOUNDARY: Bits = Bits::new(1, 1);
    pub const OUTPUTBUFFERINGPERIODSEI: Bits = Bits::new(2, 1);
    pub const OUTPUTPICTURETIMINGSEI: Bits = Bits::new(3, 1);
    pub const OUTPUTAUD: Bits = Bits::new(4, 1);
    pub const ENABLELTR: Bits = Bits::new(5, 1);
    pub const DISABLESPSPPS: Bits = Bits::new(6, 1);
    pub const REPEATSPSPPS: Bits = Bits::new(7, 1);
    pub const ENABLEINTRAREFRESH: Bits = Bits::new(8, 1);
    pub const CHROMAFORMATIDC: Bits = Bits::new(9, 2);
    pub const ENABLEFILLERDATAINSERTION: Bits = Bits::new(14, 1);
    pub const ENABLECONSTRAINEDENCODING: Bits = Bits::new(15, 1);
    pub const ENABLEALPHALAYERENCODING: Bits = Bits::new(16, 1);
    pub const SINGLESLICEINTRAREFRESH: Bits = Bits::new(17, 1);
    pub const OUTPUTRECOVERYPOINTSEI: Bits = Bits::new(18, 1);
    pub const OUTPUTTIMECODESEI: Bits = Bits::new(19, 1);
    pub const ENABLETEMPORALSVC: Bits = Bits::new(20, 1);
    pub const ENABLEMVHEVC: Bits = Bits::new(21, 1);
    pub const OUTPUTHEVC3DREFERENCEDISPLAYINFO: Bits = Bits::new(22, 1);
    pub const OUTPUTMAXCLL: Bits = Bits::new(23, 1);
    pub const OUTPUTMASTERINGDISPLAY: Bits = Bits::new(24, 1);
}

/// Of `bitfield_1` in [`NV_ENC_CONFIG_AV1`](super::NV_ENC_CONFIG_AV1).
pub mod nv_enc_config_av1_bitfield_1 {
    use super::Bits;
    pub const OUTPUTANNEXBFORMAT: Bits = Bits::new(0, 1);
    pub const ENABLETIMINGINFO: Bits = Bits::new(1, 1);
    pub const ENABLEDECODERMODELINFO: Bits = Bits::new(2, 1);
    pub const ENABLEFRAMEIDNUMBERS: Bits = Bits::new(3, 1);
    pub const DISABLESEQHDR: Bits = Bits::new(4, 1);
    pub const REPEATSEQHDR: Bits = Bits::new(5, 1);
    pub const ENABLEINTRAREFRESH: Bits = Bits::new(6, 1);
    pub const CHROMAFORMATIDC: Bits = Bits::new(7, 2);
    pub const ENABLEBITSTREAMPADDING: Bits = Bits::new(9, 1);
    pub const ENABLECUSTOMTILECONFIG: Bits = Bits::new(10, 1);
    pub const ENABLEFILMGRAINPARAMS: Bits = Bits::new(11, 1);
    pub const ENABLELTR: Bits = Bits::new(12, 1);
    pub const ENABLETEMPORALSVC: Bits = Bits::new(13, 1);
    pub const OUTPUTMAXCLL: Bits = Bits::new(14, 1);
    pub const OUTPUTMASTERINGDISPLAY: Bits = Bits::new(15, 1);
}

/// Of `bitfield_1` in [`NV_ENC_LOCK_BITSTREAM`](super::NV_ENC_LOCK_BITSTREAM).
pub mod nv_enc_lock_bitstream_bitfield_1 {
    use super::Bits;
    pub const DONOTWAIT: Bits = Bits::new(0, 1);
    pub const LTRFRAME: Bits = Bits::new(1, 1);
    pub const GETRCSTATS: Bits = Bits::new(2, 1);
}

/// Of `bitfield_1` in [`NV_ENC_LOCK_INPUT_BUFFER`](super::NV_ENC_LOCK_INPUT_BUFFER).
pub mod nv_enc_lock_input_buffer_bitfield_1 {
    use super::Bits;
    pub const DONOTWAIT: Bits = Bits::new(0, 1);
}
