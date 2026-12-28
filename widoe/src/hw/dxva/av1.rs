//! Frames of AV1 for a device that gets every tile on its own.

use super::{
    Bitstream, Find, NO_PICTURE, PictureCodec, Profile, StreamFormat, Submission, bytes_of,
    structures::{
        Av1Directions, Av1Filters, Av1Picture, Av1Quantizers, Av1Reference, Av1Segmentation, Av1Tile, Av1Tiles,
    },
};
use crate::{
    decoders::{
        av1::{FrameHeader, FrameJob, FrameType, SequenceHeader},
        common::error::Result,
    },
    hw::{
        decoder::{SURFACES_IN_FLIGHT, refused},
        plain::{Bits, Plain},
        streams::{filter_number_of_av1, format_of_av1, restoration_number_of_av1, segment_features_of_av1},
    },
};

const STORED_FRAMES: u32 = 8;
/// Marks a tile that is not part of a list, and a matrix that is not in use.
const NONE: u8 = 0xFF;

mod tools {
    use super::Bits;

    pub(super) const LARGE_BLOCKS: Bits = Bits::new(0, 1);
    pub(super) const INTRA_EDGE_FILTER: Bits = Bits::new(1, 1);
    pub(super) const INTER_INTRA: Bits = Bits::new(2, 1);
    pub(super) const MASKED_COMPOUND: Bits = Bits::new(3, 1);
    pub(super) const WARPED_MOTION: Bits = Bits::new(4, 1);
    pub(super) const DUAL_FILTER: Bits = Bits::new(5, 1);
    pub(super) const DISTANCE_WEIGHTS: Bits = Bits::new(6, 1);
    pub(super) const SCREEN_CONTENT: Bits = Bits::new(7, 1);
    pub(super) const INTEGER_VECTORS: Bits = Bits::new(8, 1);
    pub(super) const DIRECTIONS: Bits = Bits::new(9, 1);
    pub(super) const RESTORATION: Bits = Bits::new(10, 1);
    pub(super) const FILM_GRAIN: Bits = Bits::new(11, 1);
    pub(super) const INTRA_COPY: Bits = Bits::new(12, 1);
    pub(super) const HIGH_PRECISION: Bits = Bits::new(13, 1);
    pub(super) const SWITCHABLE_MOTION: Bits = Bits::new(14, 1);
    pub(super) const FILTER_INTRA: Bits = Bits::new(15, 1);
    pub(super) const KEEPS_CONTEXT: Bits = Bits::new(16, 1);
    pub(super) const FIXED_CONTEXT: Bits = Bits::new(17, 1);
    pub(super) const COMPOUND_REFERENCES: Bits = Bits::new(18, 1);
    pub(super) const SKIP_MODE: Bits = Bits::new(19, 1);
    pub(super) const REDUCED_TRANSFORMS: Bits = Bits::new(20, 1);
    pub(super) const SUPER_RESOLUTION: Bits = Bits::new(21, 1);
    pub(super) const TRANSFORM_MODE: Bits = Bits::new(22, 2);
    pub(super) const STORED_MOTION: Bits = Bits::new(24, 1);
    pub(super) const MAY_USE_STORED_MOTION: Bits = Bits::new(25, 1);
    pub(super) const UPDATES_REFERENCES: Bits = Bits::new(26, 1);
}

mod format_bits {
    use super::Bits;

    pub(super) const FRAME_TYPE: Bits = Bits::new(0, 2);
    pub(super) const IS_SHOWN: Bits = Bits::new(2, 1);
    pub(super) const IS_SHOWABLE: Bits = Bits::new(3, 1);
    pub(super) const SUBSAMPLING_X: Bits = Bits::new(4, 1);
    pub(super) const SUBSAMPLING_Y: Bits = Bits::new(5, 1);
    pub(super) const MONOCHROME: Bits = Bits::new(6, 1);
}

const IS_WRONG_MOTION: Bits = Bits::new(0, 1);
const MOTION_KIND: Bits = Bits::new(1, 2);

const HAS_DELTAS: Bits = Bits::new(0, 1);
const UPDATES_DELTAS: Bits = Bits::new(1, 1);
const MANY_LEVELS_IN_BLOCKS: Bits = Bits::new(2, 1);
const LEVELS_IN_BLOCKS: Bits = Bits::new(3, 1);

const QUANTIZERS_IN_BLOCKS: Bits = Bits::new(0, 1);
const QUANTIZER_RESOLUTION: Bits = Bits::new(1, 2);

const DAMPING: Bits = Bits::new(0, 2);
const STRENGTH_BITS: Bits = Bits::new(2, 2);
/// Parts of the strengths, which the header has the other way around.
const PRIMARY: Bits = Bits::new(0, 6);
const SECONDARY: Bits = Bits::new(6, 2);
const CODED_SECONDARY_BITS: u8 = 2;

const SEGMENTED: Bits = Bits::new(0, 1);
const UPDATES_MAP: Bits = Bits::new(1, 1);
const UPDATES_FEATURES: Bits = Bits::new(2, 1);
const PREDICTS_MAP: Bits = Bits::new(3, 1);

pub(crate) struct Av1;

impl PictureCodec for Av1 {
    type Job = FrameJob;

    fn format(job: &FrameJob) -> Result<StreamFormat> {
        let (size, format) = format_of_av1(job)?;
        Ok(StreamFormat {
            profile: Profile::Av1Profile0,
            size,
            format,
            surfaces: (STORED_FRAMES + SURFACES_IN_FLIGHT) as usize,
        })
    }

    fn starts_anew(job: &FrameJob) -> bool {
        job.header.frame_type == FrameType::Key
    }

    fn target(job: &FrameJob) -> u32 {
        job.surface
    }

    fn describe(job: &FrameJob, find: Find<'_>, report: u32) -> Result<Submission> {
        let parameters = picture_parameters(job, find, report)?;
        let mut stream = Bitstream::default();
        for tile in &job.tiles {
            stream.add(&[], &tile.data)?;
        }
        let tiles: Vec<_> = job
            .tiles
            .iter()
            .zip(&stream.places)
            .map(|(tile, &(location, size))| Av1Tile {
                location,
                size,
                row: tile.row,
                column: tile.column,
                reserved_16: 0,
                anchor: NONE,
                reserved_8: 0,
            })
            .collect();
        Ok(Submission {
            parameters: bytes_of(&[parameters]),
            matrices: None,
            slices: bytes_of(&tiles),
            data: stream.into_data(),
        })
    }
}

fn picture_parameters(job: &FrameJob, find: Find<'_>, report: u32) -> Result<Av1Picture> {
    let (sequence, header) = (&job.sequence, &job.header);
    let mut parameters = Av1Picture::zeroed();
    (parameters.width, parameters.height) = job.size();
    parameters.largest_width = sequence.max_width as u32;
    parameters.largest_height = sequence.max_height as u32;
    parameters.current = find(job.surface).ok_or_else(|| refused("no surface"))?;
    parameters.super_resolution = header.size.super_res.width_scale_denominator;
    parameters.bit_depth = job.bit_depth();
    parameters.profile = sequence.profile.into();
    parameters.tiles = tiles(header);
    parameters.tools = coding_tools(sequence, header);
    let bits = format_bits::FRAME_TYPE.of(header.frame_type as u32)
        | format_bits::IS_SHOWN.of(header.show_frame)
        | format_bits::IS_SHOWABLE.of(header.showable_frame)
        | format_bits::SUBSAMPLING_X.of(sequence.ss_hor)
        | format_bits::SUBSAMPLING_Y.of(sequence.ss_ver)
        | format_bits::MONOCHROME.of(sequence.monochrome);
    parameters.format = bits as u8;
    parameters.primary_reference = header.primary_ref_frame;
    parameters.order = header.frame_offset;
    parameters.order_bits = sequence.order_hint_n_bits;
    parameters.stored = job.stored.map(|stored| stored.and_then(find).unwrap_or(NO_PICTURE));
    if header.frame_type.is_inter_or_switch() {
        set_references(&mut parameters, job)?;
    } else {
        for reference in &mut parameters.references {
            reference.slot = NONE;
        }
    }
    parameters.filters = filters(header);
    parameters.quantizers = quantizers(header);
    parameters.directions = directions(header);
    parameters.interpolation = filter_number_of_av1(header.subpel_filter_mode);
    parameters.segmentation = segmentation(header);
    parameters.report = report;
    Ok(parameters)
}

fn set_references(parameters: &mut Av1Picture, job: &FrameJob) -> Result<()> {
    let (width, height) = job.size();
    let stored = parameters.stored;
    let motions = job.header.gmv.iter().zip(&job.has_wrong_warp);
    for ((place, &slot), (motion, &is_wrong)) in parameters.references.iter_mut().zip(&job.header.refidx).zip(motions) {
        let slot = slot as u8;
        if stored
            .get(usize::from(slot))
            .is_none_or(|&surface| surface == NO_PICTURE)
        {
            return Err(refused("AV1 without its reference frames"));
        }
        *place = Av1Reference {
            // references of another size are refused before
            width,
            height,
            motion: motion.matrix,
            motion_flags: (IS_WRONG_MOTION.of(is_wrong) | MOTION_KIND.of(motion.r#type as u32)) as u8,
            slot,
            reserved: 0,
        };
    }
    Ok(())
}

fn tiles(header: &FrameHeader) -> Av1Tiles {
    let tiling = &header.tiling;
    let mut tiles = Av1Tiles::zeroed();
    tiles.columns = tiling.cols;
    tiles.rows = tiling.rows;
    tiles.context_update = tiling.update;
    let columns = usize::from(tiling.cols);
    set_sizes(&mut tiles.widths, tiling.col_start_sb.windows(2).take(columns));
    let rows = usize::from(tiling.rows);
    set_sizes(&mut tiles.heights, tiling.row_start_sb.windows(2).take(rows));
    tiles
}

/// From where each tile and the next one begin.
fn set_sizes<'a>(places: &mut [u16], bounds: impl Iterator<Item = &'a [u16]>) {
    for (place, bounds) in places.iter_mut().zip(bounds) {
        if let [start, end] = bounds {
            *place = end.saturating_sub(*start);
        }
    }
}

fn coding_tools(sequence: &SequenceHeader, header: &FrameHeader) -> u32 {
    tools::LARGE_BLOCKS.of(sequence.sb128)
        | tools::INTRA_EDGE_FILTER.of(sequence.intra_edge_filter)
        | tools::INTER_INTRA.of(sequence.inter_intra)
        | tools::MASKED_COMPOUND.of(sequence.masked_compound)
        | tools::WARPED_MOTION.of(header.warp_motion)
        | tools::DUAL_FILTER.of(sequence.dual_filter)
        | tools::DISTANCE_WEIGHTS.of(sequence.jnt_comp)
        | tools::SCREEN_CONTENT.of(header.allow_screen_content_tools)
        | tools::INTEGER_VECTORS.of(header.force_integer_mv)
        | tools::DIRECTIONS.of(sequence.cdef)
        | tools::RESTORATION.of(sequence.restoration)
        | tools::FILM_GRAIN.of(sequence.film_grain_present)
        | tools::INTRA_COPY.of(header.allow_intrabc)
        | tools::HIGH_PRECISION.of(header.hp)
        | tools::SWITCHABLE_MOTION.of(header.switchable_motion_mode)
        | tools::FILTER_INTRA.of(sequence.filter_intra)
        | tools::KEEPS_CONTEXT.of(header.refresh_context == 0)
        | tools::FIXED_CONTEXT.of(header.disable_cdf_update)
        | tools::COMPOUND_REFERENCES.of(header.switchable_comp_refs)
        | tools::SKIP_MODE.of(header.skip_mode.enabled)
        | tools::REDUCED_TRANSFORMS.of(header.reduced_txtp_set)
        | tools::SUPER_RESOLUTION.of(header.size.super_res.enabled)
        | tools::TRANSFORM_MODE.of(header.txfm_mode as u32)
        | tools::STORED_MOTION.of(header.use_ref_frame_mvs)
        | tools::MAY_USE_STORED_MOTION.of(sequence.ref_frame_mvs)
        // the other value is for headers that only show a stored frame, which the driver never sees
        | tools::UPDATES_REFERENCES.of(true)
}

fn filters(header: &FrameHeader) -> Av1Filters {
    let deblocking = &header.loopfilter;
    let in_blocks = &header.delta.lf;
    let bits = HAS_DELTAS.of(deblocking.mode_ref_delta_enabled)
        | UPDATES_DELTAS.of(deblocking.mode_ref_delta_update)
        | MANY_LEVELS_IN_BLOCKS.of(in_blocks.multi)
        | LEVELS_IN_BLOCKS.of(in_blocks.present);
    let [luma, chroma] = header.restoration.unit_size.map(u16::from);
    Av1Filters {
        levels: deblocking.level_y,
        level_u: deblocking.level_u,
        level_v: deblocking.level_v,
        sharpness: deblocking.sharpness,
        flags: bits as u8,
        reference_deltas: deblocking.mode_ref_deltas.ref_delta,
        mode_deltas: deblocking.mode_ref_deltas.mode_delta,
        delta_resolution: in_blocks.res_log2,
        restoration: header.restoration.r#type.map(restoration_number_of_av1),
        log2_restoration_units: [luma, chroma, chroma],
        reserved: 0,
    }
}

fn quantizers(header: &FrameHeader) -> Av1Quantizers {
    let quantizers = &header.quant;
    let bits = QUANTIZERS_IN_BLOCKS.of(header.delta.q.present) | QUANTIZER_RESOLUTION.of(header.delta.q.res_log2);
    Av1Quantizers {
        flags: bits as u8,
        base: quantizers.yac,
        y_dc_delta: quantizers.ydc_delta,
        u_dc_delta: quantizers.udc_delta,
        v_dc_delta: quantizers.vdc_delta,
        u_ac_delta: quantizers.uac_delta,
        v_ac_delta: quantizers.vac_delta,
        matrices: if quantizers.qm == 0 {
            [NONE; 3]
        } else {
            [quantizers.qm_y, quantizers.qm_u, quantizers.qm_v]
        },
        reserved: 0,
    }
}

fn directions(header: &FrameHeader) -> Av1Directions {
    let cdef = &header.cdef;
    let turned = |strength: u8| {
        let bits = PRIMARY.of(strength >> CODED_SECONDARY_BITS) | SECONDARY.of(strength);
        bits as u8
    };
    let bits = DAMPING.of(cdef.damping.saturating_sub(3)) | STRENGTH_BITS.of(cdef.n_bits);
    Av1Directions {
        flags: bits as u8,
        luma: cdef.y_strength.map(turned),
        chroma: cdef.uv_strength.map(turned),
    }
}

fn segmentation(header: &FrameHeader) -> Av1Segmentation {
    let coded = &header.segmentation;
    let mut segmentation = Av1Segmentation::zeroed();
    if coded.enabled == 0 {
        return segmentation;
    }
    let bits = SEGMENTED.of(true)
        | UPDATES_MAP.of(coded.update_map)
        | UPDATES_FEATURES.of(coded.update_data)
        | PREDICTS_MAP.of(coded.temporal);
    segmentation.flags = bits as u8;
    (segmentation.features, segmentation.masks) = segment_features_of_av1(&coded.seg_data);
    segmentation
}

#[cfg(test)]
mod tests;
