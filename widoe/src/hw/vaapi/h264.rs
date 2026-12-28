//! Pictures of H.264 in the structures of libva.

use super::{
    display::Commands,
    engine::{PictureCodec, StreamFormat},
    ffi::{
        VA_INVALID_SURFACE, VA_PICTURE_H264_BOTTOM_FIELD, VA_PICTURE_H264_INVALID, VA_PICTURE_H264_LONG_TERM_REFERENCE,
        VA_PICTURE_H264_SHORT_TERM_REFERENCE, VA_PICTURE_H264_TOP_FIELD, VA_SLICE_DATA_FLAG_ALL, VAIQMatrixBufferH264,
        VAIQMatrixBufferType, VAPictureH264, VAPictureParameterBufferH264, VAPictureParameterBufferType, VAProfile,
        VAProfileH264ConstrainedBaseline, VAProfileH264High, VAProfileH264High10, VAProfileH264Main,
        VASliceDataBufferType, VASliceParameterBufferH264, VASliceParameterBufferType, VASurfaceID,
        picture_parameter_buffer_h264_pic_fields as pic, picture_parameter_buffer_h264_seq_fields as seq,
    },
};
use crate::{
    decoders::{
        common::{accelerated::Field, error::Result},
        h264::{ListEntry, PictureJob, SliceJob, SliceType, SliceWeights, StoredFrame},
    },
    hw::{
        decoder::{SURFACES_IN_FLIGHT, refused},
        frames::Format,
        plain::Plain,
        streams::{FIRST_H264_LEVEL_OF_LARGE_BLOCKS, format_of_h264},
    },
};

/// Every one covers those before it.
pub(super) const PROFILES: &[VAProfile] = &[VAProfileH264ConstrainedBaseline, VAProfileH264Main, VAProfileH264High];
pub(super) const DEEP_PROFILES: &[VAProfile] = &[VAProfileH264High10];

/// `profile_idc`
const BASELINE: u8 = 66;
const MAIN: u8 = 77;

const MACROBLOCK: u32 = 16;

pub(super) struct H264;

type Find<'a> = &'a dyn Fn(u32) -> Option<VASurfaceID>;

impl PictureCodec for H264 {
    type Job = PictureJob;

    fn format(job: &PictureJob) -> Result<StreamFormat> {
        let sequence = &job.sequence;
        let format = format_of_h264(job)?;
        let profiles = match (format, sequence.profile) {
            (Format::P010, _) => DEEP_PROFILES,
            (Format::Nv12, BASELINE) => PROFILES,
            (Format::Nv12, MAIN) => PROFILES.get(1..).unwrap_or_default(),
            (Format::Nv12, _) => PROFILES.get(2..).unwrap_or_default(),
        };
        Ok(StreamFormat {
            profiles,
            size: (sequence.width * MACROBLOCK, sequence.height * MACROBLOCK),
            format,
            is_progressive: sequence.frames_only,
            // a picture may be a reference and wait to be shown, but a stream may also keep different ones for both
            surfaces: (sequence.buffer_frames + sequence.reference_frames + SURFACES_IN_FLIGHT) as usize,
        })
    }

    fn starts_anew(job: &PictureJob) -> bool {
        job.is_idr
    }

    fn target(job: &PictureJob) -> u32 {
        job.surface
    }

    fn describe(job: &PictureJob, find: Find<'_>, commands: &mut Commands<'_>) -> Result<()> {
        let target = find(job.surface).ok_or_else(|| refused("no surface"))?;
        commands.add(VAPictureParameterBufferType, &picture_parameters(job, target, find))?;
        let mut matrices = VAIQMatrixBufferH264::zeroed();
        matrices.ScalingList4x4 = job.picture.scaling_4x4;
        matrices.ScalingList8x8 = job.picture.scaling_8x8;
        commands.add(VAIQMatrixBufferType, &matrices)?;
        let substitute = job.references.iter().rev().find_map(|frame| find(frame.surface));
        for slice in &job.slices {
            commands.add(VASliceParameterBufferType, &slice_parameters(slice, substitute, find)?)?;
            commands.add_bytes(VASliceDataBufferType, &slice.unit)?;
        }
        Ok(())
    }
}

fn picture_parameters(job: &PictureJob, target: VASurfaceID, find: Find<'_>) -> VAPictureParameterBufferH264 {
    let (sequence, picture) = (&job.sequence, &job.picture);
    let mut parameters = VAPictureParameterBufferH264::zeroed();
    parameters.CurrPic = VAPictureH264 {
        picture_id: target,
        frame_idx: job.frame_num,
        flags: job.field.map_or(0, flag_of),
        TopFieldOrderCnt: job.orders[0],
        BottomFieldOrderCnt: job.orders[1],
        ..VAPictureH264::zeroed()
    };
    parameters.ReferenceFrames = [no_picture(); 16];
    let known = job
        .references
        .iter()
        .filter_map(|frame| Some((frame, find(frame.surface)?)));
    for (place, (frame, surface)) in parameters.ReferenceFrames.iter_mut().zip(known) {
        let flags = match frame.fields {
            [true, false] => VA_PICTURE_H264_TOP_FIELD,
            [false, true] => VA_PICTURE_H264_BOTTOM_FIELD,
            _ => 0,
        };
        *place = reference(frame, surface, flags);
    }
    parameters.picture_width_in_mbs_minus1 = (sequence.width - 1) as u16;
    parameters.picture_height_in_mbs_minus1 = (sequence.height - 1) as u16;
    parameters.bit_depth_luma_minus8 = sequence.bit_depth - 8;
    parameters.bit_depth_chroma_minus8 = sequence.bit_depth - 8;
    parameters.num_ref_frames = sequence.reference_frames as u8;
    let has_large_blocks = sequence.level >= FIRST_H264_LEVEL_OF_LARGE_BLOCKS;
    parameters.seq_fields = seq::CHROMA_FORMAT_IDC.of(1_u32)
        | seq::GAPS_IN_FRAME_NUM_VALUE_ALLOWED_FLAG.of(sequence.allows_gaps)
        | seq::FRAME_MBS_ONLY_FLAG.of(sequence.frames_only)
        | seq::MB_ADAPTIVE_FRAME_FIELD_FLAG.of(sequence.adaptive_fields)
        | seq::DIRECT_8X8_INFERENCE_FLAG.of(sequence.direct_8x8)
        | seq::MINLUMABIPREDSIZE8X8.of(has_large_blocks)
        | seq::LOG2_MAX_FRAME_NUM_MINUS4.of(sequence.frame_num_bits - 4)
        | seq::PIC_ORDER_CNT_TYPE.of(sequence.order_kind)
        | seq::LOG2_MAX_PIC_ORDER_CNT_LSB_MINUS4.of(sequence.order_bits.saturating_sub(4))
        | seq::DELTA_PIC_ORDER_ALWAYS_ZERO_FLAG.of(sequence.order_lacks_deltas);
    [
        parameters.pic_init_qp_minus26,
        parameters.pic_init_qs_minus26,
        parameters.chroma_qp_index_offset,
        parameters.second_chroma_qp_index_offset,
    ] = [
        picture.quantisers[0],
        picture.quantisers[1],
        picture.chroma_offsets[0],
        picture.chroma_offsets[1],
    ]
    .map(|value| value as i8);
    parameters.pic_fields = pic::ENTROPY_CODING_MODE_FLAG.of(picture.uses_cabac)
        | pic::WEIGHTED_PRED_FLAG.of(picture.weights_predicted)
        | pic::WEIGHTED_BIPRED_IDC.of(picture.bidirectional_weights)
        | pic::TRANSFORM_8X8_MODE_FLAG.of(picture.transform_8x8)
        | pic::FIELD_PIC_FLAG.of(job.field.is_some())
        | pic::CONSTRAINED_INTRA_PRED_FLAG.of(picture.constrained_intra)
        | pic::PIC_ORDER_PRESENT_FLAG.of(picture.has_bottom_order)
        | pic::DEBLOCKING_FILTER_CONTROL_PRESENT_FLAG.of(picture.controls_filter)
        | pic::REFERENCE_PIC_FLAG.of(job.is_reference);
    parameters.frame_num = job.frame_num as u16;
    parameters
}

const fn flag_of(field: Field) -> u32 {
    match field {
        Field::Top => VA_PICTURE_H264_TOP_FIELD,
        Field::Bottom => VA_PICTURE_H264_BOTTOM_FIELD,
    }
}

fn no_picture() -> VAPictureH264 {
    VAPictureH264 {
        picture_id: VA_INVALID_SURFACE,
        flags: VA_PICTURE_H264_INVALID,
        ..VAPictureH264::zeroed()
    }
}

fn reference(frame: &StoredFrame, surface: VASurfaceID, fields: u32) -> VAPictureH264 {
    let mark = if frame.is_long {
        VA_PICTURE_H264_LONG_TERM_REFERENCE
    } else {
        VA_PICTURE_H264_SHORT_TERM_REFERENCE
    };
    VAPictureH264 {
        picture_id: surface,
        frame_idx: frame.index,
        flags: mark | fields,
        TopFieldOrderCnt: frame.orders[0],
        BottomFieldOrderCnt: frame.orders[1],
        ..VAPictureH264::zeroed()
    }
}

/// `substitute` takes the place of pictures that the stream lacks.
fn slice_parameters(
    slice: &SliceJob,
    substitute: Option<VASurfaceID>,
    find: Find<'_>,
) -> Result<VASliceParameterBufferH264> {
    let too_large = |_| refused("H.264 slice header or data too large");
    let mut parameters = VASliceParameterBufferH264::zeroed();
    parameters.slice_data_size = u32::try_from(slice.unit.len()).map_err(too_large)?;
    parameters.slice_data_flag = VA_SLICE_DATA_FLAG_ALL;
    parameters.slice_data_bit_offset = u16::try_from(slice.data_position).map_err(too_large)?;
    parameters.first_mb_in_slice = u16::try_from(slice.first_macroblock).map_err(too_large)?;
    parameters.slice_type = match slice.kind {
        SliceType::P => 0,
        SliceType::B => 1,
        SliceType::I => 2,
    };
    parameters.direct_spatial_mv_pred_flag = slice.direct_spatial.into();
    let [first, second] = &slice.lists;
    parameters.num_ref_idx_l0_active_minus1 = first.len().saturating_sub(1) as u8;
    parameters.num_ref_idx_l1_active_minus1 = second.len().saturating_sub(1) as u8;
    parameters.cabac_init_idc = slice.cabac_init;
    parameters.slice_qp_delta = slice.quantiser_change as i8;
    parameters.disable_deblocking_filter_idc = slice.filter;
    parameters.slice_alpha_c0_offset_div2 = slice.filter_offsets[0] as i8;
    parameters.slice_beta_offset_div2 = slice.filter_offsets[1] as i8;
    parameters.RefPicList0 = list(first, substitute, find)?;
    parameters.RefPicList1 = list(second, substitute, find)?;
    if let Some(weights) = &slice.weights {
        add_weights(&mut parameters, weights);
    }
    Ok(parameters)
}

fn list(entries: &[ListEntry], substitute: Option<VASurfaceID>, find: Find<'_>) -> Result<[VAPictureH264; 32]> {
    let mut list = [no_picture(); 32];
    for (place, entry) in list.iter_mut().zip(entries) {
        let surface = find(entry.frame.surface)
            .or(substitute)
            .ok_or_else(|| refused("H.264 without its reference pictures"))?;
        *place = reference(&entry.frame, surface, entry.field.map_or(0, flag_of));
    }
    Ok(list)
}

fn add_weights(parameters: &mut VASliceParameterBufferH264, weights: &SliceWeights) {
    parameters.luma_log2_weight_denom = weights.shifts[0] as u8;
    parameters.chroma_log2_weight_denom = weights.shifts[1] as u8;
    let [first, second] = &weights.lists;
    parameters.luma_weight_l0_flag = u8::from(!first.is_empty());
    parameters.chroma_weight_l0_flag = parameters.luma_weight_l0_flag;
    copy_weights(
        first,
        (&mut parameters.luma_weight_l0, &mut parameters.luma_offset_l0),
        (&mut parameters.chroma_weight_l0, &mut parameters.chroma_offset_l0),
    );
    parameters.luma_weight_l1_flag = u8::from(!second.is_empty());
    parameters.chroma_weight_l1_flag = parameters.luma_weight_l1_flag;
    copy_weights(
        second,
        (&mut parameters.luma_weight_l1, &mut parameters.luma_offset_l1),
        (&mut parameters.chroma_weight_l1, &mut parameters.chroma_offset_l1),
    );
}

/// Weights and offsets of the pictures of a list.
type Places<'a, T> = (&'a mut [T; 32], &'a mut [T; 32]);

fn copy_weights(list: &[[(i32, i32); 3]], luma: Places<'_, i16>, chroma: Places<'_, [i16; 2]>) {
    let luma = luma.0.iter_mut().zip(luma.1);
    let chroma = chroma.0.iter_mut().zip(chroma.1);
    for ((planes, (weight, offset)), (chroma_weight, chroma_offset)) in list.iter().zip(luma).zip(chroma) {
        let [of_luma, blue, red] = planes.map(|(weight, offset)| (weight as i16, offset as i16));
        (*weight, *offset) = of_luma;
        *chroma_weight = [blue.0, red.0];
        *chroma_offset = [blue.1, red.1];
    }
}

#[cfg(test)]
mod tests;
