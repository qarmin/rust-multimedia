//! Frames of VP9 in the structures of NVDEC.

use super::{
    engine::{Find, PictureCodec},
    session::{StreamFormat, Submission},
};
use crate::{
    decoders::{
        common::error::Result,
        vp9::{FrameJob, FrameType},
    },
    hw::{
        decoder::{SURFACES_IN_FLIGHT, refused},
        nvidia::ffi::{
            CUVIDVP9PICPARAMS, cudaVideoCodec_VP9, cuvidvp9_picparams_bitfield_1 as frame,
            cuvidvp9_picparams_bitfield_2 as segmentation,
        },
        plain::Plain,
        streams::{filter_number_of_vp9, format_of_vp9},
    },
};

const STORED_FRAMES: u32 = 8;
/// A probability that was not sent.
const CERTAIN: u8 = 255;
/// Marks a stored frame that there is not.
const NO_SURFACE: u8 = 0xFF;

pub(super) struct Vp9;

impl PictureCodec for Vp9 {
    type Job = FrameJob;

    fn format(job: &FrameJob) -> Result<StreamFormat> {
        Ok(StreamFormat {
            codec: cudaVideoCodec_VP9,
            size: (job.width, job.height),
            format: format_of_vp9(job)?,
            surfaces: STORED_FRAMES + SURFACES_IN_FLIGHT,
        })
    }

    fn starts_anew(job: &FrameJob) -> bool {
        job.kind == FrameType::Key
    }

    fn target(job: &FrameJob) -> u32 {
        job.surface
    }

    fn describe(job: &FrameJob, find: Find<'_>, submission: &mut Submission) -> Result<()> {
        let parameters = &mut submission.parameters;
        parameters.ref_pic_flag = 1;
        parameters.intra_pic_flag = (job.kind != FrameType::Inter).into();
        parameters.CodecSpecific.vp9 = picture_parameters(job, find)?;
        submission.add_frame(&job.data)
    }
}

fn picture_parameters(job: &FrameJob, find: Find<'_>) -> Result<CUVIDVP9PICPARAMS> {
    let surfaces = job.references.map(|slot| {
        let number = job.stored.get(slot).copied().flatten()?;
        find(number).map(|surface| surface as u8)
    });
    if job.kind == FrameType::Inter && surfaces.contains(&None) {
        return Err(refused("VP9 without its reference frames"));
    }
    let coded = &job.coded;
    let prediction = job.map.and_then(|map| map.prediction);
    let mut parameters = CUVIDVP9PICPARAMS::zeroed();
    parameters.width = job.width;
    parameters.height = job.height;
    [parameters.LastRefIdx, parameters.GoldenRefIdx, parameters.AltRefIdx] =
        surfaces.map(|surface| surface.unwrap_or(NO_SURFACE));
    let bits = frame::PROFILE.of(job.profile)
        | frame::FRAMECONTEXTIDX.of(job.context as u32)
        | frame::FRAMETYPE.of(job.kind != FrameType::Key)
        | frame::SHOWFRAME.of(job.is_shown)
        | frame::ERRORRESILIENT.of(job.is_resilient)
        | frame::FRAMEPARALLELDECODING.of(!job.adapts_context)
        | frame::SUBSAMPLINGX.of(true)
        | frame::SUBSAMPLINGY.of(true)
        | frame::INTRAONLY.of(job.kind == FrameType::Intra)
        | frame::ALLOW_HIGH_PRECISION_MV.of(job.high_precision)
        | frame::REFRESHENTROPYPROBS.of(job.saves_context);
    parameters.bitfield_1 = bits as u16;
    let [last, golden, alternate] = job.sign_bias.map(u8::from);
    parameters.refFrameSignBias = [0, last, golden, alternate];
    parameters.bitDepthMinus8Luma = job.bit_depth - 8;
    parameters.bitDepthMinus8Chroma = job.bit_depth - 8;
    parameters.loopFilterLevel = job.filter_level;
    parameters.loopFilterSharpness = job.filter_sharpness;
    parameters.log2_tile_columns = job.tile_columns_log2 as u8;
    parameters.log2_tile_rows = job.tile_rows_log2 as u8;
    if let Some((of_references, of_modes)) = coded.filter_deltas {
        parameters.modeRefLfEnabled = 1;
        parameters.mbRefLfDelta = of_references.map(|delta| i32::from(delta).cast_unsigned());
        parameters.mbModeLfDelta = of_modes.map(|delta| i32::from(delta).cast_unsigned());
    }
    let bits = segmentation::SEGMENTENABLED.of(job.is_segmented)
        | segmentation::SEGMENTMAPUPDATE.of(job.map.is_some())
        | segmentation::SEGMENTMAPTEMPORALUPDATE.of(prediction.is_some())
        | segmentation::SEGMENTFEATUREMODE.of(coded.is_absolute);
    parameters.bitfield_2 = bits as u8;
    parameters.segmentFeatureEnable = coded
        .features
        .map(|features| features.map(|value| value.is_some().into()));
    parameters.segmentFeatureData = coded.features.map(|features| features.map(Option::unwrap_or_default));
    parameters.mb_segment_tree_probs = job.map.map_or([CERTAIN; 7], |map| map.tree);
    parameters.segment_pred_probs = prediction.unwrap_or([CERTAIN; 3]);
    parameters.qpYAc = coded.quantizer.into();
    [parameters.qpYDc, parameters.qpChDc, parameters.qpChAc] = coded.quantizer_deltas;
    parameters.activeRefIdx = job.references.map(|slot| slot as u32);
    parameters.resetFrameContext = job.reset.into();
    parameters.mcomp_filter_type = filter_number_of_vp9(job.interpolation);
    let too_large = |_| refused("VP9 frame header too large");
    parameters.frameTagSize = u32::try_from(job.header_size).map_err(too_large)?;
    parameters.offsetToDctParts = u32::try_from(job.compressed_size).map_err(too_large)?;
    Ok(parameters)
}

#[cfg(test)]
mod tests;
