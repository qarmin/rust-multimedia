//! Prediction and coding of motion vectors for blocks.

use crate::encoders::vp9::{
    inter::Surroundings,
    probabilities::{Axis, Probabilities, VECTOR_JOINT, axis},
    symbols::{Price, Sink},
    tables::{VECTOR_CANDIDATES, VECTOR_CLASS_TREE, VECTOR_FRACTION_TREE, VECTOR_JOINT_TREE},
    types::{BlockSize, Mode, RefKind, Refs, Vector},
};

/// Vectors of eighths of a sample, where the prediction is small enough to allow them.
pub const HIGH_PRECISION: bool = true;
const LARGE_VECTOR: u16 = 8;

/// Whether the eighths of a vector next to this prediction are coded.
pub fn has_eighths(best: Vector) -> bool {
    HIGH_PRECISION && best.row.unsigned_abs() >> 3 < LARGE_VECTOR && best.column.unsigned_abs() >> 3 < LARGE_VECTOR
}

/// How far a predicted vector may point out of the picture, in eighths of a sample.
const CANDIDATE_BORDER: i32 = 16 << 3;
const BEST_BORDER: i32 = (160 - 4) << 3;
const NEAREST_NEIGHBOURS: usize = 2;
const MAX_VECTOR_STEPS: i32 = 1 << 12;

/// What the neighbours say about a block.
#[derive(Clone, Copy, Default)]
pub struct Neighbour {
    pub refs: Refs,
    pub mode: Mode,
    pub vectors: [Vector; 2],
}

/// The first two different vectors.
#[derive(Default)]
struct Found([Option<Vector>; 2]);

impl Found {
    fn add(&mut self, vector: Vector) {
        match self.0 {
            [None, _] => self.0[0] = Some(vector),
            [Some(first), None] if first != vector => self.0[1] = Some(vector),
            _ => {}
        }
    }

    const fn is_full(&self) -> bool {
        self.0[1].is_some()
    }
}

/// The blocks around a block, by (row, column) offsets.
pub trait Lookup {
    fn neighbour(&self, column: usize, row: usize, offset: [i8; 2]) -> Option<Neighbour>;
    /// The same place in the frame before.
    fn before(&self, column: usize, row: usize) -> Option<Neighbour>;
    /// Whether vectors into two frames point into opposite directions of time, as this frame uses their numbers.
    fn are_opposite(&self, a: RefKind, b: RefKind) -> bool;
}

const fn mode_context(sum: u32) -> usize {
    match sum {
        0 => 2,
        1 | 4 => 3,
        2 => 4,
        3 => 1,
        6 => 0,
        18 => 6,
        _ => 5,
    }
}

const fn mode_value(mode: Mode) -> u32 {
    match mode {
        Mode::Nearest | Mode::Near => 0,
        Mode::Zero => 3,
        Mode::New => 1,
        _ => 9,
    }
}

pub fn inter_mode_context(lookup: &impl Lookup, column: usize, row: usize, size: BlockSize) -> usize {
    let nearest = &VECTOR_CANDIDATES[size as usize][..NEAREST_NEIGHBOURS];
    mode_context(
        nearest
            .iter()
            .filter_map(|&offset| lookup.neighbour(column, row, offset))
            .map(|neighbour| mode_value(neighbour.mode))
            .sum(),
    )
}

fn clamp_vector(vector: Vector, around: &Surroundings, border: i32) -> Vector {
    let clamp = |value: i16, position: usize, length: usize, end: usize| {
        let before = -(position as i32 * 64);
        let behind = (end as i32 - length as i32 - position as i32) * 64;
        i32::from(value).min(behind + border).max(before - border) as i16
    };
    Vector {
        row: clamp(vector.row, around.row, around.size.rows(), around.rows),
        column: clamp(vector.column, around.column, around.size.columns(), around.columns),
    }
}

/// The vectors into the frame `wanted` that the modes `Nearest` and `Near` stand for (section 6.5.1 of the specification).
pub fn predictions(lookup: &impl Lookup, around: &Surroundings, wanted: RefKind) -> [Vector; 2] {
    let neighbours = || {
        VECTOR_CANDIDATES[around.size as usize]
            .iter()
            .map(|&offset| lookup.neighbour(around.column, around.row, offset))
            .chain([lookup.before(around.column, around.row)])
            .flatten()
    };
    let mut found = Found::default();
    for neighbour in neighbours() {
        if let Some(index) = neighbour.refs.iter().position(|&kind| kind == Some(wanted)) {
            found.add(neighbour.vectors[index]);
        }
        if found.is_full() {
            break;
        }
    }
    // vectors into other frames help where there are too few
    for neighbour in neighbours() {
        if found.is_full() {
            break;
        }
        let is_same = neighbour.vectors[0] == neighbour.vectors[1];
        for (index, (kind, vector)) in neighbour.refs.into_iter().zip(neighbour.vectors).enumerate() {
            let Some(kind) = kind.filter(|&kind| kind != wanted) else {
                continue;
            };
            if index == 0 || !is_same {
                found.add(if lookup.are_opposite(kind, wanted) {
                    vector.turned()
                } else {
                    vector
                });
            }
        }
    }
    found.0.map(Option::unwrap_or_default).map(|vector| {
        let vector = clamp_vector(vector, around, CANDIDATE_BORDER);
        let kept = if has_eighths(vector) {
            vector
        } else {
            Vector {
                row: vector.row - vector.row % 2,
                column: vector.column - vector.column % 2,
            }
        };
        clamp_vector(kept, around, BEST_BORDER)
    })
}

fn write_component(sink: &mut impl Sink, axis: Axis, difference: i32, eighths: bool) {
    let magnitude = difference.abs() - 1;
    sink.put(difference < 0, axis.sign);
    // an eighth that is not coded counts as set
    let put_eighth = |sink: &mut _, index: usize| {
        if eighths {
            Sink::put(sink, magnitude & 1 == 1, index);
        } else {
            Sink::count(sink, true, index);
        }
    };
    let fraction = ((magnitude >> 1) & 3) as usize;
    if magnitude < 16 {
        sink.tree(&VECTOR_CLASS_TREE, axis.class, 0);
        let whole = (magnitude >> 3) as usize;
        sink.put(whole == 1, axis.class0_bit);
        sink.tree(
            &VECTOR_FRACTION_TREE,
            axis.class0_fraction + FRACTION_NODES * whole,
            fraction,
        );
        put_eighth(sink, axis.class0_eighth);
        return;
    }
    let class = magnitude.ilog2() - 3;
    sink.tree(&VECTOR_CLASS_TREE, axis.class, class as usize);
    let whole = (magnitude - (8 << class)) >> 3;
    for index in 0..class {
        sink.put((whole >> index) & 1 == 1, axis.bits + index as usize);
    }
    sink.tree(&VECTOR_FRACTION_TREE, axis.fraction, fraction);
    put_eighth(sink, axis.eighth);
}

/// Writes the difference of a vector to the prediction; without eighths both are even.
pub fn write_vector(sink: &mut impl Sink, vector: Vector, best: Vector) {
    let rows = i32::from(vector.row) - i32::from(best.row);
    let columns = i32::from(vector.column) - i32::from(best.column);
    let eighths = has_eighths(best);
    debug_assert!(eighths || (rows % 2 == 0 && columns % 2 == 0));
    debug_assert!(rows.abs() < MAX_VECTOR_STEPS * 2 && columns.abs() < MAX_VECTOR_STEPS * 2);
    let joint = usize::from(rows != 0) * 2 + usize::from(columns != 0);
    sink.tree(&VECTOR_JOINT_TREE, VECTOR_JOINT, joint);
    if rows != 0 {
        write_component(sink, axis(0), rows, eighths);
    }
    if columns != 0 {
        write_component(sink, axis(1), columns, eighths);
    }
}

const FRACTION_NODES: usize = 3;
/// Differences whose price is kept, larger ones cost as much as the last.
const KEPT_DIFFERENCES: usize = 4096;

/// What the differences of vectors cost with the probabilities of a frame.
pub struct VectorPrices {
    joints: [u32; 4],
    /// By having eighths and axis.
    components: [[Vec<u16>; 2]; 2],
}

impl VectorPrices {
    pub fn new(probabilities: &Probabilities) -> Self {
        let price = |write: &dyn Fn(&mut Price<'_>)| {
            let mut price = Price::new(probabilities);
            write(&mut price);
            price.total
        };
        Self {
            joints: std::array::from_fn(|joint| price(&|sink| sink.tree(&VECTOR_JOINT_TREE, VECTOR_JOINT, joint))),
            components: [false, true].map(|eighths| {
                [0, 1].map(|index| {
                    (0..KEPT_DIFFERENCES as i32)
                        .map(|difference| {
                            if difference == 0 {
                                0
                            } else {
                                price(&|sink| write_component(sink, axis(index), difference, eighths)) as u16
                            }
                        })
                        .collect()
                })
            }),
        }
    }

    pub fn of(&self, vector: Vector, best: Vector) -> u32 {
        let differences = [
            i32::from(vector.row) - i32::from(best.row),
            i32::from(vector.column) - i32::from(best.column),
        ];
        let joint = usize::from(differences[0] != 0) * 2 + usize::from(differences[1] != 0);
        let axes = &self.components[usize::from(has_eighths(best))];
        let prices = differences.iter().zip(axes).map(|(difference, prices)| {
            let place = (difference.unsigned_abs() as usize).min(KEPT_DIFFERENCES - 1);
            u32::from(prices[place])
        });
        self.joints[joint] + prices.sum::<u32>()
    }
}
