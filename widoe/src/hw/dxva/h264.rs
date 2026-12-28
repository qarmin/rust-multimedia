//! Pictures of H.264 for a device that reads the headers of the slices itself.

use super::{
    Bitstream, Find, NO_PICTURE, PictureCodec, Profile, StreamFormat, Submission, bytes_of,
    structures::{H264Matrices, H264Picture},
};
use crate::{
    decoders::{
        common::{accelerated::Field, error::Result},
        h264::{PictureJob, SliceType, StoredFrame},
    },
    hw::{
        decoder::{SURFACES_IN_FLIGHT, refused},
        frames::Format,
        plain::{Bits, Plain},
        scans::zigzag,
        streams::{FIRST_H264_LEVEL_OF_LARGE_BLOCKS, format_of_h264},
    },
};

const MACROBLOCK: u32 = 16;
/// The program keeps to all updates of the specification.
const GENERATION: u16 = 3;
/// Next to the index of a surface: a long-term reference, or the bottom field of the current picture.
const ASSOCIATED: u8 = 0x80;

const FIELD_PICTURE: Bits = Bits::new(0, 1);
const ADAPTIVE_FIELDS: Bits = Bits::new(1, 1);
const CHROMA_FORMAT: Bits = Bits::new(4, 2);
const IS_REFERENCE: Bits = Bits::new(6, 1);
const CONSTRAINED_INTRA: Bits = Bits::new(7, 1);
const WEIGHTS_PREDICTED: Bits = Bits::new(8, 1);
const BIDIRECTIONAL_WEIGHTS: Bits = Bits::new(9, 2);
const CONSECUTIVE_MACROBLOCKS: Bits = Bits::new(11, 1);
const FRAMES_ONLY: Bits = Bits::new(12, 1);
const TRANSFORM_8X8: Bits = Bits::new(13, 1);
const LARGE_BLOCKS: Bits = Bits::new(14, 1);
const IS_INTRA: Bits = Bits::new(15, 1);

pub(crate) struct H264;

impl PictureCodec for H264 {
    type Job = PictureJob;

    fn format(job: &PictureJob) -> Result<StreamFormat> {
        let sequence = &job.sequence;
        let format = format_of_h264(job)?;
        if format != Format::Nv12 {
            return Err(refused("DXVA has no profile for H.264 of 10 bits"));
        }
        Ok(StreamFormat {
            profile: Profile::H264,
            size: (sequence.width * MACROBLOCK, sequence.height * MACROBLOCK),
            format,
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

    fn describe(job: &PictureJob, find: Find<'_>, report: u32) -> Result<Submission> {
        let parameters = picture_parameters(job, find, report)?;
        let matrices = H264Matrices {
            small: job.picture.scaling_4x4.map(|factors| zigzag(&factors, 4)),
            large: job.picture.scaling_8x8.map(|factors| zigzag(&factors, 8)),
        };
        let stream = Bitstream::of_units(job.slices.iter().map(|slice| &slice.unit[..]))?;
        Ok(Submission {
            parameters: bytes_of(&[parameters]),
            matrices: Some(bytes_of(&[matrices])),
            slices: stream.short_slices(),
            data: stream.into_data(),
        })
    }
}

fn picture_parameters(job: &PictureJob, find: Find<'_>, report: u32) -> Result<H264Picture> {
    let (sequence, picture) = (&job.sequence, &job.picture);
    let target = find(job.surface).ok_or_else(|| refused("no surface"))?;
    let too_large = |_| refused("H.264 pictures too large");
    let mut parameters = H264Picture::zeroed();
    parameters.width_in_macroblocks_minus_1 = u16::try_from(sequence.width - 1).map_err(too_large)?;
    parameters.height_in_macroblocks_minus_1 = u16::try_from(sequence.height - 1).map_err(too_large)?;
    parameters.current = entry(target, job.field == Some(Field::Bottom));
    parameters.reference_frames = sequence.reference_frames as u8;
    let bits = FIELD_PICTURE.of(job.field.is_some())
        | ADAPTIVE_FIELDS.of(sequence.adaptive_fields && job.field.is_none())
        | CHROMA_FORMAT.of(1_u32)
        | IS_REFERENCE.of(job.is_reference)
        | CONSTRAINED_INTRA.of(picture.constrained_intra)
        | WEIGHTS_PREDICTED.of(picture.weights_predicted)
        | BIDIRECTIONAL_WEIGHTS.of(picture.bidirectional_weights)
        | CONSECUTIVE_MACROBLOCKS.of(true)
        | FRAMES_ONLY.of(sequence.frames_only)
        | TRANSFORM_8X8.of(picture.transform_8x8)
        | LARGE_BLOCKS.of(sequence.level >= FIRST_H264_LEVEL_OF_LARGE_BLOCKS)
        | IS_INTRA.of(job.slices.iter().all(|slice| slice.kind == SliceType::I));
    parameters.fields = bits as u16;
    parameters.bit_depth_luma_minus_8 = sequence.bit_depth - 8;
    parameters.bit_depth_chroma_minus_8 = sequence.bit_depth - 8;
    parameters.generation = GENERATION;
    parameters.report = report;
    parameters.current_orders = match job.field {
        None => job.orders,
        Some(Field::Top) => [job.orders[0], 0],
        Some(Field::Bottom) => [0, job.orders[1]],
    };
    set_references(&mut parameters, job, target, find);
    parameters.initial_qp_minus_26 = picture.quantisers[0] as i8;
    parameters.initial_qs_minus_26 = picture.quantisers[1] as i8;
    parameters.chroma_offset = picture.chroma_offsets[0] as i8;
    parameters.second_chroma_offset = picture.chroma_offsets[1] as i8;
    parameters.is_complete = 1;
    parameters.default_references_minus_1 = picture.references.map(|count| count.saturating_sub(1) as u8);
    parameters.frame_number = job.frame_num as u16;
    parameters.log2_frame_numbers_minus_4 = (sequence.frame_num_bits - 4) as u8;
    parameters.order_kind = sequence.order_kind;
    parameters.log2_order_modulus_minus_4 = sequence.order_bits.saturating_sub(4) as u8;
    parameters.order_lacks_deltas = sequence.order_lacks_deltas.into();
    parameters.direct_8x8 = sequence.direct_8x8.into();
    parameters.uses_cabac = picture.uses_cabac.into();
    parameters.has_bottom_order = picture.has_bottom_order.into();
    parameters.controls_filter = picture.controls_filter.into();
    Ok(parameters)
}

const fn entry(surface: u8, is_associated: bool) -> u8 {
    if is_associated { surface | ASSOCIATED } else { surface }
}

fn set_references(parameters: &mut H264Picture, job: &PictureJob, target: u8, find: Find<'_>) {
    // an entry has to name a surface even for a frame that the stream lacks
    let substitute = job.references.iter().rev().find_map(|frame| find(frame.surface));
    let substitute = substitute.unwrap_or(target);
    parameters.references = [NO_PICTURE; 16];
    let is_reference = |frame: &&StoredFrame| frame.fields != [false; 2];
    let places = parameters
        .references
        .iter_mut()
        .zip(&mut parameters.orders)
        .zip(&mut parameters.frame_numbers);
    for (index, (((place, orders), number), frame)) in
        places.zip(job.references.iter().filter(is_reference)).enumerate()
    {
        let surface = find(frame.surface);
        *place = entry(surface.unwrap_or(substitute), frame.is_long);
        *orders = frame.orders;
        *number = frame.index as u16;
        let [top, bottom] = frame.fields.map(u32::from);
        parameters.used_fields |= (top | bottom << 1) << (2 * index);
        parameters.missing_frames |= u16::from(surface.is_none()) << index;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hw::jobs::h264::job;

    fn find(number: u32) -> Option<u8> {
        (number < 50).then_some(number as u8 + 10)
    }

    #[test]
    fn a_frame_reaches_its_fields() {
        let parameters = picture_parameters(&job(), &find, 5).unwrap();
        assert_eq!(
            (
                parameters.width_in_macroblocks_minus_1,
                parameters.height_in_macroblocks_minus_1
            ),
            (119, 67)
        );
        assert_eq!(
            (parameters.current, parameters.references[..2].to_vec()),
            (18, vec![17, 0xFF])
        );
        assert_eq!((parameters.used_fields, parameters.missing_frames), (0b11, 0));
        assert_eq!((parameters.current_orders, parameters.orders[0]), ([6, 7], [4, 5]));
        assert_eq!((parameters.frame_numbers[0], parameters.frame_number), (2, 3));
        assert_eq!((parameters.default_references_minus_1, parameters.report), ([2, 0], 5));
        // from the highest bit: large blocks and transforms, frames only, consecutive macroblocks, weights, reference, 4:2:0
        assert_eq!(parameters.fields, 0b0111_1101_0101_0000);
    }

    #[test]
    fn fields_and_missing_frames_are_marked() {
        let mut job = job();
        job.field = Some(Field::Bottom);
        job.references[0].is_long = true;
        let mut lost = job.references[0];
        lost.surface = 60;
        lost.is_long = false;
        lost.fields = [false, true];
        job.references.push(lost);
        let parameters = picture_parameters(&job, &find, 1).unwrap();
        assert_eq!((parameters.current, parameters.current_orders), (0x12 | 0x80, [0, 7]));
        assert_eq!(parameters.references[..3], [0x11 | 0x80, 0x11, 0xFF]);
        assert_eq!((parameters.used_fields, parameters.missing_frames), (0b1011, 0b10));
    }

    #[test]
    fn a_submission_has_the_sizes_of_the_structures() {
        let submission = H264::describe(&job(), &find, 1).unwrap();
        assert_eq!((submission.parameters.len(), submission.slices.len()), (1040, 10));
        assert_eq!(submission.matrices.map(|matrices| matrices.len()), Some(224));
        assert_eq!(submission.data[..5], [0, 0, 1, 0x41, 1]);
    }
}
