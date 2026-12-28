//! Pictures of HEVC in the structures of NVDEC. The device reads the headers of the slices itself.

use super::{
    MOST_SURFACES,
    engine::{Find, PictureCodec},
    session::{StreamFormat, Submission},
};
use crate::{
    decoders::{
        common::error::Result,
        hevc::{PictureJob, ScalingFacts, SliceKind},
    },
    hw::{
        decoder::{SURFACES_IN_FLIGHT, refused},
        nvidia::ffi::{CUVIDHEVCPICPARAMS, cudaVideoCodec_HEVC},
        plain::Plain,
        scans::diagonal,
        streams::format_of_hevc,
    },
};

pub(super) struct Hevc;

impl PictureCodec for Hevc {
    type Job = PictureJob;

    fn format(job: &PictureJob) -> Result<StreamFormat> {
        let sequence = &job.sequence;
        Ok(StreamFormat {
            codec: cudaVideoCodec_HEVC,
            size: (sequence.width, sequence.height),
            format: format_of_hevc(job)?,
            surfaces: (sequence.stored_pictures + SURFACES_IN_FLIGHT).min(MOST_SURFACES),
        })
    }

    fn starts_anew(job: &PictureJob) -> bool {
        job.is_random_access
    }

    fn target(job: &PictureJob) -> u32 {
        job.surface
    }

    fn describe(job: &PictureJob, find: Find<'_>, submission: &mut Submission) -> Result<()> {
        let parameters = &mut submission.parameters;
        // the stream does not tell for a whole picture, and one too many does no harm
        parameters.ref_pic_flag = 1;
        let is_intra = job.segments.iter().all(|segment| segment.kind == SliceKind::Intra);
        parameters.intra_pic_flag = is_intra.into();
        parameters.CodecSpecific.hevc = picture_parameters(job, find)?;
        job.segments
            .iter()
            .try_for_each(|segment| submission.add_unit(&segment.unit))
    }
}

fn picture_parameters(job: &PictureJob, find: Find<'_>) -> Result<CUVIDHEVCPICPARAMS> {
    let mut parameters = CUVIDHEVCPICPARAMS::zeroed();
    set_sequence(&mut parameters, job);
    set_picture(&mut parameters, job);
    set_references(&mut parameters, job, find)?;
    if let Some(scaling) = &job.scaling {
        set_matrices(&mut parameters, scaling);
    }
    Ok(parameters)
}

fn set_sequence(parameters: &mut CUVIDHEVCPICPARAMS, job: &PictureJob) {
    let sequence = &job.sequence;
    parameters.pic_width_in_luma_samples = sequence.width as i32;
    parameters.pic_height_in_luma_samples = sequence.height as i32;
    parameters.log2_min_luma_coding_block_size_minus3 = (sequence.log2_smallest_coding - 3) as u8;
    parameters.log2_diff_max_min_luma_coding_block_size =
        (sequence.log2_tree_block - sequence.log2_smallest_coding) as u8;
    parameters.log2_min_transform_block_size_minus2 = (sequence.log2_smallest_transform - 2) as u8;
    parameters.log2_diff_max_min_transform_block_size =
        (sequence.log2_largest_transform - sequence.log2_smallest_transform) as u8;
    if let Some(pcm) = &sequence.pcm {
        parameters.pcm_enabled_flag = 1;
        parameters.log2_min_pcm_luma_coding_block_size_minus3 = (pcm.log2_smallest - 3) as u8;
        parameters.log2_diff_max_min_pcm_luma_coding_block_size = (pcm.log2_largest - pcm.log2_smallest) as u8;
        parameters.pcm_sample_bit_depth_luma_minus1 = (pcm.bit_depths[0] - 1) as u8;
        parameters.pcm_sample_bit_depth_chroma_minus1 = (pcm.bit_depths[1] - 1) as u8;
        parameters.pcm_loop_filter_disabled_flag = pcm.is_unfiltered.into();
    }
    parameters.strong_intra_smoothing_enabled_flag = sequence.has_strong_smoothing.into();
    parameters.max_transform_hierarchy_depth_intra = sequence.transform_depth_intra as u8;
    parameters.max_transform_hierarchy_depth_inter = sequence.transform_depth_inter as u8;
    parameters.amp_enabled_flag = sequence.has_asymmetric_partitions.into();
    parameters.log2_max_pic_order_cnt_lsb_minus4 = (sequence.log2_order_modulus - 4) as u8;
    parameters.num_short_term_ref_pic_sets = sequence.reference_sets as u8;
    parameters.long_term_ref_pics_present_flag = sequence.long_term_candidates.is_some().into();
    parameters.num_long_term_ref_pics_sps = sequence.long_term_candidates.unwrap_or(0) as u8;
    parameters.sps_temporal_mvp_enabled_flag = sequence.has_temporal_motion.into();
    parameters.sample_adaptive_offset_enabled_flag = sequence.has_sample_offsets.into();
    parameters.scaling_list_enable_flag = sequence.has_scaling.into();
    parameters.bit_depth_luma_minus8 = (sequence.bit_depths[0] - 8) as u8;
    parameters.bit_depth_chroma_minus8 = (sequence.bit_depths[1] - 8) as u8;
}

fn set_picture(parameters: &mut CUVIDHEVCPICPARAMS, job: &PictureJob) {
    let picture = &job.picture;
    parameters.IrapPicFlag = job.is_random_access.into();
    parameters.IdrPicFlag = job.is_idr.into();
    parameters.dependent_slice_segments_enabled_flag = picture.has_dependent_segments.into();
    parameters.slice_segment_header_extension_present_flag = picture.has_header_extension.into();
    parameters.sign_data_hiding_enabled_flag = picture.hides_signs.into();
    parameters.cu_qp_delta_enabled_flag = picture.qp_depth.is_some().into();
    parameters.diff_cu_qp_delta_depth = picture.qp_depth.unwrap_or(0) as u8;
    parameters.init_qp_minus26 = (picture.initial_qp - 26) as i8;
    [parameters.pps_cb_qp_offset, parameters.pps_cr_qp_offset] = picture.chroma_qp_offsets.map(|offset| offset as i8);
    parameters.constrained_intra_pred_flag = picture.is_intra_constrained.into();
    parameters.weighted_pred_flag = picture.weights_forward.into();
    parameters.weighted_bipred_flag = picture.weights_both.into();
    parameters.transform_skip_enabled_flag = picture.skips_transforms.into();
    parameters.transquant_bypass_enabled_flag = picture.has_lossless_blocks.into();
    parameters.entropy_coding_sync_enabled_flag = picture.has_wavefronts.into();
    parameters.log2_parallel_merge_level_minus2 = (picture.log2_parallel_merge - 2) as u8;
    parameters.num_extra_slice_header_bits = picture.extra_slice_bits as u8;
    parameters.loop_filter_across_slices_enabled_flag = picture.filters_across_slices.into();
    parameters.output_flag_present_flag = picture.has_output_flag.into();
    [
        parameters.num_ref_idx_l0_default_active_minus1,
        parameters.num_ref_idx_l1_default_active_minus1,
    ] = picture.default_references.map(|count| (count - 1) as u8);
    parameters.lists_modification_present_flag = picture.modifies_lists.into();
    parameters.cabac_init_present_flag = picture.has_context_choice.into();
    parameters.pps_slice_chroma_qp_offsets_present_flag = picture.has_slice_chroma_offsets.into();
    parameters.deblocking_filter_override_enabled_flag = picture.overrides_deblocking.into();
    parameters.pps_deblocking_filter_disabled_flag = picture.is_deblocking_disabled.into();
    [parameters.pps_beta_offset_div2, parameters.pps_tc_offset_div2] =
        picture.deblocking_offsets.map(|offset| offset as i8);

    let [columns, rows] = &picture.tiles;
    let has_tiles = columns.len() > 1 || rows.len() > 1;
    parameters.tiles_enabled_flag = has_tiles.into();
    parameters.loop_filter_across_tiles_enabled_flag = (!has_tiles || picture.filters_across_tiles).into();
    if has_tiles {
        parameters.num_tile_columns_minus1 = (columns.len() - 1) as u8;
        parameters.num_tile_rows_minus1 = (rows.len() - 1) as u8;
        set_sizes(&mut parameters.column_width_minus1, columns);
        set_sizes(&mut parameters.row_height_minus1, rows);
    }
}

/// The last one is left out where the structure has no place for it, as it follows from the size of the picture.
fn set_sizes(places: &mut [u16], sizes: &[u32]) {
    for (place, &size) in places.iter_mut().zip(sizes) {
        *place = size.saturating_sub(1) as u16;
    }
}

fn set_references(parameters: &mut CUVIDHEVCPICPARAMS, job: &PictureJob, find: Find<'_>) -> Result<()> {
    parameters.NumBitsForShortTermRPSInSlice = job.reference_bits as i32;
    parameters.NumDeltaPocsOfRefRpsIdx = job.reference_source_count as i32;
    parameters.CurrPicOrderCntVal = job.order;
    parameters.RefPicIdx = [-1; 16];
    let places = parameters
        .RefPicIdx
        .iter_mut()
        .zip(&mut parameters.PicOrderCntVal)
        .zip(&mut parameters.IsLongTerm);
    for (((surface, order), is_long_term), frame) in places.zip(&job.references) {
        *surface = find(frame.surface).ok_or_else(|| refused("HEVC without its reference pictures"))?;
        *order = frame.order;
        *is_long_term = frame.is_long_term.into();
    }
    let sets = [
        (
            &job.before,
            &mut parameters.RefPicSetStCurrBefore,
            &mut parameters.NumPocStCurrBefore,
        ),
        (
            &job.after,
            &mut parameters.RefPicSetStCurrAfter,
            &mut parameters.NumPocStCurrAfter,
        ),
        (
            &job.long_term,
            &mut parameters.RefPicSetLtCurr,
            &mut parameters.NumPocLtCurr,
        ),
    ];
    let mut total = 0;
    for (indices, places, count) in sets {
        if indices.len() > places.len() {
            return Err(refused("HEVC with too many reference pictures"));
        }
        for (place, &index) in places.iter_mut().zip(indices) {
            *place = index as u8;
        }
        *count = indices.len() as i32;
        total += *count;
    }
    parameters.NumPocTotalCurr = total;
    Ok(())
}

fn set_matrices(parameters: &mut CUVIDHEVCPICPARAMS, scaling: &ScalingFacts) {
    parameters.ScalingList4x4 = scaling.sizes_4x4.map(|factors| diagonal(&factors, 4));
    parameters.ScalingList8x8 = scaling.sizes_8x8.map(|factors| diagonal(&factors, 8));
    parameters.ScalingList16x16 = scaling.sizes_16x16.map(|matrix| diagonal(&matrix.factors, 8));
    parameters.ScalingList32x32 = scaling.sizes_32x32.map(|matrix| diagonal(&matrix.factors, 8));
    parameters.ScalingListDCCoeff16x16 = scaling.sizes_16x16.map(|matrix| matrix.dc);
    parameters.ScalingListDCCoeff32x32 = scaling.sizes_32x32.map(|matrix| matrix.dc);
}

#[cfg(test)]
mod tests;
