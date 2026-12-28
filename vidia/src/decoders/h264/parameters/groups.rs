//! Slice groups, clauses 7.3.2.2 and 8.2.2: which macroblock follows another one in a slice.

use super::sequence::Sequence;
use crate::decoders::h264::{
    bits::Fields,
    fault::{Fault, Result},
};

const MAX_GROUPS: u32 = 8;
const WRONG_GROUPS: Fault = Fault::Invalid("H.264 slice groups");

/// Top left and bottom right unit of a group.
type Corners = (u32, u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Growth {
    BoxOut,
    Raster,
    Wipe,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Layout {
    /// Units of each group in turn.
    Interleaved(Vec<u32>),
    Dispersed,
    Foreground(Vec<Corners>),
    Changing {
        growth: Growth,
        is_reversed: bool,
        /// Units by which a step makes the first group larger.
        rate: u32,
    },
    Explicit(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SliceGroups {
    count: u32,
    layout: Layout,
    width: u32,
    /// Rows of units.
    height: u32,
}

impl SliceGroups {
    pub(crate) fn read(fields: &mut Fields<'_>, sequence: &Sequence) -> Result<Option<Self>> {
        let count = 1 + fields.up_to(MAX_GROUPS - 1, "H.264 number of slice groups")?;
        if count == 1 {
            return Ok(None);
        }
        let width = sequence.width;
        let height = sequence.height / if sequence.frames_only { 1 } else { 2 };
        let units = width * height;
        let kind = fields.unsigned()?;
        let layout = match kind {
            0 => Layout::Interleaved(
                (0..count)
                    .map(|_| Ok(1 + fields.up_to(units - 1, "H.264 slice groups")?))
                    .collect::<Result<_>>()?,
            ),
            1 => Layout::Dispersed,
            2 => {
                let mut corners = Vec::new();
                for _ in 1..count {
                    let (first, last) = (fields.unsigned()?, fields.unsigned()?);
                    if first > last || last >= units || first % width > last % width {
                        return Err(WRONG_GROUPS);
                    }
                    corners.push((first, last));
                }
                Layout::Foreground(corners)
            }
            3..=5 if count == 2 => Layout::Changing {
                growth: match kind {
                    3 => Growth::BoxOut,
                    4 => Growth::Raster,
                    _ => Growth::Wipe,
                },
                is_reversed: fields.flag()?,
                rate: 1 + fields.up_to(units - 1, "H.264 slice groups")?,
            },
            6 => {
                if 1 + fields.unsigned()? != units {
                    return Err(WRONG_GROUPS);
                }
                let bits = (count - 1).bit_width();
                let groups = (0..units).map(|_| {
                    let group = fields.bits(bits)?;
                    if group < count {
                        Ok(group as u8)
                    } else {
                        Err(WRONG_GROUPS)
                    }
                });
                Layout::Explicit(groups.collect::<Result<_>>()?)
            }
            _ => return Err(WRONG_GROUPS),
        };
        Ok(Some(Self {
            count,
            layout,
            width,
            height,
        }))
    }

    /// Length of `slice_group_change_cycle`, clause 7.4.3.
    pub(crate) fn cycle_bits(&self) -> u32 {
        match self.layout {
            Layout::Changing { rate, .. } => ((self.width * self.height).div_ceil(rate) + 1)
                .next_power_of_two()
                .trailing_zeros(),
            _ => 0,
        }
    }

    /// The group of every unit, row by row.
    pub(crate) fn map(&self, cycle: u32) -> Vec<u8> {
        let (width, height) = (self.width as usize, self.height as usize);
        let units = width * height;
        match &self.layout {
            Layout::Interleaved(runs) => (0_u8..)
                .zip(runs)
                .cycle()
                .take(units)
                .flat_map(|(group, &run)| (0..run).map(move |_| group))
                .take(units)
                .collect(),
            Layout::Dispersed => (0..units)
                .map(|unit| {
                    let count = self.count as usize;
                    ((unit % width + unit / width * count / 2) % count) as u8
                })
                .collect(),
            Layout::Foreground(corners) => {
                let mut map = vec![self.count as u8 - 1; units];
                for (group, &(first, last)) in (0_u8..).zip(corners).collect::<Vec<_>>().into_iter().rev() {
                    let (first, last) = (first as usize, last as usize);
                    for row in first / width..=last / width {
                        map[row * width + first % width..=row * width + last % width].fill(group);
                    }
                }
                map
            }
            &Layout::Changing {
                growth,
                is_reversed,
                rate,
            } => {
                let first = (cycle as usize).saturating_mul(rate as usize).min(units);
                let upper = if is_reversed { units - first } else { first };
                let of_upper = u8::from(is_reversed);
                match growth {
                    Growth::BoxOut => box_out(width, height, first, is_reversed),
                    Growth::Raster => (0..units)
                        .map(|unit| if unit < upper { of_upper } else { 1 - of_upper })
                        .collect(),
                    Growth::Wipe => (0..units)
                        .map(|unit| {
                            let place = unit % width * height + unit / width;
                            if place < upper { of_upper } else { 1 - of_upper }
                        })
                        .collect(),
                }
            }
            Layout::Explicit(groups) => groups.clone(),
        }
    }
}

/// Clause 8.2.2.4: the first group winds from the middle outwards.
fn box_out(width: usize, height: usize, count: usize, is_reversed: bool) -> Vec<u8> {
    let mut map = vec![1; width * height];
    let turn = i32::from(is_reversed);
    let (last_x, last_y) = (width as i32 - 1, height as i32 - 1);
    let (mut x, mut y) = ((width as i32 - turn) / 2, (height as i32 - turn) / 2);
    let (mut left, mut top, mut right, mut bottom) = (x, y, x, y);
    let (mut step_x, mut step_y) = (turn - 1, turn);
    let mut taken = 0;
    while taken < count {
        let unit = &mut map[y as usize * width + x as usize];
        taken += usize::from(*unit);
        *unit = 0;
        if step_x == -1 && x == left {
            left = (left - 1).max(0);
            x = left;
            (step_x, step_y) = (0, 2 * turn - 1);
        } else if step_x == 1 && x == right {
            right = (right + 1).min(last_x);
            x = right;
            (step_x, step_y) = (0, 1 - 2 * turn);
        } else if step_y == -1 && y == top {
            top = (top - 1).max(0);
            y = top;
            (step_x, step_y) = (1 - 2 * turn, 0);
        } else if step_y == 1 && y == bottom {
            bottom = (bottom + 1).min(last_y);
            y = bottom;
            (step_x, step_y) = (2 * turn - 1, 0);
        } else {
            (x, y) = (x + step_x, y + step_y);
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    fn groups(layout: Layout) -> SliceGroups {
        SliceGroups {
            count: 2,
            layout,
            width: 4,
            height: 3,
        }
    }

    #[test]
    fn maps_follow_the_equations() {
        assert_eq!(
            groups(Layout::Interleaved(vec![3, 2])).map(0),
            [0, 0, 0, 1, 1, 0, 0, 0, 1, 1, 0, 0]
        );
        assert_eq!(groups(Layout::Dispersed).map(0), [0, 1, 0, 1, 1, 0, 1, 0, 0, 1, 0, 1]);
        assert_eq!(
            groups(Layout::Foreground(vec![(1, 6)])).map(0),
            [1, 0, 0, 1, 1, 0, 0, 1, 1, 1, 1, 1]
        );
        let changing = |growth, is_reversed| {
            groups(Layout::Changing {
                growth,
                is_reversed,
                rate: 2,
            })
        };
        assert_eq!(
            changing(Growth::Raster, false).map(2),
            [0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1]
        );
        assert_eq!(
            changing(Growth::Wipe, true).map(2),
            [1, 1, 1, 0, 1, 1, 1, 0, 1, 1, 0, 0]
        );
        assert_eq!(
            changing(Growth::BoxOut, false).map(2),
            [1, 0, 0, 1, 1, 0, 0, 1, 1, 1, 1, 1]
        );
        assert_eq!(changing(Growth::BoxOut, false).cycle_bits(), 3);
        assert!(
            changing(Growth::BoxOut, true)
                .map(u32::MAX)
                .iter()
                .all(|&group| group == 0)
        );
    }
}
