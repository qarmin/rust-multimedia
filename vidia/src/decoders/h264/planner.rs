//! Tells hardware how to decode the pictures of a stream, by a decoder that keeps the books but decodes nothing itself.

use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Weak},
};

use crate::decoders::{
    common::{
        accelerated::{Field, FrameShape, PicturePlanner, ShownPicture, Step},
        error::Result,
        limits::Limits,
        media::{Chroma, Packet},
        nal::{Framing, NalUnits},
    },
    h264::{
        H264Decoder, START_CODE_PREFIX,
        bits::unescape,
        decoder::Planned,
        decoding::CodedSlice,
        fault::Fault,
        output::Shown,
        parameters::{
            picture_set::{BidirectionalWeights, PictureSet},
            sequence::{OrderCount, Sequence},
            sequence_number,
        },
        payload_of,
        picture::FrameBuffer,
        references::{Mark, Stored, lists::Listed},
        sets_of_record,
        slice_header::{FilterEdges, Parity, SliceKind, Weight, Weights},
        units::UnitType,
    },
};

const BITS_OF_UNIT_HEADER: usize = 8;

/// Syntax elements of the sequence parameter set, clause 7.4.2.1.1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequenceFacts {
    pub profile: u8,
    /// `constraint_set0_flag` is the highest bit.
    pub constraints: u8,
    pub level: u8,
    /// In macroblocks.
    pub width: u32,
    /// Of a whole frame, in macroblocks.
    pub height: u32,
    pub chroma: Chroma,
    pub separate_planes: bool,
    pub bit_depth: u8,
    pub bypasses_transform: bool,
    pub frame_num_bits: u32,
    /// `pic_order_cnt_type`
    pub order_kind: u8,
    /// Of `pic_order_cnt_lsb`, zero for the other types.
    pub order_bits: u32,
    /// `delta_pic_order_always_zero_flag`
    pub order_lacks_deltas: bool,
    pub reference_frames: u32,
    /// Frames that wait for later ones or are referred to, at most.
    pub buffer_frames: u32,
    pub allows_gaps: bool,
    pub frames_only: bool,
    pub adaptive_fields: bool,
    pub direct_8x8: bool,
}

/// Syntax elements of the picture parameter set, clause 7.4.2.2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PictureFacts {
    pub uses_cabac: bool,
    /// `bottom_field_pic_order_in_frame_present_flag`
    pub has_bottom_order: bool,
    pub has_slice_groups: bool,
    /// Lengths of the reference lists when a slice does not say.
    pub references: [u32; 2],
    pub weights_predicted: bool,
    /// `weighted_bipred_idc`
    pub bidirectional_weights: u8,
    /// `pic_init_qp_minus26` and `pic_init_qs_minus26`
    pub quantisers: [i32; 2],
    pub chroma_offsets: [i32; 2],
    pub controls_filter: bool,
    pub constrained_intra: bool,
    pub has_redundant_slices: bool,
    pub transform_8x8: bool,
    /// Weights of 4x4 blocks row by row, in the order of table 7-2.
    pub scaling_4x4: [[u8; 16]; 6],
    /// Those of 8x8 blocks, intra and inter of luma.
    pub scaling_8x8: [[u8; 64]; 2],
}

/// A frame of the decoded picture buffer that is marked as used for reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredFrame {
    pub surface: u32,
    pub is_long: bool,
    /// `frame_num`, or `LongTermFrameIdx` of a long-term reference.
    pub index: u32,
    /// Whether the top and the bottom field are references.
    pub fields: [bool; 2],
    /// Order counts of both fields, zero for one that is not decoded yet.
    pub orders: [i32; 2],
}

/// An entry of a reference list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListEntry {
    /// `surface` may be one that was never decoded into where the stream lacks a picture.
    pub frame: StoredFrame,
    /// The field meant, `None` for the frame.
    pub field: Option<Field>,
}

/// `pred_weight_table`, clause 7.4.3.2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SliceWeights {
    /// Binary logarithms of the denominators of luma and of chroma.
    pub shifts: [u32; 2],
    /// Weight and offset as they are coded, by list, reference and plane.
    pub lists: [Vec<[(i32, i32); 3]>; 2],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SliceType {
    P,
    B,
    I,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SliceJob {
    /// The whole NAL unit with its header and escapes.
    pub unit: Vec<u8>,
    /// Where `slice_data` begins, counted from the first bit of the unit without the escapes.
    pub data_position: usize,
    /// `first_mb_in_slice`
    pub first_macroblock: u32,
    pub kind: SliceType,
    pub direct_spatial: bool,
    pub cabac_init: u8,
    /// `slice_qp_delta`
    pub quantiser_change: i32,
    /// `disable_deblocking_filter_idc`
    pub filter: u8,
    /// `slice_alpha_c0_offset_div2` and `slice_beta_offset_div2`
    pub filter_offsets: [i32; 2],
    pub lists: [Vec<ListEntry>; 2],
    pub weights: Option<SliceWeights>,
}

/// A frame or a field to decode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PictureJob {
    pub surface: u32,
    pub sequence: SequenceFacts,
    pub picture: PictureFacts,
    pub field: Option<Field>,
    /// The first field of the frame is in the surface already.
    pub is_second_field: bool,
    /// Constrained prediction in pairs of macroblocks by the rule of x264, not by that of the standard.
    pub deviates_like_x264: bool,
    pub is_idr: bool,
    pub is_reference: bool,
    pub frame_num: u32,
    /// Order counts of both fields.
    pub orders: [i32; 2],
    pub references: Vec<StoredFrame>,
    pub slices: Vec<SliceJob>,
}

/// `profile_idc`, the constraint flags and `level_idc`.
type Profile = [u8; 3];

pub struct H264Planner {
    decoder: H264Decoder,
    /// By the number of the sequence parameter set.
    profiles: BTreeMap<u32, Profile>,
    steps: VecDeque<Step<PictureJob>>,
    /// Surfaces that were decoded into.
    used: Vec<(u32, Weak<FrameBuffer>)>,
}

impl H264Planner {
    /// `config` is the same as for the decoder.
    pub fn new(config: &[u8], limits: Limits) -> Result<Self> {
        let mut decoder = H264Decoder::new(config, limits)?;
        decoder.decoder.plan_only();
        let mut planner = Self {
            decoder,
            profiles: BTreeMap::new(),
            steps: VecDeque::new(),
            used: Vec::new(),
        };
        planner.note_config(config);
        Ok(planner)
    }

    fn note_config(&mut self, config: &[u8]) {
        if config.starts_with(START_CODE_PREFIX) {
            self.note_profiles(config, Framing::StartCodes);
        } else {
            for unit in sets_of_record(config).unwrap_or_default() {
                self.note_profile(unit);
            }
        }
    }

    fn note_profiles(&mut self, data: &[u8], framing: Framing) {
        for (_, unit) in NalUnits::new(data, framing, 0).flatten() {
            self.note_profile(unit);
        }
    }

    fn note_profile(&mut self, unit: &[u8]) {
        let Some(payload) = payload_of(unit, UnitType::SequenceSet).map(unescape) else {
            return;
        };
        if let (Some(&profile), Ok(id)) = (payload.first_chunk(), sequence_number(&payload)) {
            self.profiles.insert(id, profile);
        }
    }

    fn collect(&mut self) -> Result<()> {
        let mut result = Ok(());
        for planned in self.decoder.decoder.take_planned() {
            let buffer = &planned.coded.buffer;
            if !self.used.iter().any(|(number, _)| *number == buffer.number) {
                self.used.push((buffer.number, Arc::downgrade(buffer)));
            }
            let profile = self.profiles.get(&buffer.sequence.id).copied().unwrap_or_default();
            match job(planned, profile) {
                Ok(mut job) => {
                    job.deviates_like_x264 = self.decoder.decoder.follows_x264()
                        && job.field.is_none()
                        && job.sequence.adaptive_fields
                        && job.picture.constrained_intra;
                    self.steps.push_back(Step::Decode(job));
                }
                Err(error) => result = result.and(Err(error)),
            }
        }
        while let Some(shown) = self.decoder.decoder.take_shown() {
            self.steps.push_back(Step::Show(shown_picture(&shown)));
        }
        let steps = &mut self.steps;
        self.used.retain(|(number, buffer)| {
            let is_needed = buffer.strong_count() > 0;
            if !is_needed {
                steps.push_back(Step::Release(*number));
            }
            is_needed
        });
        result
    }
}

impl PicturePlanner for H264Planner {
    type Job = PictureJob;

    fn send(&mut self, packet: &Packet<'_>) -> Result<()> {
        if let Some(config) = &packet.new_config {
            self.note_config(config);
        }
        let framing = packet
            .new_config
            .as_ref()
            .map_or(self.decoder.framing, |config| crate::decoders::h264::framing(config));
        self.note_profiles(&packet.data, framing);
        let result = self.decoder.send_units(packet);
        self.collect().and(result)
    }

    fn next_step(&mut self) -> Option<Step<PictureJob>> {
        self.steps.pop_front()
    }

    fn flush(&mut self) -> Result<()> {
        self.decoder.decoder.finish();
        self.collect()
    }
}

const fn field_of(parity: Parity) -> Field {
    match parity {
        Parity::Top => Field::Top,
        Parity::Bottom => Field::Bottom,
    }
}

fn shown_picture(shown: &Shown) -> ShownPicture {
    let sequence = &shown.buffer.sequence;
    ShownPicture {
        surface: shown.buffer.number,
        shape: FrameShape {
            left: sequence.crop.left,
            top: sequence.crop.top,
            width: sequence.crop.width,
            height: sequence.crop.height,
            chroma: sequence.format.chroma,
            bit_depth: sequence.format.bit_depth as u8,
            color: sequence.display.color,
            pixel_aspect: sequence.display.pixel_aspect,
        },
        pts: shown.pts,
        damaged: shown.buffer.is_damaged(),
        only: shown.only.map(field_of),
    }
}

fn job(planned: Planned, profile: Profile) -> Result<PictureJob> {
    let Planned {
        coded,
        is_second_field,
        stored,
    } = planned;
    const NO_SLICES: Fault = Fault::Invalid("H.264 picture without slices");
    let first = coded.slices.first().ok_or_else(|| NO_SLICES.at(coded.offset))?;
    let header = first.header.clone();
    let references: Vec<_> = stored
        .iter()
        .filter(|entry| !entry.is_absent && entry.marks != [Mark::Unused; 2])
        .map(stored_frame)
        .collect();
    let sequence = header.sequence();
    let macroblocks = sequence.width * sequence.height / if header.field.is_some() { 2 } else { 1 };
    let in_pairs = if header.is_adaptive() { 2 } else { 1 };
    let mut slices = Vec::with_capacity(coded.slices.len());
    for slice in coded.slices {
        // drivers trust these numbers
        if slice.header.first_macroblock.saturating_mul(in_pairs) >= macroblocks {
            return Err(Fault::SliceOutside.at(slice.offset));
        }
        if slice.header.kind.is_switching() {
            return Err(Fault::Unsupported("SP and SI slices in hardware").at(slice.offset));
        }
        if slice.partitions.is_some() {
            return Err(Fault::Unsupported("data partitioning in hardware").at(slice.offset));
        }
        slices.push(slice_job(slice, &references, sequence.format.bit_depth));
    }
    Ok(PictureJob {
        surface: coded.buffer.number,
        sequence: sequence_facts(sequence, profile),
        picture: picture_facts(&header.set),
        field: header.field.map(field_of),
        is_second_field,
        deviates_like_x264: false,
        is_idr: header.restart.is_some(),
        is_reference: header.is_reference,
        frame_num: header.frame_num,
        orders: coded.orders,
        references,
        slices,
    })
}

fn stored_frame(entry: &Stored<Arc<FrameBuffer>>) -> StoredFrame {
    let is_long = entry.marks.contains(&Mark::Long);
    let mark = if is_long { Mark::Long } else { Mark::Short };
    StoredFrame {
        surface: entry.picture.number,
        is_long,
        index: if is_long { entry.long_index } else { entry.frame_num },
        fields: entry.marks.map(|of_field| of_field == mark),
        orders: known_orders(entry.orders),
    }
}

/// Fields that are not decoded have the largest number there is.
fn known_orders(orders: [i32; 2]) -> [i32; 2] {
    orders.map(|order| if order == i32::MAX { 0 } else { order })
}

fn slice_job(slice: CodedSlice, references: &[StoredFrame], bit_depth: u32) -> SliceJob {
    let header = &slice.header;
    let lists = slice.lists.each_ref().map(|list| {
        let entries = list.iter().flatten();
        entries.map(|listed| list_entry(listed, references)).collect()
    });
    SliceJob {
        data_position: BITS_OF_UNIT_HEADER + slice.position,
        first_macroblock: header.first_macroblock,
        kind: match header.kind {
            SliceKind::P | SliceKind::SwitchingP => SliceType::P,
            SliceKind::B => SliceType::B,
            SliceKind::I | SliceKind::SwitchingI => SliceType::I,
        },
        direct_spatial: header.direct_spatial,
        // the tables count from one, as zero stands for that of intra slices
        cabac_init: header.cabac_table.saturating_sub(1) as u8,
        quantiser_change: header.quantiser - header.set.quantiser,
        filter: match header.filter.edges {
            FilterEdges::All => 0,
            FilterEdges::None => 1,
            FilterEdges::InsideSlice => 2,
        },
        filter_offsets: [header.filter.alpha_offset / 2, header.filter.beta_offset / 2],
        lists,
        weights: header.weights.as_ref().map(|weights| slice_weights(weights, bit_depth)),
        unit: slice.unit,
    }
}

fn list_entry(listed: &Listed<Arc<FrameBuffer>>, references: &[StoredFrame]) -> ListEntry {
    let known = (references.iter())
        .find(|frame| frame.surface == listed.picture.number && frame.is_long == listed.is_long)
        .copied();
    ListEntry {
        frame: known.unwrap_or(StoredFrame {
            surface: listed.picture.number,
            is_long: listed.is_long,
            index: 0,
            fields: [true; 2],
            orders: known_orders(listed.orders),
        }),
        field: listed.field.map(field_of),
    }
}

fn slice_weights(weights: &Weights, bit_depth: u32) -> SliceWeights {
    let scale = 1_i32 << (bit_depth - 8);
    let coded = |weight: Weight| (weight.factor, weight.offset / scale);
    SliceWeights {
        shifts: weights.shifts,
        lists: (weights.lists.each_ref()).map(|list| list.iter().map(|planes| planes.map(coded)).collect()),
    }
}

fn sequence_facts(sequence: &Sequence, [profile, constraints, level]: Profile) -> SequenceFacts {
    let (order_kind, order_bits, order_lacks_deltas) = match &sequence.order {
        OrderCount::Coded { bits } => (0, *bits, false),
        OrderCount::Expected(expected) => (1, 0, !expected.has_deltas),
        OrderCount::Decoding => (2, 0, false),
    };
    SequenceFacts {
        profile,
        constraints,
        level,
        width: sequence.width,
        height: sequence.height,
        chroma: sequence.format.chroma,
        separate_planes: sequence.format.separate_planes,
        bit_depth: sequence.format.bit_depth as u8,
        bypasses_transform: sequence.bypasses_transform,
        frame_num_bits: sequence.frame_num_bits,
        order_kind,
        order_bits,
        order_lacks_deltas,
        reference_frames: sequence.reference_frames,
        buffer_frames: sequence.buffer_frames,
        allows_gaps: sequence.allows_gaps,
        frames_only: sequence.frames_only,
        adaptive_fields: sequence.adaptive_fields,
        direct_8x8: sequence.direct_8x8,
    }
}

fn picture_facts(set: &PictureSet) -> PictureFacts {
    const MIDDLE_QUANTISER: i32 = 26;
    let [intra, inter, ..] = set.scaling.large;
    PictureFacts {
        uses_cabac: set.uses_cabac,
        has_bottom_order: set.has_bottom_order,
        has_slice_groups: set.groups.is_some(),
        references: set.references,
        weights_predicted: set.weights_predicted,
        bidirectional_weights: match set.bidirectional_weights {
            BidirectionalWeights::Equal => 0,
            BidirectionalWeights::Explicit => 1,
            BidirectionalWeights::Implicit => 2,
        },
        quantisers: [set.quantiser, set.switching_quantiser].map(|quantiser| quantiser - MIDDLE_QUANTISER),
        chroma_offsets: set.chroma_offsets,
        controls_filter: set.controls_filter,
        constrained_intra: set.constrained_intra,
        has_redundant_slices: set.has_redundant_slices,
        transform_8x8: set.transform_8x8,
        scaling_4x4: set.scaling.small,
        scaling_8x8: [intra, inter],
    }
}

#[cfg(test)]
mod tests;
