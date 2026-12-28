//! Frames of AV1 in the structures of libva.

use super::{
    display::Commands,
    engine::{PictureCodec, StreamFormat},
    ffi::{
        VA_INVALID_SURFACE, VA_SLICE_DATA_FLAG_ALL, VADecPictureParameterBufferAV1, VAPictureParameterBufferType,
        VAProfile, VAProfileAV1Profile0, VASegmentationStructAV1, VASliceDataBufferType, VASliceParameterBufferAV1,
        VASliceParameterBufferType, VASurfaceID, VAWarpedMotionParamsAV1,
        dec_picture_parameter_buffer_av1_loop_filter_info_fields as filter,
        dec_picture_parameter_buffer_av1_loop_restoration_fields as restoration,
        dec_picture_parameter_buffer_av1_mode_control_fields as mode,
        dec_picture_parameter_buffer_av1_pic_info_fields as pic,
        dec_picture_parameter_buffer_av1_qmatrix_fields as matrix,
        dec_picture_parameter_buffer_av1_seq_info_fields as seq,
        segmentation_struct_av1_segment_info_fields as segment,
    },
};
use crate::{
    decoders::{
        av1::{FrameHeader, FrameJob, FrameType, SequenceHeader, Tile},
        common::error::Result,
    },
    hw::{
        decoder::refused,
        plain::Plain,
        streams::{filter_number_of_av1, format_of_av1, restoration_number_of_av1, segment_features_of_av1},
    },
};

/// Covers 8 and 10 bits.
pub(super) const PROFILES: &[VAProfile] = &[VAProfileAV1Profile0];

/// Eight stored frames, one that is being decoded and those that wait to be copied.
const SURFACES: usize = 13;
/// Of the smallest unit of the loop restoration.
const SMALLEST_UNIT_LOG2: u8 = 6;

pub(super) struct Av1;

type Find<'a> = &'a dyn Fn(u32) -> Option<VASurfaceID>;

impl PictureCodec for Av1 {
    type Job = FrameJob;

    fn format(job: &FrameJob) -> Result<StreamFormat> {
        let (size, format) = format_of_av1(job)?;
        Ok(StreamFormat {
            profiles: PROFILES,
            size,
            format,
            is_progressive: true,
            surfaces: SURFACES,
        })
    }

    fn starts_anew(job: &FrameJob) -> bool {
        job.header.frame_type == FrameType::Key
    }

    fn target(job: &FrameJob) -> u32 {
        job.surface
    }

    fn describe(job: &FrameJob, find: Find<'_>, commands: &mut Commands<'_>) -> Result<()> {
        commands.add(VAPictureParameterBufferType, &picture_parameters(job, find)?)?;
        for tile in &job.tiles {
            commands.add(VASliceParameterBufferType, &tile_parameters(tile)?)?;
            commands.add_bytes(VASliceDataBufferType, &tile.data)?;
        }
        Ok(())
    }
}

fn picture_parameters(job: &FrameJob, find: Find<'_>) -> Result<VADecPictureParameterBufferAV1> {
    let (sequence, header) = (&job.sequence, &job.header);
    let target = find(job.surface).ok_or_else(|| refused("no surface"))?;
    let mut parameters = VADecPictureParameterBufferAV1::zeroed();
    parameters.profile = sequence.profile.into();
    parameters.order_hint_bits_minus_1 = sequence.order_hint_n_bits.saturating_sub(1);
    parameters.bit_depth_idx = sequence.hbd;
    parameters.matrix_coefficients = sequence.mtrx as u8;
    parameters.seq_info_fields = sequence_fields(sequence);
    parameters.current_frame = target;
    parameters.current_display_picture = target;
    let too_large = |_| refused("AV1 frames too large");
    let (width, height) = job.size();
    parameters.frame_width_minus1 = u16::try_from(width - 1).map_err(too_large)?;
    parameters.frame_height_minus1 = u16::try_from(height - 1).map_err(too_large)?;
    parameters.ref_frame_map = job
        .stored
        .map(|stored| stored.and_then(find).unwrap_or(VA_INVALID_SURFACE));
    parameters.ref_frame_idx = header.refidx.map(|slot| slot as u8);
    if header.frame_type.is_inter_or_switch() {
        let is_there = |&slot: &u8| {
            let surface = parameters.ref_frame_map.get(usize::from(slot));
            surface.is_some_and(|&surface| surface != VA_INVALID_SURFACE)
        };
        if !parameters.ref_frame_idx.iter().all(is_there) {
            return Err(refused("AV1 without its reference frames"));
        }
    }
    parameters.primary_ref_frame = header.primary_ref_frame;
    parameters.order_hint = header.frame_offset;
    parameters.seg_info = segments(header);
    set_tiles(&mut parameters, header);
    parameters.pic_info_fields = picture_fields(header);
    parameters.superres_scale_denominator = header.size.super_res.width_scale_denominator;
    parameters.interp_filter = filter_number_of_av1(header.subpel_filter_mode);
    set_filters(&mut parameters, header);
    set_quantizers(&mut parameters, header);
    parameters.mode_control_fields = mode::DELTA_Q_PRESENT_FLAG.of(header.delta.q.present)
        | mode::LOG2_DELTA_Q_RES.of(header.delta.q.res_log2)
        | mode::DELTA_LF_PRESENT_FLAG.of(header.delta.lf.present)
        | mode::LOG2_DELTA_LF_RES.of(header.delta.lf.res_log2)
        | mode::DELTA_LF_MULTI.of(header.delta.lf.multi)
        | mode::TX_MODE.of(header.txfm_mode as u32)
        | mode::REFERENCE_SELECT.of(header.switchable_comp_refs)
        | mode::REDUCED_TX_SET_USED.of(header.reduced_txtp_set)
        | mode::SKIP_MODE_PRESENT.of(header.skip_mode.enabled);
    for ((place, motion), &is_wrong) in parameters.wm.iter_mut().zip(&header.gmv).zip(&job.has_wrong_warp) {
        let mut values = [0; 8];
        for (value, &factor) in values.iter_mut().zip(&motion.matrix) {
            *value = factor;
        }
        *place = VAWarpedMotionParamsAV1 {
            wmtype: motion.r#type as u32,
            wmmat: values,
            invalid: u8::from(is_wrong),
            ..VAWarpedMotionParamsAV1::zeroed()
        };
    }
    Ok(parameters)
}

fn sequence_fields(sequence: &SequenceHeader) -> u32 {
    seq::STILL_PICTURE.of(sequence.still_picture)
        | seq::USE_128X128_SUPERBLOCK.of(sequence.sb128)
        | seq::ENABLE_FILTER_INTRA.of(sequence.filter_intra)
        | seq::ENABLE_INTRA_EDGE_FILTER.of(sequence.intra_edge_filter)
        | seq::ENABLE_INTERINTRA_COMPOUND.of(sequence.inter_intra)
        | seq::ENABLE_MASKED_COMPOUND.of(sequence.masked_compound)
        | seq::ENABLE_DUAL_FILTER.of(sequence.dual_filter)
        | seq::ENABLE_ORDER_HINT.of(sequence.order_hint)
        | seq::ENABLE_JNT_COMP.of(sequence.jnt_comp)
        | seq::ENABLE_CDEF.of(sequence.cdef)
        | seq::MONO_CHROME.of(sequence.monochrome)
        | seq::COLOR_RANGE.of(sequence.color_range.is_full())
        | seq::SUBSAMPLING_X.of(sequence.ss_hor)
        | seq::SUBSAMPLING_Y.of(sequence.ss_ver)
        | seq::FILM_GRAIN_PARAMS_PRESENT.of(sequence.film_grain_present)
}

fn picture_fields(header: &FrameHeader) -> u32 {
    pic::FRAME_TYPE.of(header.frame_type as u32)
        | pic::SHOW_FRAME.of(header.show_frame)
        | pic::SHOWABLE_FRAME.of(header.showable_frame)
        | pic::ERROR_RESILIENT_MODE.of(header.error_resilient_mode)
        | pic::DISABLE_CDF_UPDATE.of(header.disable_cdf_update)
        | pic::ALLOW_SCREEN_CONTENT_TOOLS.of(header.allow_screen_content_tools)
        | pic::FORCE_INTEGER_MV.of(header.force_integer_mv)
        | pic::ALLOW_INTRABC.of(header.allow_intrabc)
        | pic::USE_SUPERRES.of(header.size.super_res.enabled)
        | pic::ALLOW_HIGH_PRECISION_MV.of(header.hp)
        | pic::IS_MOTION_MODE_SWITCHABLE.of(header.switchable_motion_mode)
        | pic::USE_REF_FRAME_MVS.of(header.use_ref_frame_mvs)
        | pic::DISABLE_FRAME_END_UPDATE_CDF.of(header.refresh_context == 0)
        | pic::UNIFORM_TILE_SPACING_FLAG.of(header.tiling.uniform)
        | pic::ALLOW_WARPED_MOTION.of(header.warp_motion)
}

fn segments(header: &FrameHeader) -> VASegmentationStructAV1 {
    let segmentation = &header.segmentation;
    let mut segments = VASegmentationStructAV1::zeroed();
    if segmentation.enabled == 0 {
        return segments;
    }
    segments.segment_info_fields = segment::ENABLED.of(true)
        | segment::UPDATE_MAP.of(segmentation.update_map)
        | segment::TEMPORAL_UPDATE.of(segmentation.temporal)
        | segment::UPDATE_DATA.of(segmentation.update_data);
    (segments.feature_data, segments.feature_mask) = segment_features_of_av1(&segmentation.seg_data);
    segments
}

fn set_tiles(parameters: &mut VADecPictureParameterBufferAV1, header: &FrameHeader) {
    let tiling = &header.tiling;
    parameters.tile_cols = tiling.cols;
    parameters.tile_rows = tiling.rows;
    parameters.context_update_tile_id = tiling.update;
    let columns = usize::from(tiling.cols);
    set_sizes(
        &mut parameters.width_in_sbs_minus_1,
        tiling.col_start_sb.windows(2).take(columns),
    );
    let rows = usize::from(tiling.rows);
    set_sizes(
        &mut parameters.height_in_sbs_minus_1,
        tiling.row_start_sb.windows(2).take(rows),
    );
}

/// From where each tile and the next one begin. The last of 64 is left out, as it follows from the size of the frame.
fn set_sizes<'a>(places: &mut [u16], bounds: impl Iterator<Item = &'a [u16]>) {
    for (place, bounds) in places.iter_mut().zip(bounds) {
        if let [start, end] = bounds {
            *place = end.saturating_sub(*start).saturating_sub(1);
        }
    }
}

fn set_filters(parameters: &mut VADecPictureParameterBufferAV1, header: &FrameHeader) {
    let deblocking = &header.loopfilter;
    parameters.filter_level = deblocking.level_y;
    parameters.filter_level_u = deblocking.level_u;
    parameters.filter_level_v = deblocking.level_v;
    let bits = filter::SHARPNESS_LEVEL.of(deblocking.sharpness)
        | filter::MODE_REF_DELTA_ENABLED.of(deblocking.mode_ref_delta_enabled)
        | filter::MODE_REF_DELTA_UPDATE.of(deblocking.mode_ref_delta_update);
    parameters.loop_filter_info_fields = bits as u8;
    parameters.ref_deltas = deblocking.mode_ref_deltas.ref_delta;
    parameters.mode_deltas = deblocking.mode_ref_deltas.mode_delta;

    parameters.cdef_damping_minus_3 = header.cdef.damping.saturating_sub(3);
    parameters.cdef_bits = header.cdef.n_bits;
    parameters.cdef_y_strengths = header.cdef.y_strength;
    parameters.cdef_uv_strengths = header.cdef.uv_strength;

    let [luma, blue, red] = header.restoration.r#type.map(restoration_number_of_av1);
    let [luma_log2, chroma_log2] = header.restoration.unit_size;
    let bits = restoration::YFRAME_RESTORATION_TYPE.of(luma)
        | restoration::CBFRAME_RESTORATION_TYPE.of(blue)
        | restoration::CRFRAME_RESTORATION_TYPE.of(red)
        | restoration::LR_UNIT_SHIFT.of(luma_log2.saturating_sub(SMALLEST_UNIT_LOG2))
        | restoration::LR_UV_SHIFT.of(if chroma_log2 == 0 { 0 } else { luma_log2 - chroma_log2 });
    parameters.loop_restoration_fields = bits as u16;
}

fn set_quantizers(parameters: &mut VADecPictureParameterBufferAV1, header: &FrameHeader) {
    let quantizers = &header.quant;
    parameters.base_qindex = quantizers.yac;
    parameters.y_dc_delta_q = quantizers.ydc_delta;
    parameters.u_dc_delta_q = quantizers.udc_delta;
    parameters.u_ac_delta_q = quantizers.uac_delta;
    parameters.v_dc_delta_q = quantizers.vdc_delta;
    parameters.v_ac_delta_q = quantizers.vac_delta;
    if quantizers.qm != 0 {
        let bits = matrix::USING_QMATRIX.of(true)
            | matrix::QM_Y.of(quantizers.qm_y)
            | matrix::QM_U.of(quantizers.qm_u)
            | matrix::QM_V.of(quantizers.qm_v);
        parameters.qmatrix_fields = bits as u16;
    }
}

fn tile_parameters(tile: &Tile) -> Result<VASliceParameterBufferAV1> {
    let mut parameters = VASliceParameterBufferAV1::zeroed();
    parameters.slice_data_size = u32::try_from(tile.data.len()).map_err(|_| refused("AV1 tile too large"))?;
    parameters.slice_data_flag = VA_SLICE_DATA_FLAG_ALL;
    parameters.tile_row = tile.row;
    parameters.tile_column = tile.column;
    Ok(parameters)
}

#[cfg(test)]
mod tests;
