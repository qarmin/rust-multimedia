//! From which frames a block is predicted, and how that is written (section 6.4.17 of the specification).

use RefKind::{Golden, Last, Later};

use super::{FrameCoder, Place, Unit, syntax::Near};
use crate::encoders::vp9::{
    pixel::Pixel,
    probabilities::{paired_reference, reference_count, single_reference},
    symbols::Sink,
    types::{RefKind, Refs},
};

impl Unit {
    const fn is_paired(&self) -> bool {
        self.refs[1].is_some()
    }

    fn uses(&self, kind: RefKind) -> bool {
        self.refs.contains(&Some(kind))
    }

    /// The frame that a block of one reference uses, and of a pair the one that is chosen: the other one is always the later frame.
    fn first_is(&self, kind: RefKind) -> bool {
        self.refs[0] == Some(kind)
    }
}

/// The block next to a side.
enum Side {
    Nothing,
    Intra,
    Inter(Unit),
}

impl Side {
    const fn new(unit: Option<Unit>) -> Self {
        match unit {
            None => Self::Nothing,
            Some(unit) if unit.is_inter() => Self::Inter(unit),
            Some(_) => Self::Intra,
        }
    }
}

/// Of there being two references.
fn count_context(near: Near) -> usize {
    match near {
        [None, None] => 1,
        [Some(unit), None] | [None, Some(unit)] => {
            if unit.is_paired() {
                3
            } else {
                usize::from(unit.first_is(Later))
            }
        }
        [Some(above), Some(left)] => match (above.is_paired(), left.is_paired()) {
            (false, false) => usize::from(above.first_is(Later) != left.first_is(Later)),
            (false, true) => 2 + usize::from(above.first_is(Later) || !above.is_inter()),
            (true, false) => 2 + usize::from(left.first_is(Later) || !left.is_inter()),
            (true, true) => 4,
        },
    }
}

/// Of the first of two references not being the last frame.
fn paired_context(near: Near) -> usize {
    let other = |unit: &Unit| usize::from(!unit.first_is(Golden));
    match near.map(Side::new) {
        [Side::Nothing | Side::Intra, Side::Nothing | Side::Intra] => 2,
        [Side::Inter(unit), Side::Nothing] | [Side::Nothing, Side::Inter(unit)] => {
            if unit.is_paired() {
                4 * other(&unit)
            } else {
                3 * other(&unit)
            }
        }
        [Side::Inter(unit), Side::Intra] | [Side::Intra, Side::Inter(unit)] => 1 + 2 * other(&unit),
        [Side::Inter(above), Side::Inter(left)] => {
            let is_same = above.refs[0] == left.refs[0];
            if is_same && above.first_is(Golden) {
                return 0;
            }
            match (above.is_paired(), left.is_paired()) {
                (false, false) => {
                    let has = |kind| above.first_is(kind) || left.first_is(kind);
                    match (has(Later) && has(Last), is_same) {
                        (true, _) => 4,
                        (false, true) => 3,
                        (false, false) => 1,
                    }
                }
                (true, true) => 2 + 2 * usize::from(is_same),
                (is_above_paired, _) => {
                    let (pair, single) = if is_above_paired { (above, left) } else { (left, above) };
                    match (pair.first_is(Golden), single.first_is(Golden)) {
                        (true, false) => 1,
                        (false, true) => 2,
                        _ => 4,
                    }
                }
            }
        }
    }
}

/// Of the reference not being the last frame.
fn not_last_context(near: Near) -> usize {
    let of_one = |unit: Unit| {
        if unit.is_paired() {
            1 + usize::from(unit.uses(Last))
        } else {
            4 * usize::from(unit.first_is(Last))
        }
    };
    match near.map(Side::new) {
        [Side::Nothing | Side::Intra, Side::Nothing | Side::Intra] => 2,
        [Side::Inter(unit), Side::Nothing | Side::Intra] | [Side::Nothing | Side::Intra, Side::Inter(unit)] => {
            of_one(unit)
        }
        [Side::Inter(above), Side::Inter(left)] => match (above.is_paired(), left.is_paired()) {
            (false, false) => 2 * usize::from(above.first_is(Last)) + 2 * usize::from(left.first_is(Last)),
            (true, true) => 1 + usize::from(above.uses(Last) || left.uses(Last)),
            (is_above_paired, _) => {
                let (pair, single) = if is_above_paired { (above, left) } else { (left, above) };
                3 * usize::from(single.first_is(Last)) + usize::from(pair.uses(Last))
            }
        },
    }
}

/// Of a reference that is not the last frame being the later one.
fn later_context(near: Near) -> usize {
    let golden = |unit: &Unit| usize::from(unit.uses(Golden));
    match near.map(Side::new) {
        [Side::Nothing | Side::Intra, Side::Nothing | Side::Intra] => 2,
        [Side::Inter(unit), Side::Nothing] | [Side::Nothing, Side::Inter(unit)] => {
            match (unit.is_paired(), unit.first_is(Last)) {
                (true, _) => 3 * golden(&unit),
                (false, true) => 2,
                (false, false) => 4 * golden(&unit),
            }
        }
        [Side::Inter(unit), Side::Intra] | [Side::Intra, Side::Inter(unit)] => {
            match (unit.is_paired(), unit.first_is(Last)) {
                (true, _) => 1 + 2 * golden(&unit),
                (false, true) => 3,
                (false, false) => 4 * golden(&unit),
            }
        }
        [Side::Inter(above), Side::Inter(left)] => match (above.is_paired(), left.is_paired()) {
            (false, false) => match (above.first_is(Last), left.first_is(Last)) {
                (true, true) => 3,
                (true, false) => 4 * golden(&left),
                (false, true) => 4 * golden(&above),
                (false, false) => 2 * golden(&above) + 2 * golden(&left),
            },
            (true, true) if above.refs == left.refs => 3 * golden(&above),
            (true, true) => 2,
            (is_above_paired, _) => {
                let (pair, single) = if is_above_paired { (above, left) } else { (left, above) };
                match single.refs[0] {
                    Some(Golden) => 3 + golden(&pair),
                    Some(Later) => golden(&pair),
                    _ => 1 + 2 * golden(&pair),
                }
            }
        },
    }
}

impl<S: Pixel> FrameCoder<'_, S> {
    pub(super) fn write_references(&self, sink: &mut impl Sink, place: Place, refs: Refs) {
        let near = self.near(place);
        let is_pair = refs[1].is_some();
        if self.has_pairs() {
            sink.put(is_pair, reference_count(count_context(near)));
        }
        if is_pair {
            sink.put(refs[0] == Some(Golden), paired_reference(paired_context(near)));
            return;
        }
        let is_last = refs[0] == Some(Last);
        sink.put(!is_last, single_reference(not_last_context(near)));
        if !is_last {
            sink.put(refs[0] == Some(Later), single_reference(later_context(near)) + 1);
        }
    }
}
