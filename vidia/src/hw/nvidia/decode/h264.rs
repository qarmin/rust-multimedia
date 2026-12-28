//! Pictures of H.264 in the structures of NVDEC. The device reads the headers of the slices itself.

use super::{
    MOST_SURFACES,
    engine::{Find, PictureCodec},
    session::{StreamFormat, Submission},
};
use crate::{
    decoders::{
        common::{accelerated::Field, error::Result},
        h264::{PictureJob, SliceType, StoredFrame},
    },
    hw::{
        decoder::SURFACES_IN_FLIGHT,
        nvidia::ffi::{
            CUVIDH264DPBENTRY, CUVIDH264PICPARAMS, cudaVideoCodec_H264, cuvidh264_picparams_bitfield_1 as fields,
        },
        plain::Plain,
        streams::format_of_h264,
    },
};

const MACROBLOCK: u32 = 16;
/// Tells the driver that the flag next to it is set or not on purpose.
const FLAG_IS_VALID: u32 = 0b10;

pub(super) struct H264;

impl PictureCodec for H264 {
    type Job = PictureJob;

    fn format(job: &PictureJob) -> Result<StreamFormat> {
        let sequence = &job.sequence;
        Ok(StreamFormat {
            codec: cudaVideoCodec_H264,
            size: (sequence.width * MACROBLOCK, sequence.height * MACROBLOCK),
            format: format_of_h264(job)?,
            // a picture may be a reference and wait to be shown, but a stream may also keep different ones for both
            surfaces: (sequence.buffer_frames + sequence.reference_frames + SURFACES_IN_FLIGHT).min(MOST_SURFACES),
        })
    }

    fn starts_anew(job: &PictureJob) -> bool {
        job.is_idr
    }

    fn target(job: &PictureJob) -> u32 {
        job.surface
    }

    fn describe(job: &PictureJob, find: Find<'_>, submission: &mut Submission) -> Result<()> {
        let parameters = &mut submission.parameters;
        parameters.field_pic_flag = job.field.is_some().into();
        parameters.bottom_field_flag = (job.field == Some(Field::Bottom)).into();
        parameters.second_field = job.is_second_field.into();
        parameters.ref_pic_flag = job.is_reference.into();
        parameters.intra_pic_flag = job.slices.iter().all(|slice| slice.kind == SliceType::I).into();
        parameters.CodecSpecific.h264 = picture_parameters(job, find);
        job.slices.iter().try_for_each(|slice| submission.add_unit(&slice.unit))
    }
}

fn picture_parameters(job: &PictureJob, find: Find<'_>) -> CUVIDH264PICPARAMS {
    let (sequence, picture) = (&job.sequence, &job.picture);
    let mut parameters = CUVIDH264PICPARAMS::zeroed();
    parameters.log2_max_frame_num_minus4 = sequence.frame_num_bits as i32 - 4;
    parameters.pic_order_cnt_type = sequence.order_kind.into();
    parameters.log2_max_pic_order_cnt_lsb_minus4 = sequence.order_bits.saturating_sub(4) as i32;
    parameters.delta_pic_order_always_zero_flag = sequence.order_lacks_deltas.into();
    parameters.frame_mbs_only_flag = sequence.frames_only.into();
    parameters.direct_8x8_inference_flag = sequence.direct_8x8.into();
    parameters.num_ref_frames = sequence.reference_frames as i32;
    parameters.bit_depth_luma_minus8 = sequence.bit_depth - 8;
    parameters.bit_depth_chroma_minus8 = sequence.bit_depth - 8;
    let adaptive = FLAG_IS_VALID | u32::from(sequence.adaptive_fields);
    parameters.bitfield_1 = fields::MB_ADAPTIVE_FRAME_FIELD_FLAG.of(adaptive);

    parameters.entropy_coding_mode_flag = picture.uses_cabac.into();
    parameters.pic_order_present_flag = picture.has_bottom_order.into();
    [
        parameters.num_ref_idx_l0_active_minus1,
        parameters.num_ref_idx_l1_active_minus1,
    ] = picture.references.map(|count| count as i32 - 1);
    parameters.weighted_pred_flag = picture.weights_predicted.into();
    parameters.weighted_bipred_idc = picture.bidirectional_weights.into();
    parameters.pic_init_qp_minus26 = picture.quantisers[0];
    parameters.pic_init_qs_minus26 = picture.quantisers[1] as i8;
    parameters.deblocking_filter_control_present_flag = picture.controls_filter.into();
    parameters.transform_8x8_mode_flag = picture.transform_8x8.into();
    parameters.constrained_intra_pred_flag = picture.constrained_intra.into();
    [
        parameters.chroma_qp_index_offset,
        parameters.second_chroma_qp_index_offset,
    ] = picture.chroma_offsets;
    parameters.WeightScale4x4 = picture.scaling_4x4;
    parameters.WeightScale8x8 = picture.scaling_8x8;

    parameters.MbaffFrameFlag = (sequence.adaptive_fields && job.field.is_none()).into();
    parameters.ref_pic_flag = job.is_reference.into();
    parameters.frame_num = job.frame_num as i32;
    parameters.CurrFieldOrderCnt = job.orders;
    let mut references = job.references.iter();
    parameters.dpb = std::array::from_fn(|_| references.next().map_or_else(unused, |frame| stored(frame, find)));
    parameters
}

fn unused() -> CUVIDH264DPBENTRY {
    CUVIDH264DPBENTRY {
        PicIdx: -1,
        ..CUVIDH264DPBENTRY::zeroed()
    }
}

/// One that the stream lacks keeps its number, so that those behind it in the lists stay where they are.
fn stored(frame: &StoredFrame, find: Find<'_>) -> CUVIDH264DPBENTRY {
    let surface = find(frame.surface);
    let [top, bottom] = frame.fields.map(i32::from);
    CUVIDH264DPBENTRY {
        PicIdx: surface.unwrap_or(-1),
        FrameIdx: frame.index as i32,
        is_long_term: frame.is_long.into(),
        not_existing: surface.is_none().into(),
        used_for_reference: top | bottom << 1,
        FieldOrderCnt: frame.orders,
    }
}

#[cfg(test)]
mod tests;
