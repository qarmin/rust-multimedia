//! Pictures of HEVC in the structures of libva.

use super::{
    display::Commands,
    engine::{PictureCodec, StreamFormat},
    ffi::{
        VA_INVALID_SURFACE, VA_PICTURE_HEVC_INVALID, VA_PICTURE_HEVC_LONG_TERM_REFERENCE, VA_PICTURE_HEVC_RPS_LT_CURR,
        VA_PICTURE_HEVC_RPS_ST_CURR_AFTER, VA_PICTURE_HEVC_RPS_ST_CURR_BEFORE, VA_SLICE_DATA_FLAG_ALL,
        VAIQMatrixBufferHEVC, VAIQMatrixBufferType, VAPictureHEVC, VAPictureParameterBufferHEVC,
        VAPictureParameterBufferType, VAProfile, VAProfileHEVCMain, VAProfileHEVCMain10, VASliceDataBufferType,
        VASliceParameterBufferHEVC, VASliceParameterBufferType, VASurfaceID,
        picture_parameter_buffer_hevc_pic_fields as pic, picture_parameter_buffer_hevc_slice_parsing_fields as parsing,
        slice_parameter_buffer_hevc_longsliceflags as flags,
    },
};
use crate::{
    decoders::{
        common::error::Result,
        hevc::{PictureJob, ScalingFacts, SegmentJob, SliceKind, SliceWeights, WeightedReference},
    },
    hw::{
        decoder::{SURFACES_IN_FLIGHT, refused},
        frames::Format,
        plain::Plain,
        streams::{MOST_HEVC_REFERENCES as MOST_REFERENCES, format_of_hevc, refuse_inexact_filter_of_hevc},
    },
};

/// The second one covers the first.
pub(super) const PROFILES: &[VAProfile] = &[VAProfileHEVCMain, VAProfileHEVCMain10];
pub(super) const DEEP_PROFILES: &[VAProfile] = &[VAProfileHEVCMain10];

/// Marks an entry of a list, or a collocated picture, that there is not.
const NONE: u8 = 0xFF;

pub(super) struct Hevc;

type Find<'a> = &'a dyn Fn(u32) -> Option<VASurfaceID>;

impl PictureCodec for Hevc {
    type Job = PictureJob;

    fn format(job: &PictureJob) -> Result<StreamFormat> {
        let sequence = &job.sequence;
        let format = format_of_hevc(job)?;
        refuse_inexact_filter_of_hevc(job)?;
        Ok(StreamFormat {
            profiles: match format {
                Format::Nv12 => PROFILES,
                Format::P010 => DEEP_PROFILES,
            },
            size: (sequence.width, sequence.height),
            format,
            is_progressive: true,
            surfaces: (sequence.stored_pictures + SURFACES_IN_FLIGHT) as usize,
        })
    }

    fn starts_anew(job: &PictureJob) -> bool {
        job.is_random_access
    }

    fn target(job: &PictureJob) -> u32 {
        job.surface
    }

    fn describe(job: &PictureJob, find: Find<'_>, commands: &mut Commands<'_>) -> Result<()> {
        commands.add(VAPictureParameterBufferType, &picture_parameters(job, find)?)?;
        if let Some(scaling) = &job.scaling {
            commands.add(VAIQMatrixBufferType, &matrices(scaling))?;
        }
        for (index, segment) in job.segments.iter().enumerate() {
            let is_last = index + 1 == job.segments.len();
            commands.add(VASliceParameterBufferType, &slice_parameters(segment, is_last)?)?;
            commands.add_bytes(VASliceDataBufferType, &segment.unit)?;
        }
        Ok(())
    }
}

fn picture_parameters(job: &PictureJob, find: Find<'_>) -> Result<VAPictureParameterBufferHEVC> {
    let (sequence, picture) = (&job.sequence, &job.picture);
    let too_large = |_| refused("HEVC pictures too large");
    let is_never = |kind: SliceKind| !job.segments.iter().any(|segment| segment.kind == kind);
    let mut parameters = VAPictureParameterBufferHEVC::zeroed();
    parameters.CurrPic = VAPictureHEVC {
        picture_id: find(job.surface).ok_or_else(|| refused("no surface"))?,
        pic_order_cnt: job.order,
        ..VAPictureHEVC::zeroed()
    };
    parameters.ReferenceFrames = references(job, find)?;
    parameters.pic_width_in_luma_samples = u16::try_from(sequence.width).map_err(too_large)?;
    parameters.pic_height_in_luma_samples = u16::try_from(sequence.height).map_err(too_large)?;
    let [columns, rows] = &picture.tiles;
    let has_tiles = columns.len() > 1 || rows.len() > 1;
    parameters.pic_fields = pic::CHROMA_FORMAT_IDC.of(1_u32)
        | pic::PCM_ENABLED_FLAG.of(sequence.pcm.is_some())
        | pic::SCALING_LIST_ENABLED_FLAG.of(sequence.has_scaling)
        | pic::TRANSFORM_SKIP_ENABLED_FLAG.of(picture.skips_transforms)
        | pic::AMP_ENABLED_FLAG.of(sequence.has_asymmetric_partitions)
        | pic::STRONG_INTRA_SMOOTHING_ENABLED_FLAG.of(sequence.has_strong_smoothing)
        | pic::SIGN_DATA_HIDING_ENABLED_FLAG.of(picture.hides_signs)
        | pic::CONSTRAINED_INTRA_PRED_FLAG.of(picture.is_intra_constrained)
        | pic::CU_QP_DELTA_ENABLED_FLAG.of(picture.qp_depth.is_some())
        | pic::WEIGHTED_PRED_FLAG.of(picture.weights_forward)
        | pic::WEIGHTED_BIPRED_FLAG.of(picture.weights_both)
        | pic::TRANSQUANT_BYPASS_ENABLED_FLAG.of(picture.has_lossless_blocks)
        | pic::TILES_ENABLED_FLAG.of(has_tiles)
        | pic::ENTROPY_CODING_SYNC_ENABLED_FLAG.of(picture.has_wavefronts)
        | pic::PPS_LOOP_FILTER_ACROSS_SLICES_ENABLED_FLAG.of(picture.filters_across_slices)
        | pic::LOOP_FILTER_ACROSS_TILES_ENABLED_FLAG.of(!has_tiles || picture.filters_across_tiles)
        | pic::PCM_LOOP_FILTER_DISABLED_FLAG.of(sequence.pcm.is_some_and(|pcm| pcm.is_unfiltered))
        | pic::NOPICREORDERINGFLAG.of(sequence.reordered_pictures == 0)
        | pic::NOBIPREDFLAG.of(is_never(SliceKind::Bidirectional));
    parameters.sps_max_dec_pic_buffering_minus1 = sequence.stored_pictures.saturating_sub(1) as u8;
    parameters.bit_depth_luma_minus8 = (sequence.bit_depths[0] - 8) as u8;
    parameters.bit_depth_chroma_minus8 = (sequence.bit_depths[1] - 8) as u8;
    if let Some(pcm) = &sequence.pcm {
        parameters.pcm_sample_bit_depth_luma_minus1 = (pcm.bit_depths[0] - 1) as u8;
        parameters.pcm_sample_bit_depth_chroma_minus1 = (pcm.bit_depths[1] - 1) as u8;
        parameters.log2_min_pcm_luma_coding_block_size_minus3 = (pcm.log2_smallest - 3) as u8;
        parameters.log2_diff_max_min_pcm_luma_coding_block_size = (pcm.log2_largest - pcm.log2_smallest) as u8;
    }
    parameters.log2_min_luma_coding_block_size_minus3 = (sequence.log2_smallest_coding - 3) as u8;
    parameters.log2_diff_max_min_luma_coding_block_size =
        (sequence.log2_tree_block - sequence.log2_smallest_coding) as u8;
    parameters.log2_min_transform_block_size_minus2 = (sequence.log2_smallest_transform - 2) as u8;
    parameters.log2_diff_max_min_transform_block_size =
        (sequence.log2_largest_transform - sequence.log2_smallest_transform) as u8;
    parameters.max_transform_hierarchy_depth_intra = sequence.transform_depth_intra as u8;
    parameters.max_transform_hierarchy_depth_inter = sequence.transform_depth_inter as u8;
    parameters.init_qp_minus26 = (picture.initial_qp - 26) as i8;
    parameters.diff_cu_qp_delta_depth = picture.qp_depth.unwrap_or(0) as u8;
    parameters.pps_cb_qp_offset = picture.chroma_qp_offsets[0] as i8;
    parameters.pps_cr_qp_offset = picture.chroma_qp_offsets[1] as i8;
    parameters.log2_parallel_merge_level_minus2 = (picture.log2_parallel_merge - 2) as u8;
    if has_tiles {
        parameters.num_tile_columns_minus1 = (columns.len() - 1) as u8;
        parameters.num_tile_rows_minus1 = (rows.len() - 1) as u8;
        set_sizes(&mut parameters.column_width_minus1, columns);
        set_sizes(&mut parameters.row_height_minus1, rows);
    }
    parameters.slice_parsing_fields = parsing::LISTS_MODIFICATION_PRESENT_FLAG.of(picture.modifies_lists)
        | parsing::LONG_TERM_REF_PICS_PRESENT_FLAG.of(sequence.long_term_candidates.is_some())
        | parsing::SPS_TEMPORAL_MVP_ENABLED_FLAG.of(sequence.has_temporal_motion)
        | parsing::CABAC_INIT_PRESENT_FLAG.of(picture.has_context_choice)
        | parsing::OUTPUT_FLAG_PRESENT_FLAG.of(picture.has_output_flag)
        | parsing::DEPENDENT_SLICE_SEGMENTS_ENABLED_FLAG.of(picture.has_dependent_segments)
        | parsing::PPS_SLICE_CHROMA_QP_OFFSETS_PRESENT_FLAG.of(picture.has_slice_chroma_offsets)
        | parsing::SAMPLE_ADAPTIVE_OFFSET_ENABLED_FLAG.of(sequence.has_sample_offsets)
        | parsing::DEBLOCKING_FILTER_OVERRIDE_ENABLED_FLAG.of(picture.overrides_deblocking)
        | parsing::PPS_DISABLE_DEBLOCKING_FILTER_FLAG.of(picture.is_deblocking_disabled)
        | parsing::SLICE_SEGMENT_HEADER_EXTENSION_PRESENT_FLAG.of(picture.has_header_extension)
        | parsing::RAPPICFLAG.of(job.is_random_access)
        | parsing::IDRPICFLAG.of(job.is_idr)
        | parsing::INTRAPICFLAG.of(is_never(SliceKind::Bidirectional) && is_never(SliceKind::Forward));
    parameters.log2_max_pic_order_cnt_lsb_minus4 = (sequence.log2_order_modulus - 4) as u8;
    parameters.num_short_term_ref_pic_sets = sequence.reference_sets as u8;
    parameters.num_long_term_ref_pic_sps = sequence.long_term_candidates.unwrap_or(0) as u8;
    parameters.num_ref_idx_l0_default_active_minus1 = (picture.default_references[0] - 1) as u8;
    parameters.num_ref_idx_l1_default_active_minus1 = (picture.default_references[1] - 1) as u8;
    parameters.pps_beta_offset_div2 = picture.deblocking_offsets[0] as i8;
    parameters.pps_tc_offset_div2 = picture.deblocking_offsets[1] as i8;
    parameters.num_extra_slice_header_bits = picture.extra_slice_bits as u8;
    parameters.st_rps_bits = job.reference_bits as u32;
    Ok(parameters)
}

/// The last one is left out where the structure has no place for it, as it follows from the size of the picture.
fn set_sizes(places: &mut [u16], sizes: &[u32]) {
    for (place, &size) in places.iter_mut().zip(sizes) {
        *place = size.saturating_sub(1) as u16;
    }
}

fn references(job: &PictureJob, find: Find<'_>) -> Result<[VAPictureHEVC; MOST_REFERENCES]> {
    let mut references = [VAPictureHEVC {
        picture_id: VA_INVALID_SURFACE,
        flags: VA_PICTURE_HEVC_INVALID,
        ..VAPictureHEVC::zeroed()
    }; MOST_REFERENCES];
    for (index, (place, frame)) in references.iter_mut().zip(&job.references).enumerate() {
        let group = |places: &[usize], flag| if places.contains(&index) { flag } else { 0 };
        let long_term = if frame.is_long_term {
            VA_PICTURE_HEVC_LONG_TERM_REFERENCE
        } else {
            0
        };
        *place = VAPictureHEVC {
            picture_id: find(frame.surface).ok_or_else(|| refused("HEVC without its reference pictures"))?,
            pic_order_cnt: frame.order,
            flags: long_term
                | group(&job.before, VA_PICTURE_HEVC_RPS_ST_CURR_BEFORE)
                | group(&job.after, VA_PICTURE_HEVC_RPS_ST_CURR_AFTER)
                | group(&job.long_term, VA_PICTURE_HEVC_RPS_LT_CURR),
            ..VAPictureHEVC::zeroed()
        };
    }
    Ok(references)
}

fn matrices(scaling: &ScalingFacts) -> VAIQMatrixBufferHEVC {
    let mut matrices = VAIQMatrixBufferHEVC::zeroed();
    matrices.ScalingList4x4 = scaling.sizes_4x4;
    matrices.ScalingList8x8 = scaling.sizes_8x8;
    matrices.ScalingList16x16 = scaling.sizes_16x16.map(|matrix| matrix.factors);
    matrices.ScalingList32x32 = scaling.sizes_32x32.map(|matrix| matrix.factors);
    matrices.ScalingListDC16x16 = scaling.sizes_16x16.map(|matrix| matrix.dc);
    matrices.ScalingListDC32x32 = scaling.sizes_32x32.map(|matrix| matrix.dc);
    matrices
}

fn slice_parameters(segment: &SegmentJob, is_last: bool) -> Result<VASliceParameterBufferHEVC> {
    let too_large = |_| refused("HEVC slice header or data too large");
    let mut parameters = VASliceParameterBufferHEVC::zeroed();
    parameters.slice_data_size = u32::try_from(segment.unit.len()).map_err(too_large)?;
    parameters.slice_data_flag = VA_SLICE_DATA_FLAG_ALL;
    parameters.slice_data_byte_offset = u32::try_from(segment.data_position).map_err(too_large)?;
    parameters.slice_data_num_emu_prevn_bytes = u16::try_from(segment.header_preventions).map_err(too_large)?;
    parameters.num_entry_point_offsets = u16::try_from(segment.entry_points).map_err(too_large)?;
    parameters.slice_segment_address = u32::try_from(segment.address).map_err(too_large)?;
    for (places, list) in parameters.RefPicList.iter_mut().zip(&segment.lists) {
        places.fill(NONE);
        for (place, &index) in places.iter_mut().zip(list) {
            *place = index as u8;
        }
    }
    let collocated = segment.collocated;
    parameters.LongSliceFlags = flags::LASTSLICEOFPIC.of(is_last)
        | flags::DEPENDENT_SLICE_SEGMENT_FLAG.of(segment.is_dependent)
        | flags::SLICE_TYPE.of(match segment.kind {
            SliceKind::Bidirectional => 0_u32,
            SliceKind::Forward => 1,
            SliceKind::Intra => 2,
        })
        | flags::SLICE_SAO_LUMA_FLAG.of(segment.sample_offsets[0])
        | flags::SLICE_SAO_CHROMA_FLAG.of(segment.sample_offsets[1])
        | flags::MVD_L1_ZERO_FLAG.of(segment.has_zero_second_difference)
        | flags::CABAC_INIT_FLAG.of(segment.uses_other_contexts)
        | flags::SLICE_TEMPORAL_MVP_ENABLED_FLAG.of(segment.has_temporal_motion)
        | flags::SLICE_DEBLOCKING_FILTER_DISABLED_FLAG.of(segment.is_deblocking_disabled)
        | flags::COLLOCATED_FROM_L0_FLAG.of(collocated.is_none_or(|(list, _)| list == 0))
        | flags::SLICE_LOOP_FILTER_ACROSS_SLICES_ENABLED_FLAG.of(segment.filters_across);
    parameters.collocated_ref_idx = collocated.map_or(NONE, |(_, index)| index as u8);
    let [first, second] = &segment.lists;
    parameters.num_ref_idx_l0_active_minus1 = first.len().saturating_sub(1) as u8;
    parameters.num_ref_idx_l1_active_minus1 = second.len().saturating_sub(1) as u8;
    parameters.slice_qp_delta = segment.quantiser_change as i8;
    parameters.slice_cb_qp_offset = segment.chroma_qp_offsets[0] as i8;
    parameters.slice_cr_qp_offset = segment.chroma_qp_offsets[1] as i8;
    parameters.slice_beta_offset_div2 = segment.deblocking_offsets[0] as i8;
    parameters.slice_tc_offset_div2 = segment.deblocking_offsets[1] as i8;
    if segment.kind != SliceKind::Intra {
        parameters.five_minus_max_num_merge_cand = 5_usize.saturating_sub(segment.merge_candidates) as u8;
    }
    if let Some(weights) = &segment.weights {
        add_weights(&mut parameters, weights);
    }
    Ok(parameters)
}

fn add_weights(parameters: &mut VASliceParameterBufferHEVC, weights: &SliceWeights) {
    let shifts = weights.shifts;
    parameters.luma_log2_weight_denom = shifts[0] as u8;
    parameters.delta_chroma_log2_weight_denom = (shifts[1] as i32 - shifts[0] as i32) as i8;
    let [first, second] = &weights.lists;
    copy_weights(
        (first, shifts),
        (&mut parameters.delta_luma_weight_l0, &mut parameters.luma_offset_l0),
        (&mut parameters.delta_chroma_weight_l0, &mut parameters.ChromaOffsetL0),
    );
    copy_weights(
        (second, shifts),
        (&mut parameters.delta_luma_weight_l1, &mut parameters.luma_offset_l1),
        (&mut parameters.delta_chroma_weight_l1, &mut parameters.ChromaOffsetL1),
    );
}

/// Weights and offsets of the pictures of a list.
type Places<'a, T> = (&'a mut [T; MOST_REFERENCES], &'a mut [T; MOST_REFERENCES]);

fn copy_weights((list, shifts): (&[WeightedReference], [u32; 2]), luma: Places<'_, i8>, chroma: Places<'_, [i8; 2]>) {
    let neutral = shifts.map(|shift| 1_i32 << shift);
    let luma = luma.0.iter_mut().zip(luma.1);
    let chroma = chroma.0.iter_mut().zip(chroma.1);
    for ((planes, (weight, offset)), (chroma_weight, chroma_offset)) in list.iter().zip(luma).zip(chroma) {
        let [of_luma, blue, red] = *planes;
        *weight = (of_luma.0 - neutral[0]) as i8;
        *offset = of_luma.1 as i8;
        *chroma_weight = [blue, red].map(|(factor, _)| (factor - neutral[1]) as i8);
        *chroma_offset = [blue, red].map(|(_, offset)| offset as i8);
    }
}

#[cfg(test)]
mod tests;
