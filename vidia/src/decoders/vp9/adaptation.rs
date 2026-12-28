//! Counts of what a frame used and the adaptation of the probabilities to them, VP9 bitstream specification, section 8.4.

use super::{
    header::FrameHeader,
    probabilities::{DC_CONTEXTS, Modes, Probabilities, TransformMode, VectorProbabilities},
    tables::{
        INTER_MODE_TREE, INTERPOLATION_TREE, INTRA_MODE_TREE, PARTITION_TREE, TRANSFORM_TREES, VECTOR_CLASS_TREE,
        VECTOR_FRACTION_TREE, VECTOR_JOINT_TREE,
    },
};

/// By plane type, prediction, band and context.
type CoefficientCounts<const N: usize> = [[[[[u32; N]; 6]; 6]; 2]; 2];

#[derive(Clone, Default)]
pub(super) struct VectorCounts {
    pub(super) sign: [u32; 2],
    pub(super) class: [u32; 11],
    pub(super) class0_bit: [u32; 2],
    pub(super) bits: [[u32; 2]; 10],
    pub(super) class0_fraction: [[u32; 4]; 2],
    pub(super) fraction: [u32; 4],
    pub(super) class0_high_precision: [u32; 2],
    pub(super) high_precision: [u32; 2],
}

#[derive(Clone, Default)]
pub(super) struct Counts {
    pub(super) transform: [[[u32; 4]; 2]; 4],
    pub(super) skip: [[u32; 2]; 3],
    /// Zero, one, more.
    pub(super) tokens: [CoefficientCounts<3>; 4],
    pub(super) more_coefficients: [CoefficientCounts<2>; 4],
    pub(super) partition: [[u32; 4]; 16],
    pub(super) luma_mode: [[u32; 10]; 4],
    pub(super) chroma_mode: [[u32; 10]; 10],
    pub(super) is_inter: [[u32; 2]; 4],
    pub(super) is_compound: [[u32; 2]; 5],
    pub(super) compound_reference: [[u32; 2]; 5],
    pub(super) single_reference: [[[u32; 2]; 2]; 5],
    pub(super) inter_mode: [[u32; 4]; 7],
    pub(super) interpolation: [[u32; 3]; 4],
    pub(super) vector_joint: [u32; 4],
    pub(super) vector: [VectorCounts; 2],
}

trait Add {
    fn add(&mut self, other: &Self);
}

impl Add for u32 {
    fn add(&mut self, other: &Self) {
        *self += other;
    }
}

impl<T: Add, const N: usize> Add for [T; N] {
    fn add(&mut self, other: &Self) {
        for (to, from) in self.iter_mut().zip(other) {
            to.add(from);
        }
    }
}

macro_rules! add_fields {
    ($type:ty: $($field:ident)*) => {
        impl Add for $type {
            fn add(&mut self, other: &Self) {
                // naming all fields makes forgetting one an error
                let Self { $($field),* } = other;
                $(self.$field.add($field);)*
            }
        }
    };
}
add_fields!(VectorCounts: sign class class0_bit bits class0_fraction fraction class0_high_precision high_precision);
add_fields!(Counts: transform skip tokens more_coefficients partition luma_mode chroma_mode is_inter is_compound
    compound_reference single_reference inter_mode interpolation vector_joint vector);

impl Counts {
    pub(super) fn add_all(&mut self, other: &Self) {
        self.add(other);
    }
}

/// How fast probabilities follow the counts.
#[derive(Clone, Copy)]
struct Rate {
    /// Count from which the influence does not grow any more.
    saturation: u32,
    max_factor: u32,
}

const MODE_RATE: Rate = Rate {
    saturation: 20,
    max_factor: 128,
};
const COEFFICIENT_RATE: Rate = Rate {
    saturation: 24,
    max_factor: 112,
};
const COEFFICIENT_RATE_AFTER_KEY: Rate = Rate {
    max_factor: 128,
    ..COEFFICIENT_RATE
};

impl Rate {
    fn merge(self, probability: &mut u8, [zeros, ones]: [u32; 2]) {
        let total = zeros + ones;
        if total == 0 {
            return;
        }
        let (zeros, wide_total) = (u64::from(zeros), u64::from(total));
        let measured = ((zeros * 256 + (wide_total >> 1)) / wide_total).clamp(1, 255) as u32;
        let factor = self.max_factor * total.min(self.saturation) / self.saturation;
        *probability = ((u32::from(*probability) * (256 - factor) + measured * factor + 128) >> 8) as u8;
    }

    /// Merges the probabilities below a node and returns how often it was reached.
    fn merge_tree(self, tree: &[i8], node: usize, probabilities: &mut [u8], counts: &[u32]) -> u32 {
        let branches = [tree[node], tree[node + 1]].map(|next| {
            if next > 0 {
                self.merge_tree(tree, next as usize, probabilities, counts)
            } else {
                counts[usize::from(next.unsigned_abs())]
            }
        });
        self.merge(&mut probabilities[node >> 1], branches);
        branches[0] + branches[1]
    }
}

fn adapt(probability: &mut u8, counts: [u32; 2]) {
    MODE_RATE.merge(probability, counts);
}

fn adapt_all<const N: usize>(probabilities: &mut [u8; N], counts: &[[u32; 2]; N]) {
    for (probability, &counts) in probabilities.iter_mut().zip(counts) {
        adapt(probability, counts);
    }
}

fn adapt_tree(tree: &[i8], probabilities: &mut [u8], counts: &[u32]) {
    MODE_RATE.merge_tree(tree, 0, probabilities, counts);
}

fn adapt_trees<const N: usize, const P: usize, const C: usize>(
    tree: &[i8],
    probabilities: &mut [[u8; P]; N],
    counts: &[[u32; C]; N],
) {
    for (probabilities, counts) in probabilities.iter_mut().zip(counts) {
        adapt_tree(tree, probabilities, counts);
    }
}

impl VectorProbabilities {
    fn adapt(&mut self, counts: &VectorCounts, high_precision: bool) {
        adapt(&mut self.sign, counts.sign);
        adapt_tree(&VECTOR_CLASS_TREE, &mut self.class, &counts.class);
        adapt(&mut self.class0_bit, counts.class0_bit);
        adapt_all(&mut self.bits, &counts.bits);
        adapt_trees(
            &VECTOR_FRACTION_TREE,
            &mut self.class0_fraction,
            &counts.class0_fraction,
        );
        adapt_tree(&VECTOR_FRACTION_TREE, &mut self.fraction, &counts.fraction);
        if high_precision {
            adapt(&mut self.class0_high_precision, counts.class0_high_precision);
            adapt(&mut self.high_precision, counts.high_precision);
        }
    }
}

impl Probabilities {
    fn adapt_coefficients(&mut self, counts: &Counts, rate: Rate) {
        for size in 0..self.coefficients.len() {
            for (plane, prediction) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                for band in 0..6 {
                    for context in 0..if band == 0 { DC_CONTEXTS } else { 6 } {
                        let [more, not_zero, not_one] = &mut self.coefficients[size][plane][prediction][band][context];
                        let [zeros, ones, others] = counts.tokens[size][plane][prediction][band][context];
                        rate.merge(more, counts.more_coefficients[size][plane][prediction][band][context]);
                        rate.merge(not_zero, [zeros, ones + others]);
                        rate.merge(not_one, [ones, others]);
                    }
                }
            }
        }
    }

    fn adapt_modes(&mut self, counts: &Counts, header: &FrameHeader, modes: Modes) {
        adapt_all(&mut self.is_inter, &counts.is_inter);
        adapt_all(&mut self.is_compound, &counts.is_compound);
        adapt_all(&mut self.compound_reference, &counts.compound_reference);
        for (probabilities, counts) in self.single_reference.iter_mut().zip(&counts.single_reference) {
            adapt_all(probabilities, counts);
        }
        adapt_trees(&INTER_MODE_TREE, &mut self.inter_mode, &counts.inter_mode);
        adapt_trees(&INTRA_MODE_TREE, &mut self.luma_mode, &counts.luma_mode);
        adapt_trees(&INTRA_MODE_TREE, &mut self.chroma_mode, &counts.chroma_mode);
        adapt_trees(&PARTITION_TREE, &mut self.partition, &counts.partition);
        adapt_all(&mut self.skip, &counts.skip);
        if header.interpolation.is_none() {
            adapt_trees(&INTERPOLATION_TREE, &mut self.interpolation, &counts.interpolation);
        }
        if modes.transform == TransformMode::ByBlock {
            for (index, tree) in TRANSFORM_TREES.iter().enumerate() {
                adapt_trees(tree, &mut self.transform[index + 1], &counts.transform[index + 1]);
            }
        }
        adapt_tree(&VECTOR_JOINT_TREE, &mut self.vector_joint, &counts.vector_joint);
        for (axis, counts) in self.vector.iter_mut().zip(&counts.vector) {
            axis.adapt(counts, header.high_precision);
        }
    }

    /// The probabilities for the next frame: those `before` this one, moved towards what was counted in it.
    pub(super) fn adapted(
        self,
        before: &Self,
        counts: &Counts,
        header: &FrameHeader,
        modes: Modes,
        follows_key: bool,
    ) -> Self {
        let mut adapted = before.clone();
        let rate = if follows_key && !header.is_intra() {
            COEFFICIENT_RATE_AFTER_KEY
        } else {
            COEFFICIENT_RATE
        };
        adapted.adapt_coefficients(counts, rate);
        if header.is_intra() {
            // these are used in frames of intra blocks, but not adapted there
            adapted.transform = self.transform;
            adapted.skip = self.skip;
        } else {
            adapted.adapt_modes(counts, header, modes);
        }
        adapted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn influence_of_counts_saturates() {
        let merged = |counts| {
            let mut probability = 100;
            MODE_RATE.merge(&mut probability, counts);
            probability
        };
        assert_eq!(merged([0, 0]), 100);
        assert_eq!(merged([20, 0]), merged([2000, 0]));
        assert_eq!(merged([20, 0]), 178);
        assert!(merged([10, 0]) < merged([20, 0]));
    }
}
