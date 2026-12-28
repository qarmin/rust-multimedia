//! The types and the motion of inter macroblocks with CABAC (7.3.5.1 and 7.3.5.2 of ITU-T H.264).

use super::{
    cabac::{Sink, ctx, motion_difference},
    motion::{Around, Differences, LISTS, MbInfo, Motion, Partition, Shape, Split, Vector},
    syntax::{Setting, count},
};

const REF_IDX_SECOND: usize = 4;
const REF_IDX_REST: usize = 5;

/// The bins of `mb_type` in a B picture that stand in front of the type of an intra macroblock.
pub(super) const B_INTRA: &[bool] = &[true, true, true, true, false, true];
const B_QUAD: &[bool] = &[true, true, true, true, true, true];
const B_LEFT_SECOND_RIGHT_FIRST: &[bool] = &[true, true, true, true, true, false];

pub(super) fn write_b_type(sink: &mut impl Sink, setting: &Setting, bins: &[bool]) {
    for (index, &bin) in bins.iter().enumerate() {
        let increment = match index {
            0 => count(&setting.around, |info| !info.direct),
            1 => 3,
            2 if bins[1] => 4,
            _ => 5,
        };
        sink.encode(ctx::MB_TYPE_B + increment, bin);
    }
}

/// Which lists a part uses, in the order in which the types of the standard have them.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Lists {
    First,
    Second,
    Both,
}

impl Lists {
    const fn of(motion: &Motion) -> Self {
        match (motion.uses(0), motion.uses(1)) {
            (true, true) => Self::Both,
            (false, true) => Self::Second,
            _ => Self::First,
        }
    }
}

/// `mb_type` of an inter macroblock of a B picture, Table 9-37.
fn write_b_partition_type(sink: &mut impl Sink, setting: &Setting, partition: &Partition) {
    let first = Lists::of(&partition.motion[0]);
    let second = Lists::of(&partition.motion[3]);
    let mut bins = [true; 7];
    let mut four = |value: u8, tail: Option<bool>| {
        for (index, bin) in bins[2..6].iter_mut().enumerate() {
            *bin = value >> (3 - index) & 1 == 1;
        }
        bins[6] = tail == Some(true);
        if tail.is_some() { 7 } else { 6 }
    };
    let tall = partition.split == Split::Tall;
    let count = match partition.split {
        Split::Direct => return write_b_type(sink, setting, &[false]),
        Split::Quad => return write_b_type(sink, setting, B_QUAD),
        Split::Whole => match first {
            Lists::First => return write_b_type(sink, setting, &[true, false, false]),
            Lists::Second => return write_b_type(sink, setting, &[true, false, true]),
            Lists::Both => four(0, None),
        },
        Split::Wide | Split::Tall => match (first, second) {
            (Lists::First, Lists::First) => four(1 + u8::from(tall), None),
            (Lists::Second, Lists::Second) => four(3 + u8::from(tall), None),
            (Lists::First, Lists::Second) => four(5 + u8::from(tall), None),
            (Lists::Second, Lists::First) if tall => {
                return write_b_type(sink, setting, B_LEFT_SECOND_RIGHT_FIRST);
            }
            (Lists::Second, Lists::First) => four(7, None),
            (Lists::First, Lists::Both) => four(8, Some(tall)),
            (Lists::Second, Lists::Both) => four(9, Some(tall)),
            (Lists::Both, Lists::First) => four(10, Some(tall)),
            (Lists::Both, Lists::Second) => four(11, Some(tall)),
            (Lists::Both, Lists::Both) => four(12, Some(tall)),
        },
    };
    write_b_type(sink, setting, &bins[..count]);
}

/// `sub_mb_type` of a quadrant of a B picture, always of 8x8 samples.
fn write_b_quadrant_type(sink: &mut impl Sink, motion: &Motion, derived: bool) {
    let bins: &[(usize, bool)] = match (derived, Lists::of(motion)) {
        (true, _) => &[(0, false)],
        (false, Lists::First) => &[(0, true), (1, false), (3, false)],
        (false, Lists::Second) => &[(0, true), (1, false), (3, true)],
        (false, Lists::Both) => &[(0, true), (1, true), (2, false), (3, false), (3, false)],
    };
    for &(increment, bin) in bins {
        sink.encode(ctx::SUB_MB_TYPE_B + increment, bin);
    }
}

const fn quadrant_at(x: i32, y: i32) -> usize {
    (y.rem_euclid(16) / 8 * 2 + x.rem_euclid(16) / 8) as usize
}

/// `ref_idx`: unary, the first bin in the context of the neighbours that use a picture other than the nearest.
fn write_reference(sink: &mut impl Sink, around: &Around, partition: &Partition, shape: Shape, list: usize) {
    let (left, top, _) = shape.rect();
    let inside = |at: usize| !partition.derived[at] && partition.motion[at].refs[list] > 0;
    let outside =
        |info: Option<&MbInfo>, at: usize| info.is_some_and(|info| !info.derived[at] && info.motion[at].refs[list] > 0);
    let a = if left > 0 {
        inside(quadrant_at(left - 1, top))
    } else {
        outside(around.left, quadrant_at(left - 1, top))
    };
    let b = if top > 0 {
        inside(quadrant_at(left, top - 1))
    } else {
        outside(around.top, quadrant_at(left, top - 1))
    };
    let ref_idx = partition.motion[shape.first_quadrant()].refs[list];
    for bin in 0..=ref_idx {
        let context = match bin {
            0 => ctx::REF_IDX + usize::from(a) + 2 * usize::from(b),
            1 => ctx::REF_IDX + REF_IDX_SECOND,
            _ => ctx::REF_IDX + REF_IDX_REST,
        };
        sink.encode(context, bin < ref_idx);
    }
}

/// Writes the difference of a vector to its prediction; `inside` are the magnitudes of the differences of the macroblock so far.
fn write_vector(
    sink: &mut impl Sink,
    around: &Around,
    shape: Shape,
    list: usize,
    inside: &[Vector; 4],
    difference: Vector,
) {
    let (left, top, _) = shape.rect();
    let at = |info: Option<&MbInfo>, x: i32, y: i32| info.map_or((0, 0), |info| info.mvds[list][quadrant_at(x, y)]);
    let a = if left > 0 {
        inside[quadrant_at(left - 1, top)]
    } else {
        at(around.left, left - 1, top)
    };
    let b = if top > 0 {
        inside[quadrant_at(left, top - 1)]
    } else {
        at(around.top, left, top - 1)
    };
    motion_difference(sink, ctx::MVD_X, (a.0 + b.0) as u32, difference.0);
    motion_difference(sink, ctx::MVD_Y, (a.1 + b.1) as u32, difference.1);
}

fn write_p_partition_type(sink: &mut impl Sink, split: Split) {
    let bins = match split {
        Split::Direct | Split::Whole => [false, false, false],
        Split::Wide => [false, true, true],
        Split::Tall => [false, true, false],
        Split::Quad => [false, false, true],
    };
    let contexts = [0, 1, 2 + usize::from(bins[1])].map(|increment| ctx::MB_TYPE_P + increment);
    for (context, bin) in contexts.into_iter().zip(bins) {
        sink.encode(context, bin);
    }
    if split == Split::Quad {
        for _ in 0..4 {
            sink.encode(ctx::SUB_MB_TYPE, true);
        }
    }
}

/// Everything of an inter macroblock before the pattern; returns the magnitudes of the differences of the vectors.
pub(super) fn write_partition(sink: &mut impl Sink, setting: &Setting, partition: &Partition) -> Differences {
    let around = &setting.around;
    if setting.is_b() {
        write_b_partition_type(sink, setting, partition);
        if partition.split == Split::Quad {
            for (motion, derived) in partition.motion.iter().zip(partition.derived) {
                write_b_quadrant_type(sink, motion, derived);
            }
        }
    } else {
        write_p_partition_type(sink, partition.split);
    }
    let mut differences = Differences::default();
    let told = |list: usize| partition.told().filter(move |(_, motion)| motion.uses(list));
    for list in LISTS {
        if setting.references[list] > 1 {
            for (shape, _) in told(list) {
                write_reference(sink, around, partition, shape, list);
            }
        }
    }
    for list in LISTS {
        for (shape, motion) in told(list) {
            let vector = motion.vectors[list];
            // parts that come later are never looked at
            let predicted = around.predict(shape, &partition.motion, list, motion.refs[list]);
            let difference = (vector.0 - predicted.0, vector.1 - predicted.1);
            write_vector(sink, around, shape, list, &differences[list], difference);
            shape.fill(&mut differences[list], (difference.0.abs(), difference.1.abs()));
        }
    }
    differences
}
