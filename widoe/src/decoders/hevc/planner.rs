//! Tells hardware how to decode the pictures of a stream, by a decoder that keeps the books but decodes nothing itself.

use std::{collections::VecDeque, sync::Arc};

use crate::decoders::{
    common::{
        accelerated::{PicturePlanner, Step},
        error::{Error, Result},
        limits::Limits,
        media::{Chroma, Packet},
    },
    hevc::{
        HevcDecoder,
        fault::Outcome,
        layout::Layout,
        output::chroma_of,
        picture_set::PictureSet,
        scaling::ScalingFactors,
        screen_content::MotionResolution,
        sequence::{RangeTools, Sequence},
        slice_header::{SliceHeader, SliceKind},
        unit::UnitHeader,
    },
};

const UNIT_HEADER_BYTES: usize = 2;
const PLANES: usize = 3;
/// Side of the largest block without a transform in the first version.
const LOG2_LARGEST_SKIPPED: u32 = 2;

/// A picture that later ones may refer to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoredFrame {
    pub surface: u32,
    /// Picture order count.
    pub order: i32,
    pub is_long_term: bool,
}

/// What hardware wants to know about a slice segment beyond its header.
pub struct RawSegment {
    /// The whole unit as it came.
    pub unit: Vec<u8>,
    /// Bytes in its header that only keep start codes out.
    pub header_preventions: usize,
    pub entry_points: usize,
}

pub struct PlannedSlice {
    pub header: SliceHeader,
    /// `None` where there is no picture at all to refer to.
    pub lists: [Vec<Option<StoredFrame>>; 2],
}

pub struct PlannedSegment {
    pub slice: Arc<PlannedSlice>,
    pub is_dependent: bool,
    pub address: usize,
    /// Where the blocks begin in the payload.
    pub data: usize,
    pub raw: RawSegment,
}

/// A picture with all of its slices.
pub struct Planned {
    pub surface: u32,
    pub order: i32,
    pub sequence: Arc<Sequence>,
    pub set: Arc<PictureSet>,
    pub layout: Arc<Layout>,
    pub before: Vec<StoredFrame>,
    pub after: Vec<StoredFrame>,
    pub long_term: Vec<StoredFrame>,
    /// Everything that is kept as a reference, also for later pictures.
    pub stored: Vec<StoredFrame>,
    pub segments: Vec<PlannedSegment>,
}

/// Syntax elements of the sequence parameter set, clause 7.4.3.2.1. Pairs are for luma and chroma.
#[derive(Clone, Debug, PartialEq, Eq)]
#[expect(clippy::struct_excessive_bools, reason = "independent flags of the format")]
pub struct SequenceFacts {
    pub width: u32,
    pub height: u32,
    pub chroma: Chroma,
    pub bit_depths: [u32; 2],
    /// Uses tools of the range extensions or of screen content.
    pub is_extended: bool,
    pub log2_order_modulus: u32,
    /// `sps_max_dec_pic_buffering_minus1` and one more.
    pub stored_pictures: u32,
    pub reordered_pictures: u32,
    pub log2_smallest_coding: u32,
    pub log2_tree_block: u32,
    pub log2_smallest_transform: u32,
    pub log2_largest_transform: u32,
    pub transform_depth_inter: u32,
    pub transform_depth_intra: u32,
    pub has_scaling: bool,
    pub has_asymmetric_partitions: bool,
    pub has_sample_offsets: bool,
    pub pcm: Option<PcmFacts>,
    pub reference_sets: usize,
    /// `num_long_term_ref_pics_sps`, `None` without long-term pictures.
    pub long_term_candidates: Option<usize>,
    pub has_temporal_motion: bool,
    pub has_strong_smoothing: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PcmFacts {
    pub bit_depths: [u32; 2],
    pub log2_smallest: u32,
    pub log2_largest: u32,
    pub is_unfiltered: bool,
}

/// Syntax elements of the picture parameter set, clause 7.4.3.3.1.
#[derive(Clone, Debug, PartialEq, Eq)]
#[expect(clippy::struct_excessive_bools, reason = "independent flags of the format")]
pub struct PictureFacts {
    pub has_dependent_segments: bool,
    pub has_output_flag: bool,
    pub extra_slice_bits: u32,
    pub hides_signs: bool,
    pub has_context_choice: bool,
    pub default_references: [u32; 2],
    /// `init_qp_minus26` and 26 more.
    pub initial_qp: i32,
    pub is_intra_constrained: bool,
    pub skips_transforms: bool,
    /// `diff_cu_qp_delta_depth`, `None` without changes of QP.
    pub qp_depth: Option<u32>,
    pub chroma_qp_offsets: [i32; 2],
    pub has_slice_chroma_offsets: bool,
    pub weights_forward: bool,
    pub weights_both: bool,
    pub has_lossless_blocks: bool,
    /// Widths of the columns and heights of the rows in tree blocks, one of each without tiles.
    pub tiles: [Vec<u32>; 2],
    pub filters_across_tiles: bool,
    pub has_wavefronts: bool,
    pub filters_across_slices: bool,
    pub overrides_deblocking: bool,
    pub is_deblocking_disabled: bool,
    /// `pps_beta_offset_div2` and `pps_tc_offset_div2`
    pub deblocking_offsets: [i32; 2],
    pub modifies_lists: bool,
    pub log2_parallel_merge: u32,
    pub has_header_extension: bool,
}

/// Factors of a matrix in raster order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScalingMatrix {
    pub factors: [u8; 64],
    pub dc: u8,
}

/// Scaling lists by the number of the matrix as in table 7-4. Those of 32x32 are only for luma.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScalingFacts {
    pub sizes_4x4: [[u8; 16]; 6],
    pub sizes_8x8: [[u8; 64]; 6],
    pub sizes_16x16: [ScalingMatrix; 6],
    pub sizes_32x32: [ScalingMatrix; 2],
}

/// Weight and offset of an entry in a list of references by plane; offsets count for samples of 8 bits.
pub type WeightedReference = [(i32, i32); PLANES];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SliceWeights {
    /// Binary logarithms of the denominators of luma and of chroma.
    pub shifts: [u32; 2],
    pub lists: [Vec<WeightedReference>; 2],
}

/// Syntax elements of a slice segment, clause 7.4.7.1. Those of a dependent segment are the ones of its slice.
#[derive(Clone, Debug, PartialEq, Eq)]
#[expect(clippy::struct_excessive_bools, reason = "independent flags of the format")]
pub struct SegmentJob {
    /// The whole NAL unit with its header and escapes.
    pub unit: Vec<u8>,
    /// Where `slice_segment_data` begins, counted from the first byte of the unit without the escapes in front of it.
    pub data_position: usize,
    pub header_preventions: usize,
    pub entry_points: usize,
    /// `slice_segment_address`
    pub address: usize,
    pub is_dependent: bool,
    pub kind: SliceKind,
    pub has_temporal_motion: bool,
    /// Sample adaptive offsets of luma and of chroma.
    pub sample_offsets: [bool; 2],
    /// Places in [`PictureJob::references`].
    pub lists: [Vec<usize>; 2],
    pub has_zero_second_difference: bool,
    pub uses_other_contexts: bool,
    /// List and index of the picture whose motion is used.
    pub collocated: Option<(usize, usize)>,
    pub weights: Option<SliceWeights>,
    pub merge_candidates: usize,
    /// `slice_qp_delta`
    pub quantiser_change: i32,
    /// `slice_cb_qp_offset` and `slice_cr_qp_offset`
    pub chroma_qp_offsets: [i32; 2],
    pub is_deblocking_disabled: bool,
    /// `slice_beta_offset_div2` and `slice_tc_offset_div2`
    pub deblocking_offsets: [i32; 2],
    pub filters_across: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PictureJob {
    pub surface: u32,
    /// Picture order count.
    pub order: i32,
    pub sequence: SequenceFacts,
    pub picture: PictureFacts,
    pub scaling: Option<Box<ScalingFacts>>,
    pub is_random_access: bool,
    pub is_idr: bool,
    /// Bits of a set of references in the slice header.
    pub reference_bits: usize,
    /// `NumDeltaPocs[RefRpsIdx]` of that set, 0 when it is not predicted from another one.
    pub reference_source_count: usize,
    /// All pictures that this one or later ones refer to. A picture may stand in for a lost one under the order of that.
    pub references: Vec<StoredFrame>,
    /// The current picture is predicted from these, places in [`references`](Self::references).
    pub before: Vec<usize>,
    pub after: Vec<usize>,
    pub long_term: Vec<usize>,
    pub segments: Vec<SegmentJob>,
}

pub struct HevcPlanner {
    decoder: HevcDecoder,
    steps: VecDeque<Step<PictureJob>>,
    /// Surfaces that were decoded into.
    used: Vec<u32>,
}

impl HevcPlanner {
    /// `config` is the same as for the decoder.
    pub fn new(config: &[u8], limits: Limits) -> Result<Self> {
        let mut decoder = HevcDecoder::new(config, limits)?;
        decoder.stream.plan_only();
        Ok(Self {
            decoder,
            steps: VecDeque::new(),
            used: Vec::new(),
        })
    }

    fn collect(&mut self) -> Result<()> {
        let mut result = Ok(());
        let stream = &mut self.decoder.stream;
        for planned in stream.take_planned() {
            self.used.push(planned.surface);
            match job(planned) {
                Ok(job) => self.steps.push_back(Step::Decode(job)),
                Err(error) => result = result.and(Err(error)),
            }
        }
        while let Some(shown) = stream.next_on_surface() {
            self.steps.push_back(Step::Show(shown));
        }
        let held = stream.held();
        let steps = &mut self.steps;
        self.used.retain(|&surface| {
            let is_needed = held.iter().any(|&number| number as u32 == surface);
            if !is_needed {
                steps.push_back(Step::Release(surface));
            }
            is_needed
        });
        result
    }
}

impl PicturePlanner for HevcPlanner {
    type Job = PictureJob;

    fn send(&mut self, packet: &Packet<'_>) -> Result<()> {
        let result = self.decoder.send_units(packet);
        self.collect().and(result)
    }

    fn next_step(&mut self) -> Option<Step<PictureJob>> {
        self.steps.pop_front()
    }

    fn flush(&mut self) -> Result<()> {
        self.decoder.stream.flush();
        let fault = self.decoder.faults().next();
        let result = fault.map_or(Ok(()), |(_, error)| Err(error));
        self.collect().and(result)
    }
}

fn job(planned: Planned) -> Result<PictureJob> {
    let unsupported = |what: &str| Error::Unsupported(format!("HEVC in hardware: {what}"));
    let (sequence, set) = (&*planned.sequence, &*planned.set);
    let first = planned.segments.first().ok_or_else(|| unsupported("no slices"))?;
    let unit = UnitHeader::parse(&first.raw.unit).ok_or_else(|| unsupported("no unit header"))?;
    let has_picture_extension = set.has_extension_in_use(sequence).map_err(|fault| fault.at(0))?;
    let mut references = planned.stored;
    let mut place_of = |frame: &StoredFrame| {
        let is_same = |known: &StoredFrame| (known.surface, known.order) == (frame.surface, frame.order);
        references.iter().position(is_same).unwrap_or_else(|| {
            references.push(*frame);
            references.len() - 1
        })
    };
    let before = planned.before.iter().map(&mut place_of).collect();
    let after = planned.after.iter().map(&mut place_of).collect();
    let long_term = planned.long_term.iter().map(&mut place_of).collect();
    let mut segments = Vec::with_capacity(planned.segments.len());
    let reference_bits = first.slice.header.reference_bits;
    let is_set_in_slice = reference_bits > 0;
    for segment in &planned.segments {
        let mut lists = [Vec::new(), Vec::new()];
        for (places, frames) in lists.iter_mut().zip(&segment.slice.lists) {
            for frame in frames {
                let frame = frame
                    .as_ref()
                    .ok_or_else(|| unsupported("a picture without anything to refer to"))?;
                places.push(place_of(frame));
            }
        }
        segments.push(segment_job(segment, lists, sequence, set));
    }
    Ok(PictureJob {
        surface: planned.surface,
        order: planned.order,
        sequence: sequence_facts(sequence, has_picture_extension),
        picture: picture_facts(set, &planned.layout),
        scaling: scaling_of(sequence, set).map(|factors| Box::new(scaling_facts(factors))),
        is_random_access: unit.is_random_access(),
        is_idr: unit.is_idr(),
        reference_bits,
        reference_source_count: if is_set_in_slice {
            first.slice.header.references.source_count
        } else {
            0
        },
        before,
        after,
        long_term,
        references,
        segments,
    })
}

fn segment_job(segment: &PlannedSegment, lists: [Vec<usize>; 2], sequence: &Sequence, set: &PictureSet) -> SegmentJob {
    let header = &segment.slice.header;
    let depths = sequence.depths;
    let weights = header.weights.as_ref().map(|weights| SliceWeights {
        shifts: weights.log2_denominators,
        lists: [0, 1].map(|list| {
            let entries = weights.entries[list].iter().take(header.active[list]);
            let of_8_bits = |entry: &[crate::decoders::hevc::weights::Weight; PLANES]| {
                std::array::from_fn(|plane| {
                    let shift = depths[usize::from(plane > 0)] - 8;
                    (entry[plane].factor, entry[plane].offset >> shift)
                })
            };
            entries.map(of_8_bits).collect()
        }),
    });
    SegmentJob {
        unit: segment.raw.unit.clone(),
        data_position: segment.data + UNIT_HEADER_BYTES,
        header_preventions: segment.raw.header_preventions,
        entry_points: segment.raw.entry_points,
        address: segment.address,
        is_dependent: segment.is_dependent,
        kind: header.kind,
        has_temporal_motion: header.has_temporal_motion,
        sample_offsets: header.offsets,
        lists,
        has_zero_second_difference: header.has_zero_second_difference,
        uses_other_contexts: header.uses_other_contexts,
        collocated: header.collocated.map(|collocated| (collocated.list, collocated.index)),
        weights,
        merge_candidates: header.merge_candidates,
        quantiser_change: header.qp - set.initial_qp,
        chroma_qp_offsets: [0, 1].map(|plane| header.chroma_qp_offsets[plane] - set.chroma_qp_offsets[plane]),
        is_deblocking_disabled: header.deblocking.is_disabled,
        deblocking_offsets: [header.deblocking.beta / 2, header.deblocking.tc / 2],
        filters_across: header.filters_across,
    }
}

fn sequence_facts(sequence: &Sequence, has_picture_extension: bool) -> SequenceFacts {
    let screen = &sequence.screen;
    let uses_screen_tools = screen.refers_to_itself
        || screen.palette.is_some()
        || screen.keeps_intra_borders
        || screen.motion_resolution != MotionResolution::Quarters;
    SequenceFacts {
        width: sequence.width,
        height: sequence.height,
        chroma: chroma_of(sequence),
        bit_depths: sequence.depths,
        is_extended: has_picture_extension || uses_screen_tools || sequence.range != RangeTools::default(),
        log2_order_modulus: sequence.log2_order_modulus,
        stored_pictures: sequence.buffering.stored,
        reordered_pictures: sequence.buffering.reordered,
        log2_smallest_coding: sequence.log2_smallest_coding,
        log2_tree_block: sequence.log2_ctb,
        log2_smallest_transform: sequence.log2_smallest_transform,
        log2_largest_transform: sequence.log2_largest_transform,
        transform_depth_inter: sequence.max_depth_inter,
        transform_depth_intra: sequence.max_depth_intra,
        has_scaling: sequence.scaling.is_some(),
        has_asymmetric_partitions: sequence.has_asymmetric_partitions,
        has_sample_offsets: sequence.has_sample_offsets,
        pcm: sequence.pcm.map(|pcm| PcmFacts {
            bit_depths: pcm.depths,
            log2_smallest: pcm.log2_smallest,
            log2_largest: pcm.log2_largest,
            is_unfiltered: pcm.is_unfiltered,
        }),
        reference_sets: sequence.reference_sets.len(),
        long_term_candidates: sequence.long_term_candidates.as_ref().map(Vec::len),
        has_temporal_motion: sequence.has_temporal_motion,
        has_strong_smoothing: sequence.has_strong_smoothing,
    }
}

fn picture_facts(set: &PictureSet, layout: &Layout) -> PictureFacts {
    let sizes = |bounds: &[usize]| bounds.windows(2).map(|bounds| (bounds[1] - bounds[0]) as u32).collect();
    PictureFacts {
        has_dependent_segments: set.has_dependent_segments,
        has_output_flag: set.has_output_flag,
        extra_slice_bits: set.extra_slice_bits,
        hides_signs: set.hides_signs,
        has_context_choice: set.has_context_choice,
        default_references: set.default_active,
        initial_qp: set.initial_qp,
        is_intra_constrained: set.is_intra_constrained,
        skips_transforms: set.skips_transforms,
        qp_depth: set.qp_depth,
        chroma_qp_offsets: set.chroma_qp_offsets,
        has_slice_chroma_offsets: set.has_slice_chroma_offsets,
        weights_forward: set.weights_forward,
        weights_both: set.weights_both,
        has_lossless_blocks: set.has_lossless_blocks,
        tiles: [sizes(&layout.column_bounds), sizes(&layout.row_bounds)],
        filters_across_tiles: set.tiles.as_ref().is_some_and(|tiles| tiles.filters_across),
        has_wavefronts: set.has_wavefronts,
        filters_across_slices: set.filters_across_slices,
        overrides_deblocking: set.overrides_deblocking,
        is_deblocking_disabled: set.deblocking.is_disabled,
        deblocking_offsets: [set.deblocking.beta / 2, set.deblocking.tc / 2],
        modifies_lists: set.modifies_lists,
        log2_parallel_merge: set.log2_parallel_merge,
        has_header_extension: set.has_header_extension,
    }
}

/// The lists of the picture go before those of the sequence, which switches them on, clause 7.4.3.3.1.
fn scaling_of<'a>(sequence: &'a Sequence, set: &'a PictureSet) -> Option<&'a ScalingFactors> {
    let of_sequence = sequence.scaling.as_ref()?;
    Some(set.scaling.as_ref().unwrap_or(of_sequence))
}

fn scaling_facts(factors: &ScalingFactors) -> ScalingFacts {
    let matrix = |log2_side: usize, matrix: usize| {
        let whole = factors.of(log2_side, matrix);
        // every factor holds for a square of coefficients, and only the first one of all has its own
        let step = log2_side - 3;
        let factor = |place: usize| {
            let (x, y) = ((place % 8) << step, (place / 8) << step);
            // the corner next to the one with the constant part
            let x = if step > 0 && place == 0 { 1 } else { x };
            whole[(y << log2_side) + x]
        };
        ScalingMatrix {
            factors: std::array::from_fn(factor),
            dc: whole[0],
        }
    };
    ScalingFacts {
        sizes_4x4: std::array::from_fn(|index| std::array::from_fn(|place| factors.of(2, index)[place])),
        sizes_8x8: std::array::from_fn(|index| matrix(3, index).factors),
        sizes_16x16: std::array::from_fn(|index| matrix(4, index)),
        sizes_32x32: [matrix(5, 0), matrix(5, 3)],
    }
}

impl PictureSet {
    /// Whether the picture uses anything from behind the fields of the first version.
    fn has_extension_in_use(&self, sequence: &Sequence) -> Outcome<bool> {
        let extension = self.extension(sequence)?;
        Ok(extension.log2_largest_skipped != LOG2_LARGEST_SKIPPED
            || extension.predicts_across_planes
            || extension.chroma_qp_choice.is_some()
            || extension.log2_offset_scales != [0; 2]
            || extension.screen.refers_to_itself
            || extension.screen.color_transform.is_some())
    }
}

#[cfg(test)]
mod tests;
