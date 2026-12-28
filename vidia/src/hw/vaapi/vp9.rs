//! Frames of VP9 in the structures of libva.

use super::{
    display::Commands,
    engine::{PictureCodec, StreamFormat},
    ffi::{
        VA_INVALID_SURFACE, VA_SLICE_DATA_FLAG_ALL, VADecPictureParameterBufferVP9, VAPictureParameterBufferType,
        VAProfile, VAProfileVP9Profile0, VAProfileVP9Profile2, VASegmentParameterVP9, VASliceDataBufferType,
        VASliceParameterBufferType, VASliceParameterBufferVP9, VASurfaceID,
        dec_picture_parameter_buffer_vp9_pic_fields as pic, segment_parameter_vp9_segment_flags as flags,
    },
};
use crate::{
    decoders::{
        common::error::Result,
        vp9::{FrameJob, FrameType, SegmentFacts},
    },
    hw::{
        decoder::refused,
        frames::Format,
        plain::Plain,
        streams::{filter_number_of_vp9, format_of_vp9},
    },
};

pub(super) const PROFILES: &[VAProfile] = &[VAProfileVP9Profile0];
pub(super) const DEEP_PROFILES: &[VAProfile] = &[VAProfileVP9Profile2];

/// Eight stored frames, one that is being decoded and those that wait to be copied.
const SURFACES: usize = 13;
/// A probability that was not sent.
const CERTAIN: u8 = 255;

pub(super) struct Vp9;

type Find<'a> = &'a dyn Fn(u32) -> Option<VASurfaceID>;

impl PictureCodec for Vp9 {
    type Job = FrameJob;

    fn format(job: &FrameJob) -> Result<StreamFormat> {
        let format = format_of_vp9(job)?;
        Ok(StreamFormat {
            profiles: match format {
                Format::Nv12 => PROFILES,
                Format::P010 => DEEP_PROFILES,
            },
            size: (job.width, job.height),
            format,
            is_progressive: true,
            surfaces: SURFACES,
        })
    }

    fn starts_anew(job: &FrameJob) -> bool {
        job.kind == FrameType::Key
    }

    fn target(job: &FrameJob) -> u32 {
        job.surface
    }

    fn describe(job: &FrameJob, find: Find<'_>, commands: &mut Commands<'_>) -> Result<()> {
        commands.add(VAPictureParameterBufferType, &picture_parameters(job, find)?)?;
        commands.add(VASliceParameterBufferType, &slice_parameters(job)?)?;
        commands.add_bytes(VASliceDataBufferType, &job.data)
    }
}

fn picture_parameters(job: &FrameJob, find: Find<'_>) -> Result<VADecPictureParameterBufferVP9> {
    let mut parameters = VADecPictureParameterBufferVP9::zeroed();
    parameters.frame_width = u16::try_from(job.width).map_err(|_| refused("VP9 frames too large"))?;
    parameters.frame_height = u16::try_from(job.height).map_err(|_| refused("VP9 frames too large"))?;
    parameters.reference_frames = job
        .stored
        .map(|stored| stored.and_then(find).unwrap_or(VA_INVALID_SURFACE));
    let is_there = |&slot: &usize| {
        parameters
            .reference_frames
            .get(slot)
            .is_some_and(|&surface| surface != VA_INVALID_SURFACE)
    };
    if job.kind == FrameType::Inter && !job.references.iter().all(is_there) {
        return Err(refused("VP9 without its reference frames"));
    }
    let [last, golden, alternate] = job.references.map(|slot| slot as u32);
    let [last_bias, golden_bias, alternate_bias] = job.sign_bias;
    let prediction = job.map.and_then(|map| map.prediction);
    parameters.pic_fields = pic::SUBSAMPLING_X.of(true)
        | pic::SUBSAMPLING_Y.of(true)
        | pic::FRAME_TYPE.of(job.kind != FrameType::Key)
        | pic::SHOW_FRAME.of(job.is_shown)
        | pic::ERROR_RESILIENT_MODE.of(job.is_resilient)
        | pic::INTRA_ONLY.of(job.kind == FrameType::Intra)
        | pic::ALLOW_HIGH_PRECISION_MV.of(job.high_precision)
        | pic::MCOMP_FILTER_TYPE.of(filter_number_of_vp9(job.interpolation))
        | pic::FRAME_PARALLEL_DECODING_MODE.of(!job.adapts_context)
        | pic::RESET_FRAME_CONTEXT.of(job.reset)
        | pic::REFRESH_FRAME_CONTEXT.of(job.saves_context)
        | pic::FRAME_CONTEXT_IDX.of(job.context as u32)
        | pic::SEGMENTATION_ENABLED.of(job.is_segmented)
        | pic::SEGMENTATION_TEMPORAL_UPDATE.of(prediction.is_some())
        | pic::SEGMENTATION_UPDATE_MAP.of(job.map.is_some())
        | pic::LAST_REF_FRAME.of(last)
        | pic::LAST_REF_FRAME_SIGN_BIAS.of(last_bias)
        | pic::GOLDEN_REF_FRAME.of(golden)
        | pic::GOLDEN_REF_FRAME_SIGN_BIAS.of(golden_bias)
        | pic::ALT_REF_FRAME.of(alternate)
        | pic::ALT_REF_FRAME_SIGN_BIAS.of(alternate_bias)
        | pic::LOSSLESS_FLAG.of(job.is_lossless);
    parameters.filter_level = job.filter_level;
    parameters.sharpness_level = job.filter_sharpness;
    parameters.log2_tile_rows = job.tile_rows_log2 as u8;
    parameters.log2_tile_columns = job.tile_columns_log2 as u8;
    let too_large = |_| refused("VP9 frame header too large");
    parameters.frame_header_length_in_bytes = u8::try_from(job.header_size).map_err(too_large)?;
    parameters.first_partition_size = u16::try_from(job.compressed_size).map_err(too_large)?;
    parameters.mb_segment_tree_probs = job.map.map_or([CERTAIN; 7], |map| map.tree);
    parameters.segment_pred_probs = prediction.unwrap_or([CERTAIN; 3]);
    parameters.profile = job.profile;
    parameters.bit_depth = job.bit_depth;
    Ok(parameters)
}

fn slice_parameters(job: &FrameJob) -> Result<VASliceParameterBufferVP9> {
    let mut parameters = VASliceParameterBufferVP9::zeroed();
    parameters.slice_data_size = u32::try_from(job.data.len()).map_err(|_| refused("VP9 frame too large"))?;
    parameters.slice_data_flag = VA_SLICE_DATA_FLAG_ALL;
    let count = if job.is_segmented { job.segments.len() } else { 1 };
    for (place, segment) in parameters.seg_param.iter_mut().zip(&job.segments).take(count) {
        *place = segment_parameters(segment);
    }
    Ok(parameters)
}

fn segment_parameters(segment: &SegmentFacts) -> VASegmentParameterVP9 {
    let [[luma_dc, luma_ac], [chroma_dc, chroma_ac]] = segment.quantizers.map(|plane| plane.map(|scale| scale as i16));
    let mut parameters = VASegmentParameterVP9::zeroed();
    let bits = flags::SEGMENT_REFERENCE_ENABLED.of(segment.reference.is_some())
        | flags::SEGMENT_REFERENCE.of(segment.reference.unwrap_or(0))
        | flags::SEGMENT_REFERENCE_SKIPPED.of(segment.skips);
    parameters.segment_flags = bits as u16;
    parameters.filter_level = segment.levels;
    parameters.luma_ac_quant_scale = luma_ac;
    parameters.luma_dc_quant_scale = luma_dc;
    parameters.chroma_ac_quant_scale = chroma_ac;
    parameters.chroma_dc_quant_scale = chroma_dc;
    parameters
}

#[cfg(test)]
mod tests;
