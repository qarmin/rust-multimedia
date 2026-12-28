//! Probabilities of the coded elements and their updates in the compressed header, VP9 bitstream specification,
//! section 6.3.

use super::{
    block::{Reference, TransformSize},
    header::FrameHeader,
    probability_tables as defaults,
    tables::UPDATE_ORDER,
};
use crate::decoders::common::bool_decoder::BoolDecoder;

/// Of an update being present.
const NO_UPDATE: u8 = 252;
const MAX_PROBABILITY: i32 = 255;
/// Contexts in the lowest band of coefficients, which holds only the first one.
pub(super) const DC_CONTEXTS: usize = 3;

/// By plane type, prediction, band and context: more coefficients, not zero, not one.
pub(super) type CoefficientProbabilities = [[[[[u8; 3]; 6]; 6]; 2]; 2];

/// Of the row or the column of a vector.
#[derive(Clone, Debug)]
pub(super) struct VectorProbabilities {
    pub(super) sign: u8,
    pub(super) class: [u8; 10],
    pub(super) class0_bit: u8,
    pub(super) bits: [u8; 10],
    pub(super) class0_fraction: [[u8; 3]; 2],
    pub(super) fraction: [u8; 3],
    pub(super) class0_high_precision: u8,
    pub(super) high_precision: u8,
}

#[derive(Clone, Debug)]
pub(super) struct Probabilities {
    /// By largest size, context and node.
    pub(super) transform: [[[u8; 3]; 2]; 4],
    pub(super) skip: [u8; 3],
    pub(super) coefficients: [CoefficientProbabilities; 4],
    pub(super) partition: [[u8; 3]; 16],
    pub(super) luma_mode: [[u8; 9]; 4],
    pub(super) chroma_mode: [[u8; 9]; 10],
    pub(super) is_inter: [u8; 4],
    pub(super) is_compound: [u8; 5],
    pub(super) compound_reference: [u8; 5],
    pub(super) single_reference: [[u8; 2]; 5],
    pub(super) inter_mode: [[u8; 3]; 7],
    pub(super) interpolation: [[u8; 2]; 4],
    pub(super) vector_joint: [u8; 3],
    pub(super) vector: [VectorProbabilities; 2],
}

impl Default for Probabilities {
    fn default() -> Self {
        Self {
            transform: defaults::TX_SIZE,
            skip: defaults::SKIP,
            coefficients: defaults::COEFFICIENT,
            partition: defaults::PARTITION,
            luma_mode: defaults::Y_MODE,
            chroma_mode: defaults::UV_MODE,
            is_inter: defaults::IS_INTER,
            is_compound: defaults::COMP_MODE,
            compound_reference: defaults::COMP_REF,
            single_reference: defaults::SINGLE_REF,
            inter_mode: defaults::INTER_MODE,
            interpolation: defaults::INTERP_FILTER,
            vector_joint: defaults::MV_JOINT,
            vector: std::array::from_fn(|axis| VectorProbabilities {
                sign: defaults::MV_SIGN[axis],
                class: defaults::MV_CLASS[axis],
                class0_bit: defaults::MV_CLASS0_BIT[axis],
                bits: defaults::MV_BITS[axis],
                class0_fraction: defaults::MV_CLASS0_FR[axis],
                fraction: defaults::MV_FR[axis],
                class0_high_precision: defaults::MV_CLASS0_HP[axis],
                high_precision: defaults::MV_HP[axis],
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TransformMode {
    /// The largest that fits the block, up to this size.
    UpTo(TransformSize),
    ByBlock,
}

impl TransformMode {
    pub(super) const fn largest(self) -> TransformSize {
        match self {
            Self::UpTo(size) => size,
            Self::ByBlock => TransformSize::T32x32,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReferenceMode {
    Single,
    Compound,
    ByBlock,
}

/// The references of compound prediction: one of them is the same in all blocks.
#[derive(Clone, Copy, Debug)]
pub(super) struct CompoundReferences {
    pub(super) fixed: Reference,
    pub(super) variable: [Reference; 2],
}

impl CompoundReferences {
    fn new(sign_bias: [bool; 4]) -> Self {
        use Reference::{Alternate, Golden, Last};
        let [_, last, golden, alternate] = sign_bias;
        let (fixed, variable) = if last == golden {
            (Alternate, [Last, Golden])
        } else if last == alternate {
            (Golden, [Last, Alternate])
        } else {
            (Last, [Golden, Alternate])
        };
        Self { fixed, variable }
    }
}

/// What the compressed header says besides probabilities.
#[derive(Clone, Copy, Debug)]
pub(super) struct Modes {
    pub(super) transform: TransformMode,
    pub(super) reference: ReferenceMode,
    pub(super) compound: CompoundReferences,
}

/// Number of the step, small ones coded shorter.
#[expect(clippy::same_functions_in_if_condition, reason = "each call reads the next bit")]
fn read_step(bits: &mut BoolDecoder<'_>) -> usize {
    let value = if !bits.flag() {
        bits.literal(4)
    } else if !bits.flag() {
        bits.literal(4) + 16
    } else if !bits.flag() {
        bits.literal(5) + 32
    } else {
        let value = bits.literal(7);
        if value < 65 {
            value + 64
        } else {
            (value << 1) - 1 + u32::from(bits.flag())
        }
    };
    value as usize
}

/// Goes back and forth around the center with growing distance, then on in the only direction left.
const fn recenter(value: i32, center: i32) -> i32 {
    if value > 2 * center {
        value
    } else if value & 1 == 1 {
        center - ((value + 1) >> 1)
    } else {
        center + (value >> 1)
    }
}

fn apply_step(probability: u8, step: usize) -> u8 {
    // the format has no larger ones
    let distance = i32::from(UPDATE_ORDER[step.min(UPDATE_ORDER.len() - 1)]);
    let center = i32::from(probability) - 1;
    let result = if center << 1 <= MAX_PROBABILITY {
        1 + recenter(distance, center)
    } else {
        MAX_PROBABILITY - recenter(distance, MAX_PROBABILITY - 1 - center)
    };
    result as u8
}

fn update<'a>(bits: &mut BoolDecoder<'_>, probabilities: impl IntoIterator<Item = &'a mut u8>) {
    for probability in probabilities {
        if bits.bool(NO_UPDATE) {
            *probability = apply_step(*probability, read_step(bits));
        }
    }
}

fn update_vector<'a>(bits: &mut BoolDecoder<'_>, probabilities: impl IntoIterator<Item = &'a mut u8>) {
    for probability in probabilities {
        if bits.bool(NO_UPDATE) {
            *probability = (bits.literal(7) << 1 | 1) as u8;
        }
    }
}

fn read_transform_mode(bits: &mut BoolDecoder<'_>, is_lossless: bool) -> TransformMode {
    if is_lossless {
        return TransformMode::UpTo(TransformSize::T4x4);
    }
    let size = TransformSize::ALL[bits.literal(2) as usize];
    if size == TransformSize::T32x32 && bits.flag() {
        TransformMode::ByBlock
    } else {
        TransformMode::UpTo(size)
    }
}

fn read_reference_mode(bits: &mut BoolDecoder<'_>, sign_bias: [bool; 4]) -> ReferenceMode {
    let [_, last, golden, alternate] = sign_bias;
    let allows_compound = last != golden || last != alternate;
    if !allows_compound || !bits.flag() {
        ReferenceMode::Single
    } else if bits.flag() {
        ReferenceMode::ByBlock
    } else {
        ReferenceMode::Compound
    }
}

impl Probabilities {
    pub(super) fn read_updates(&mut self, bits: &mut BoolDecoder<'_>, header: &FrameHeader) -> Modes {
        let transform = read_transform_mode(bits, header.quantization.is_lossless());
        if transform == TransformMode::ByBlock {
            for largest in 1..self.transform.len() {
                for probabilities in &mut self.transform[largest] {
                    update(bits, &mut probabilities[..largest]);
                }
            }
        }
        for size in 0..=transform.largest() as usize {
            if bits.flag() {
                for bands in self.coefficients[size].iter_mut().flatten() {
                    let (dc, ac) = bands.split_at_mut(1);
                    update(bits, dc[0][..DC_CONTEXTS].iter_mut().flatten());
                    update(bits, ac.iter_mut().flatten().flatten());
                }
            }
        }
        update(bits, &mut self.skip);
        let mut reference = ReferenceMode::Single;
        if !header.is_intra() {
            update(bits, self.inter_mode.iter_mut().flatten());
            if header.interpolation.is_none() {
                update(bits, self.interpolation.iter_mut().flatten());
            }
            update(bits, &mut self.is_inter);
            reference = read_reference_mode(bits, header.sign_bias);
            if reference == ReferenceMode::ByBlock {
                update(bits, &mut self.is_compound);
            }
            if reference != ReferenceMode::Compound {
                update(bits, self.single_reference.iter_mut().flatten());
            }
            if reference != ReferenceMode::Single {
                update(bits, &mut self.compound_reference);
            }
            update(bits, self.luma_mode.iter_mut().flatten());
            update(bits, self.partition.iter_mut().flatten());
            self.read_vector_updates(bits, header.high_precision);
        }
        Modes {
            transform,
            reference,
            compound: CompoundReferences::new(header.sign_bias),
        }
    }

    fn read_vector_updates(&mut self, bits: &mut BoolDecoder<'_>, high_precision: bool) {
        update_vector(bits, &mut self.vector_joint);
        for axis in &mut self.vector {
            update_vector(bits, [&mut axis.sign]);
            update_vector(bits, &mut axis.class);
            update_vector(bits, [&mut axis.class0_bit]);
            update_vector(bits, &mut axis.bits);
        }
        for axis in &mut self.vector {
            update_vector(bits, axis.class0_fraction.iter_mut().flatten());
            update_vector(bits, &mut axis.fraction);
        }
        if high_precision {
            for axis in &mut self.vector {
                update_vector(bits, [&mut axis.class0_high_precision, &mut axis.high_precision]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_step_leads_to_another_valid_probability() {
        for probability in 1..=u8::MAX {
            let mut seen = [false; 256];
            for step in 0..UPDATE_ORDER.len() - 1 {
                seen[usize::from(apply_step(probability, step))] = true;
            }
            assert!(!seen[0]);
            assert_eq!(seen.iter().filter(|&&is_seen| is_seen).count(), UPDATE_ORDER.len() - 1);
        }
    }
}
