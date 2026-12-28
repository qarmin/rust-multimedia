//! Pictures of HEVC for a device that reads the headers of the slices itself.

use super::{
    Bitstream, Find, NO_PICTURE, PictureCodec, Profile, StreamFormat, Submission, bytes_of,
    structures::{HevcMatrices, HevcPicture},
};
use crate::{
    decoders::{
        common::error::Result,
        hevc::{PictureJob, ScalingFacts, SliceKind},
    },
    hw::{
        decoder::{SURFACES_IN_FLIGHT, refused},
        frames::Format,
        plain::{Bits, Plain},
        scans::diagonal,
        streams::{format_of_hevc, refuse_inexact_filter_of_hevc},
    },
};

const LONG_TERM: u8 = 0x80;

mod format_bits {
    use super::Bits;

    pub(super) const CHROMA_FORMAT: Bits = Bits::new(0, 2);
    pub(super) const BIT_DEPTH_LUMA: Bits = Bits::new(3, 3);
    pub(super) const BIT_DEPTH_CHROMA: Bits = Bits::new(6, 3);
    pub(super) const LOG2_ORDER_MODULUS: Bits = Bits::new(9, 4);
    pub(super) const NEVER_REORDERS: Bits = Bits::new(13, 1);
}

mod tools {
    use super::Bits;

    pub(super) const SCALING: Bits = Bits::new(0, 1);
    pub(super) const ASYMMETRIC_PARTITIONS: Bits = Bits::new(1, 1);
    pub(super) const SAMPLE_OFFSETS: Bits = Bits::new(2, 1);
    pub(super) const PCM: Bits = Bits::new(3, 1);
    pub(super) const PCM_BIT_DEPTH_LUMA: Bits = Bits::new(4, 4);
    pub(super) const PCM_BIT_DEPTH_CHROMA: Bits = Bits::new(8, 4);
    pub(super) const PCM_LOG2_SMALLEST: Bits = Bits::new(12, 2);
    pub(super) const PCM_LOG2_RANGE: Bits = Bits::new(14, 2);
    pub(super) const PCM_UNFILTERED: Bits = Bits::new(16, 1);
    pub(super) const LONG_TERM_REFERENCES: Bits = Bits::new(17, 1);
    pub(super) const TEMPORAL_MOTION: Bits = Bits::new(18, 1);
    pub(super) const STRONG_SMOOTHING: Bits = Bits::new(19, 1);
    pub(super) const DEPENDENT_SEGMENTS: Bits = Bits::new(20, 1);
    pub(super) const OUTPUT_FLAG: Bits = Bits::new(21, 1);
    pub(super) const EXTRA_SLICE_BITS: Bits = Bits::new(22, 3);
    pub(super) const HIDDEN_SIGNS: Bits = Bits::new(25, 1);
    pub(super) const CONTEXT_CHOICE: Bits = Bits::new(26, 1);
}

mod settings {
    use super::Bits;

    pub(super) const CONSTRAINED_INTRA: Bits = Bits::new(0, 1);
    pub(super) const TRANSFORM_SKIP: Bits = Bits::new(1, 1);
    pub(super) const QP_CHANGES: Bits = Bits::new(2, 1);
    pub(super) const SLICE_CHROMA_OFFSETS: Bits = Bits::new(3, 1);
    pub(super) const WEIGHTS_FORWARD: Bits = Bits::new(4, 1);
    pub(super) const WEIGHTS_BOTH: Bits = Bits::new(5, 1);
    pub(super) const LOSSLESS_BLOCKS: Bits = Bits::new(6, 1);
    pub(super) const TILES: Bits = Bits::new(7, 1);
    pub(super) const WAVEFRONTS: Bits = Bits::new(8, 1);
    pub(super) const FILTER_ACROSS_TILES: Bits = Bits::new(10, 1);
    pub(super) const FILTER_ACROSS_SLICES: Bits = Bits::new(11, 1);
    pub(super) const DEBLOCKING_OVERRIDE: Bits = Bits::new(12, 1);
    pub(super) const DEBLOCKING_DISABLED: Bits = Bits::new(13, 1);
    pub(super) const LIST_CHANGES: Bits = Bits::new(14, 1);
    pub(super) const HEADER_EXTENSION: Bits = Bits::new(15, 1);
    pub(super) const RANDOM_ACCESS: Bits = Bits::new(16, 1);
    pub(super) const IDR: Bits = Bits::new(17, 1);
    pub(super) const INTRA: Bits = Bits::new(18, 1);
}

pub(crate) struct Hevc;

impl PictureCodec for Hevc {
    type Job = PictureJob;

    fn format(job: &PictureJob) -> Result<StreamFormat> {
        let sequence = &job.sequence;
        let format = format_of_hevc(job)?;
        refuse_inexact_filter_of_hevc(job)?;
        Ok(StreamFormat {
            profile: match format {
                Format::Nv12 => Profile::HevcMain,
                Format::P010 => Profile::HevcMain10,
            },
            size: (sequence.width, sequence.height),
            format,
            surfaces: (sequence.stored_pictures + SURFACES_IN_FLIGHT) as usize,
        })
    }

    fn starts_anew(job: &PictureJob) -> bool {
        job.is_random_access
    }

    fn target(job: &PictureJob) -> u32 {
        job.surface
    }

    fn describe(job: &PictureJob, find: Find<'_>, report: u32) -> Result<Submission> {
        let parameters = picture_parameters(job, find, report)?;
        let matrices = job.scaling.as_deref().map(|scaling| bytes_of(&[matrices(scaling)]));
        let stream = Bitstream::of_units(job.segments.iter().map(|segment| &segment.unit[..]))?;
        Ok(Submission {
            parameters: bytes_of(&[parameters]),
            matrices,
            slices: stream.short_slices(),
            data: stream.into_data(),
        })
    }
}

fn picture_parameters(job: &PictureJob, find: Find<'_>, report: u32) -> Result<HevcPicture> {
    let (sequence, picture) = (&job.sequence, &job.picture);
    let too_large = |_| refused("HEVC pictures too large");
    let mut parameters = HevcPicture::zeroed();
    let in_blocks = |samples: u32| u16::try_from(samples >> sequence.log2_smallest_coding).map_err(too_large);
    parameters.width_in_smallest_blocks = in_blocks(sequence.width)?;
    parameters.height_in_smallest_blocks = in_blocks(sequence.height)?;
    let bits = format_bits::CHROMA_FORMAT.of(1_u32)
        | format_bits::BIT_DEPTH_LUMA.of(sequence.bit_depths[0] - 8)
        | format_bits::BIT_DEPTH_CHROMA.of(sequence.bit_depths[1] - 8)
        | format_bits::LOG2_ORDER_MODULUS.of(sequence.log2_order_modulus - 4)
        | format_bits::NEVER_REORDERS.of(sequence.reordered_pictures == 0);
    parameters.format = bits as u16;
    parameters.current = find(job.surface).ok_or_else(|| refused("no surface"))?;
    parameters.stored_pictures_minus_1 = sequence.stored_pictures.saturating_sub(1) as u8;
    parameters.log2_smallest_coding_minus_3 = (sequence.log2_smallest_coding - 3) as u8;
    parameters.log2_coding_range = (sequence.log2_tree_block - sequence.log2_smallest_coding) as u8;
    parameters.log2_smallest_transform_minus_2 = (sequence.log2_smallest_transform - 2) as u8;
    parameters.log2_transform_range = (sequence.log2_largest_transform - sequence.log2_smallest_transform) as u8;
    parameters.transform_depth_inter = sequence.transform_depth_inter as u8;
    parameters.transform_depth_intra = sequence.transform_depth_intra as u8;
    parameters.reference_sets = sequence.reference_sets as u8;
    parameters.long_term_candidates = sequence.long_term_candidates.unwrap_or(0) as u8;
    parameters.default_references_minus_1 = picture.default_references.map(|count| (count - 1) as u8);
    parameters.initial_qp_minus_26 = (picture.initial_qp - 26) as i8;
    parameters.reference_source_count = job.reference_source_count as u8;
    parameters.reference_bits = u16::try_from(job.reference_bits).map_err(too_large)?;
    parameters.tools = coding_tools(job);
    parameters.settings = picture_settings(job);
    parameters.chroma_offsets = picture.chroma_qp_offsets.map(|offset| offset as i8);
    let [columns, rows] = &picture.tiles;
    if has_tiles(job) {
        parameters.tile_columns_minus_1 = (columns.len() - 1) as u8;
        parameters.tile_rows_minus_1 = (rows.len() - 1) as u8;
        set_sizes(&mut parameters.column_widths_minus_1, columns);
        set_sizes(&mut parameters.row_heights_minus_1, rows);
    }
    parameters.qp_depth = picture.qp_depth.unwrap_or(0) as u8;
    parameters.deblocking_offsets = picture.deblocking_offsets.map(|offset| offset as i8);
    parameters.log2_parallel_merge_minus_2 = (picture.log2_parallel_merge - 2) as u8;
    parameters.order = job.order;
    set_references(&mut parameters, job, find)?;
    parameters.report = report;
    Ok(parameters)
}

fn has_tiles(job: &PictureJob) -> bool {
    job.picture.tiles.iter().any(|sizes| sizes.len() > 1)
}

fn coding_tools(job: &PictureJob) -> u32 {
    let (sequence, picture) = (&job.sequence, &job.picture);
    let pcm = sequence.pcm.as_ref().map_or(0, |pcm| {
        tools::PCM.of(true)
            | tools::PCM_BIT_DEPTH_LUMA.of(pcm.bit_depths[0] - 1)
            | tools::PCM_BIT_DEPTH_CHROMA.of(pcm.bit_depths[1] - 1)
            | tools::PCM_LOG2_SMALLEST.of(pcm.log2_smallest - 3)
            | tools::PCM_LOG2_RANGE.of(pcm.log2_largest - pcm.log2_smallest)
            | tools::PCM_UNFILTERED.of(pcm.is_unfiltered)
    });
    pcm | tools::SCALING.of(sequence.has_scaling)
        | tools::ASYMMETRIC_PARTITIONS.of(sequence.has_asymmetric_partitions)
        | tools::SAMPLE_OFFSETS.of(sequence.has_sample_offsets)
        | tools::LONG_TERM_REFERENCES.of(sequence.long_term_candidates.is_some())
        | tools::TEMPORAL_MOTION.of(sequence.has_temporal_motion)
        | tools::STRONG_SMOOTHING.of(sequence.has_strong_smoothing)
        | tools::DEPENDENT_SEGMENTS.of(picture.has_dependent_segments)
        | tools::OUTPUT_FLAG.of(picture.has_output_flag)
        | tools::EXTRA_SLICE_BITS.of(picture.extra_slice_bits)
        | tools::HIDDEN_SIGNS.of(picture.hides_signs)
        | tools::CONTEXT_CHOICE.of(picture.has_context_choice)
}

/// Tiles are never told to be uniform, as their sizes are at hand.
fn picture_settings(job: &PictureJob) -> u32 {
    let picture = &job.picture;
    let has_tiles = has_tiles(job);
    let is_intra = job.segments.iter().all(|segment| segment.kind == SliceKind::Intra);
    settings::CONSTRAINED_INTRA.of(picture.is_intra_constrained)
        | settings::TRANSFORM_SKIP.of(picture.skips_transforms)
        | settings::QP_CHANGES.of(picture.qp_depth.is_some())
        | settings::SLICE_CHROMA_OFFSETS.of(picture.has_slice_chroma_offsets)
        | settings::WEIGHTS_FORWARD.of(picture.weights_forward)
        | settings::WEIGHTS_BOTH.of(picture.weights_both)
        | settings::LOSSLESS_BLOCKS.of(picture.has_lossless_blocks)
        | settings::TILES.of(has_tiles)
        | settings::WAVEFRONTS.of(picture.has_wavefronts)
        | settings::FILTER_ACROSS_TILES.of(!has_tiles || picture.filters_across_tiles)
        | settings::FILTER_ACROSS_SLICES.of(picture.filters_across_slices)
        | settings::DEBLOCKING_OVERRIDE.of(picture.overrides_deblocking)
        | settings::DEBLOCKING_DISABLED.of(picture.is_deblocking_disabled)
        | settings::LIST_CHANGES.of(picture.modifies_lists)
        | settings::HEADER_EXTENSION.of(picture.has_header_extension)
        | settings::RANDOM_ACCESS.of(job.is_random_access)
        | settings::IDR.of(job.is_idr)
        | settings::INTRA.of(is_intra)
}

/// The last one is left out where the structure has no place for it, as it follows from the size of the picture.
fn set_sizes(places: &mut [u16], sizes: &[u32]) {
    for (place, &size) in places.iter_mut().zip(sizes) {
        *place = size.saturating_sub(1) as u16;
    }
}

fn set_references(parameters: &mut HevcPicture, job: &PictureJob, find: Find<'_>) -> Result<()> {
    parameters.references = [NO_PICTURE; 15];
    let places = parameters.references.iter_mut().zip(&mut parameters.orders);
    for ((place, order), frame) in places.zip(&job.references) {
        let surface = find(frame.surface).ok_or_else(|| refused("HEVC without its reference pictures"))?;
        *place = if frame.is_long_term {
            surface | LONG_TERM
        } else {
            surface
        };
        *order = frame.order;
    }
    parameters.sets = [[NO_PICTURE; 8]; 3];
    for (places, indices) in parameters
        .sets
        .iter_mut()
        .zip([&job.before, &job.after, &job.long_term])
    {
        if indices.len() > places.len() {
            return Err(refused("HEVC with too many reference pictures"));
        }
        for (place, &index) in places.iter_mut().zip(indices) {
            *place = index as u8;
        }
    }
    Ok(())
}

fn matrices(scaling: &ScalingFacts) -> HevcMatrices {
    HevcMatrices {
        sizes_4x4: scaling.sizes_4x4.map(|factors| diagonal(&factors, 4)),
        sizes_8x8: scaling.sizes_8x8.map(|factors| diagonal(&factors, 8)),
        sizes_16x16: scaling.sizes_16x16.map(|matrix| diagonal(&matrix.factors, 8)),
        sizes_32x32: scaling.sizes_32x32.map(|matrix| diagonal(&matrix.factors, 8)),
        dc_16x16: scaling.sizes_16x16.map(|matrix| matrix.dc),
        dc_32x32: scaling.sizes_32x32.map(|matrix| matrix.dc),
    }
}

#[cfg(test)]
mod tests;
