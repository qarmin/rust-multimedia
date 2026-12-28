//! Picture parameter sets, clause 7.3.2.2.

use std::sync::Arc;

use super::{groups::SliceGroups, scaling::ScalingLists, sequence::Sequence};
use crate::decoders::{
    common::media::Chroma,
    h264::{
        bits::Fields,
        fault::{Fault, Result},
        scaling::Scales,
    },
};

pub(crate) const MAX_PICTURE_SET_ID: u32 = 255;
const MAX_LIST: u32 = 31;
const MIDDLE_QUANTISER: i32 = 26;
const MAX_CHROMA_OFFSET: i32 = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BidirectionalWeights {
    Equal,
    Explicit,
    /// By the distance of the pictures.
    Implicit,
}

#[derive(Debug, Clone)]
pub(crate) struct PictureSet {
    pub(crate) id: u32,
    pub(crate) sequence: Arc<Sequence>,
    pub(crate) uses_cabac: bool,
    pub(crate) has_bottom_order: bool,
    pub(crate) groups: Option<SliceGroups>,
    /// References of both lists when a slice does not say.
    pub(crate) references: [u32; 2],
    pub(crate) weights_predicted: bool,
    pub(crate) bidirectional_weights: BidirectionalWeights,
    pub(crate) quantiser: i32,
    pub(crate) switching_quantiser: i32,
    pub(crate) chroma_offsets: [i32; 2],
    pub(crate) controls_filter: bool,
    pub(crate) constrained_intra: bool,
    pub(crate) has_redundant_slices: bool,
    pub(crate) transform_8x8: bool,
    pub(crate) scaling: Box<ScalingLists>,
    pub(crate) scales: Box<Scales>,
}

/// The numbers of a set and of the sequence it belongs to.
pub(crate) fn numbers(payload: &[u8]) -> Result<(u32, u32)> {
    const MAX_SEQUENCE_ID: u32 = 31;
    let mut fields = Fields::new(payload);
    Ok((
        fields.up_to(MAX_PICTURE_SET_ID, "H.264 picture parameter set: number")?,
        fields.up_to(MAX_SEQUENCE_ID, "H.264 picture parameter set: number of its sequence")?,
    ))
}

impl PictureSet {
    pub(crate) fn parse(payload: &[u8], sequence: &Arc<Sequence>) -> Result<Self> {
        let mut fields = Fields::new(payload);
        let id = fields.up_to(MAX_PICTURE_SET_ID, "H.264 picture parameter set: number")?;
        let _sequence = fields.unsigned()?;
        let uses_cabac = fields.flag()?;
        let has_bottom_order = fields.flag()?;
        let groups = SliceGroups::read(&mut fields, sequence)?;
        let mut list = || fields.up_to(MAX_LIST, "H.264 length of a reference list");
        let references = [1 + list()?, 1 + list()?];
        let weights_predicted = fields.flag()?;
        let bidirectional_weights = match fields.bits(2)? {
            0 => BidirectionalWeights::Equal,
            1 => BidirectionalWeights::Explicit,
            2 => BidirectionalWeights::Implicit,
            _ => return Err(Fault::Invalid("H.264 kind of weighted prediction")),
        };
        let lowest = -MIDDLE_QUANTISER - 6 * (sequence.format.bit_depth as i32 - 8);
        let quantiser = fields.signed()?;
        if !(lowest..MIDDLE_QUANTISER).contains(&quantiser) {
            return Err(Fault::Invalid("H.264 quantiser of the pictures"));
        }
        let switching_quantiser = fields.signed_up_to(MIDDLE_QUANTISER, "H.264 quantiser of switching pictures")?;
        let offset = fields.signed_up_to(MAX_CHROMA_OFFSET, "H.264 quantiser of chroma")?;
        let controls_filter = fields.flag()?;
        let constrained_intra = fields.flag()?;
        let has_redundant_slices = fields.flag()?;
        let mut scaling = sequence.scaling.clone().unwrap_or_else(|| Box::new(ScalingLists::FLAT));
        let mut transform_8x8 = false;
        let mut chroma_offsets = [offset; 2];
        if fields.has_more() {
            transform_8x8 = fields.flag()?;
            if fields.flag()? {
                let large = match (transform_8x8, sequence.format.chroma) {
                    (false, _) => 0,
                    (true, Chroma::Yuv444) => 6,
                    (true, _) => 2,
                };
                *scaling = ScalingLists::read(&mut fields, large, sequence.scaling.as_deref())?;
            }
            chroma_offsets[1] = fields.signed_up_to(MAX_CHROMA_OFFSET, "H.264 quantiser of chroma")?;
        }
        Ok(Self {
            id,
            sequence: Arc::clone(sequence),
            uses_cabac,
            has_bottom_order,
            groups,
            references,
            weights_predicted,
            bidirectional_weights,
            quantiser: quantiser + MIDDLE_QUANTISER,
            switching_quantiser: switching_quantiser + MIDDLE_QUANTISER,
            chroma_offsets,
            controls_filter,
            constrained_intra,
            has_redundant_slices,
            transform_8x8,
            scales: Scales::new(&scaling),
            scaling,
        })
    }
}
