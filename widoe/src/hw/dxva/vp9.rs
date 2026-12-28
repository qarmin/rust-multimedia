//! Frames of VP9 for a device that reads the compressed header itself.

use super::{
    Bitstream, Find, NO_PICTURE, PictureCodec, Profile, StreamFormat, Submission, bytes_of,
    structures::{Vp9Picture, Vp9Segmentation},
};
use crate::{
    decoders::{
        common::error::Result,
        vp9::{FrameJob, FrameType},
    },
    hw::{
        decoder::{SURFACES_IN_FLIGHT, refused},
        frames::Format,
        plain::{Bits, Plain},
        streams::{filter_number_of_vp9, format_of_vp9},
    },
};

const STORED_FRAMES: u32 = 8;
/// A probability that was not sent.
const CERTAIN: u8 = 255;

mod frame {
    use super::Bits;

    pub(super) const IS_PREDICTED: Bits = Bits::new(0, 1);
    pub(super) const IS_SHOWN: Bits = Bits::new(1, 1);
    pub(super) const IS_RESILIENT: Bits = Bits::new(2, 1);
    pub(super) const SUBSAMPLING_X: Bits = Bits::new(3, 1);
    pub(super) const SUBSAMPLING_Y: Bits = Bits::new(4, 1);
    pub(super) const SAVES_CONTEXT: Bits = Bits::new(6, 1);
    pub(super) const KEEPS_CONTEXT: Bits = Bits::new(7, 1);
    pub(super) const IS_INTRA_ONLY: Bits = Bits::new(8, 1);
    pub(super) const CONTEXT: Bits = Bits::new(9, 2);
    pub(super) const RESET: Bits = Bits::new(11, 2);
    pub(super) const HIGH_PRECISION: Bits = Bits::new(13, 1);
}

mod control {
    use super::Bits;

    pub(super) const HAS_DELTAS: Bits = Bits::new(0, 1);
    pub(super) const UPDATES_DELTAS: Bits = Bits::new(1, 1);
    pub(super) const USES_PREVIOUS_MOTION: Bits = Bits::new(2, 1);
}

mod segments {
    use super::Bits;

    pub(super) const ENABLED: Bits = Bits::new(0, 1);
    pub(super) const UPDATES_MAP: Bits = Bits::new(1, 1);
    pub(super) const PREDICTS_MAP: Bits = Bits::new(2, 1);
    pub(super) const IS_ABSOLUTE: Bits = Bits::new(3, 1);
}

pub(crate) struct Vp9;

impl PictureCodec for Vp9 {
    type Job = FrameJob;

    fn format(job: &FrameJob) -> Result<StreamFormat> {
        let format = format_of_vp9(job)?;
        Ok(StreamFormat {
            profile: match format {
                Format::Nv12 => Profile::Vp9Profile0,
                Format::P010 => Profile::Vp9Profile2,
            },
            size: (job.width, job.height),
            format,
            surfaces: (STORED_FRAMES + SURFACES_IN_FLIGHT) as usize,
        })
    }

    fn starts_anew(job: &FrameJob) -> bool {
        job.kind == FrameType::Key
    }

    fn target(job: &FrameJob) -> u32 {
        job.surface
    }

    fn describe(job: &FrameJob, find: Find<'_>, report: u32) -> Result<Submission> {
        let parameters = picture_parameters(job, find, report)?;
        let mut stream = Bitstream::default();
        stream.add(&[], &job.data)?;
        Ok(Submission {
            parameters: bytes_of(&[parameters]),
            matrices: None,
            slices: stream.short_slices(),
            data: stream.into_data(),
        })
    }
}

fn picture_parameters(job: &FrameJob, find: Find<'_>, report: u32) -> Result<Vp9Picture> {
    let stored = job.stored.map(|stored| stored.and_then(find));
    let references = job.references.map(|slot| stored.get(slot).copied().flatten());
    if job.kind == FrameType::Inter && references.contains(&None) {
        return Err(refused("VP9 without its reference frames"));
    }
    let coded = &job.coded;
    let mut parameters = Vp9Picture::zeroed();
    parameters.current = find(job.surface).ok_or_else(|| refused("no surface"))?;
    parameters.profile = job.profile;
    let bits = frame::IS_PREDICTED.of(job.kind != FrameType::Key)
        | frame::IS_SHOWN.of(job.is_shown)
        | frame::IS_RESILIENT.of(job.is_resilient)
        | frame::SUBSAMPLING_X.of(true)
        | frame::SUBSAMPLING_Y.of(true)
        | frame::SAVES_CONTEXT.of(job.saves_context)
        | frame::KEEPS_CONTEXT.of(!job.adapts_context)
        | frame::IS_INTRA_ONLY.of(job.kind == FrameType::Intra)
        | frame::CONTEXT.of(job.context as u32)
        | frame::RESET.of(job.reset)
        | frame::HIGH_PRECISION.of(job.high_precision);
    parameters.flags = bits as u16;
    parameters.width = job.width;
    parameters.height = job.height;
    parameters.bit_depth_luma_minus_8 = job.bit_depth - 8;
    parameters.bit_depth_chroma_minus_8 = job.bit_depth - 8;
    parameters.filter = filter_number_of_vp9(job.interpolation) as u8;
    parameters.stored = stored.map(|surface| surface.unwrap_or(NO_PICTURE));
    // all frames of a decoder have one size, as another one is only taken at key frames
    parameters.stored_widths = stored.map(|surface| surface.map_or(0, |_| job.width));
    parameters.stored_heights = stored.map(|surface| surface.map_or(0, |_| job.height));
    parameters.references = references.map(|surface| surface.unwrap_or(NO_PICTURE));
    let [last, golden, alternate] = job.sign_bias.map(i8::from);
    parameters.sign_bias = [0, last, golden, alternate];
    parameters.filter_level = job.filter_level as i8;
    parameters.filter_sharpness = job.filter_sharpness as i8;
    let has_deltas = coded.filter_deltas.is_some();
    let bits = control::HAS_DELTAS.of(has_deltas)
        | control::UPDATES_DELTAS.of(has_deltas)
        | control::USES_PREVIOUS_MOTION.of(job.uses_previous_motion);
    parameters.control = bits as u8;
    if let Some((of_references, of_modes)) = coded.filter_deltas {
        parameters.reference_deltas = of_references;
        parameters.mode_deltas = of_modes;
    }
    parameters.quantizer = coded.quantizer.into();
    parameters.quantizer_deltas = coded.quantizer_deltas.map(|delta| delta as i8);
    if job.is_segmented {
        parameters.segmentation = segmentation(job);
    }
    parameters.log2_tile_columns = job.tile_columns_log2 as u8;
    parameters.log2_tile_rows = job.tile_rows_log2 as u8;
    let too_large = |_| refused("VP9 frame header too large");
    parameters.header_size = u16::try_from(job.header_size).map_err(too_large)?;
    parameters.compressed_size = u16::try_from(job.compressed_size).map_err(too_large)?;
    parameters.report = report;
    Ok(parameters)
}

fn segmentation(job: &FrameJob) -> Vp9Segmentation {
    let features = &job.coded.features;
    let prediction = job.map.and_then(|map| map.prediction);
    let bits = segments::ENABLED.of(true)
        | segments::UPDATES_MAP.of(job.map.is_some())
        | segments::PREDICTS_MAP.of(prediction.is_some())
        | segments::IS_ABSOLUTE.of(job.coded.is_absolute);
    let mask = |features: &[Option<i16>; 4]| {
        let is_used = features.iter().rev();
        is_used.fold(0, |mask, value| mask << 1 | u8::from(value.is_some()))
    };
    Vp9Segmentation {
        flags: bits as u8,
        tree: job.map.map_or([CERTAIN; 7], |map| map.tree),
        prediction: prediction.unwrap_or([CERTAIN; 3]),
        features: features.map(|features| features.map(Option::unwrap_or_default)),
        masks: features.each_ref().map(mask),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{decoders::vp9::MapFacts, hw::jobs::vp9::job};

    fn find(number: u32) -> Option<u8> {
        (number < 50).then_some(number as u8 + 10)
    }

    // the fields are copied out, as the structure is packed
    #[test]
    fn header_reaches_its_fields() {
        let mut job = job();
        job.coded.filter_deltas = Some(([1, 0, -1, -1], [0; 2]));
        job.coded.quantizer_deltas = [-2, 3, 0];
        let parameters = picture_parameters(&job, &find, 4).unwrap();
        assert_eq!({ parameters.references }, [11, 12, 14]);
        assert_eq!({ parameters.stored }, [11, 12, 0xFF, 14, 0xFF, 0xFF, 0xFF, 0xFF]);
        assert_eq!({ parameters.stored_widths }, [1920, 1920, 0, 1920, 0, 0, 0, 0]);
        assert_eq!({ parameters.sign_bias }, [0, 0, 0, 1]);
        assert_eq!({ parameters.reference_deltas }, [1, 0, -1, -1]);
        assert_eq!({ parameters.quantizer }, 40);
        assert_eq!({ parameters.quantizer_deltas }, [-2, 3, 0]);
        assert_eq!(({ parameters.header_size }, { parameters.compressed_size }), (2, 3));
        assert_eq!(({ parameters.control }, { parameters.report }), (0b111, 4));
        let expected = frame::IS_PREDICTED.of(true)
            | frame::IS_SHOWN.of(true)
            | frame::SUBSAMPLING_X.of(true)
            | frame::SUBSAMPLING_Y.of(true)
            | frame::SAVES_CONTEXT.of(true)
            | frame::CONTEXT.of(1_u32)
            | frame::HIGH_PRECISION.of(true);
        assert_eq!(u32::from({ parameters.flags }), expected);
    }

    #[test]
    fn segments_are_told_as_they_are_coded() {
        let mut job = job();
        job.is_segmented = true;
        job.map = Some(MapFacts {
            tree: [1, 2, 3, 4, 5, 6, 7],
            prediction: None,
        });
        job.coded.features[2] = [Some(-9), None, Some(3), Some(0)];
        let segments = segmentation(&job);
        assert_eq!(({ segments.flags }, { segments.prediction }), (0b11, [255; 3]));
        assert_eq!({ segments.features }[2], [-9, 0, 3, 0]);
        assert_eq!({ segments.masks }, [0, 0, 0b1101, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn a_lost_reference_is_refused() {
        let mut job = job();
        job.stored[1] = None;
        picture_parameters(&job, &find, 1).map(drop).unwrap_err();
        job.kind = FrameType::Intra;
        picture_parameters(&job, &find, 1).unwrap();
    }
}
