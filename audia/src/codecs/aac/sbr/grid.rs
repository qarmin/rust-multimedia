//! How a frame is divided in time (ISO/IEC 14496-3, 4.6.18.3.3).
#![expect(clippy::indexing_slicing, reason = "the number of envelopes is checked")]

use super::super::Fault;
use crate::bits::BitReader;

pub(super) const MAX_ENVELOPES: usize = 5;
/// Units of the borders in a frame, each two slots long.
pub(super) const UNITS: usize = 16;

const BAD_GRID: Fault = "the envelopes of high frequencies make no sense";

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Grid {
    pub(super) envelopes: usize,
    borders: [usize; MAX_ENVELOPES + 1],
    pub(super) is_fine: [bool; MAX_ENVELOPES],
    /// Where the second level of noise begins, when there are two.
    noise_border: Option<usize>,
    /// The envelope that begins with a sudden sound; one more than there are when that is where the next frame begins.
    pub(super) transient: Option<usize>,
    /// The only envelope of a frame that is not divided always has fine steps.
    pub(super) is_undivided: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    /// Both ends are those of the frame.
    Fixed,
    VariableEnd,
    VariableStart,
    Variable,
}

impl Grid {
    pub(super) fn read(reader: &mut BitReader<'_>) -> Result<Self, Fault> {
        let mut bits = |count| reader.bits(count) as usize;
        let class = match bits(2) {
            0 => Class::Fixed,
            1 => Class::VariableEnd,
            2 => Class::VariableStart,
            _ => Class::Variable,
        };
        let mut grid = Self::default();
        if class == Class::Fixed {
            let count = 1 << bits(2);
            if count > MAX_ENVELOPES {
                return Err(BAD_GRID);
            }
            grid.envelopes = count;
            grid.is_undivided = count == 1;
            for (index, border) in grid.borders.iter_mut().enumerate().take(count + 1) {
                *border = index * UNITS / count;
            }
            grid.is_fine = [bits(1) == 1; MAX_ENVELOPES];
            grid.noise_border = (count > 1).then_some(UNITS / 2);
            return Ok(grid);
        }

        let has_start = class != Class::VariableEnd;
        let has_end = class != Class::VariableStart;
        let start = if has_start { bits(2) } else { 0 };
        let end = UNITS + if has_end { bits(2) } else { 0 };
        let from_start = if has_start { bits(2) } else { 0 };
        let from_end = if has_end { bits(2) } else { 0 };
        let count = from_start + from_end + 1;
        if count > MAX_ENVELOPES {
            return Err(BAD_GRID);
        }
        grid.envelopes = count;
        (grid.borders[0], grid.borders[count]) = (start, end);
        let mut width = || 2 * bits(2) + 2;
        for index in 1..=from_start {
            grid.borders[index] = grid.borders[index - 1] + width();
        }
        for index in (from_start + 1..count).rev() {
            grid.borders[index] = grid.borders[index + 1].checked_sub(width()).ok_or(BAD_GRID)?;
        }
        let pointer = bits((count + 1).next_power_of_two().ilog2());
        if pointer > count + 1 || !grid.borders[..=count].is_sorted_by(|a, b| a < b) {
            return Err(BAD_GRID);
        }
        let fine = &mut grid.is_fine[..count];
        fine.fill_with(|| bits(1) == 1);
        let middle = if class == Class::VariableStart {
            grid.transient = (pointer > 1).then(|| pointer - 1);
            match pointer {
                0 => 1,
                1 => count - 1,
                _ => pointer - 1,
            }
        } else {
            if class == Class::VariableEnd {
                fine.reverse();
            }
            grid.transient = (pointer > 0).then(|| count + 1 - pointer);
            if pointer > 1 { count + 1 - pointer } else { count - 1 }
        };
        if count > 1 {
            grid.noise_border = Some(grid.borders[middle]);
        }
        Ok(grid)
    }

    /// Levels of noise in each band.
    pub(super) const fn noises(&self) -> usize {
        if self.noise_border.is_some() { 2 } else { 1 }
    }

    /// Which level of noise belongs to an envelope.
    pub(super) fn noise_of(&self, envelope: usize) -> usize {
        usize::from(self.noise_border.is_some_and(|border| self.borders[envelope] >= border))
    }

    /// Slots of an envelope.
    pub(super) fn slots(&self, envelope: usize) -> core::ops::Range<usize> {
        2 * self.borders[envelope]..2 * self.borders[envelope + 1]
    }

    /// Slots of all envelopes.
    pub(super) fn all_slots(&self) -> core::ops::Range<usize> {
        2 * self.borders[0]..2 * self.borders[self.envelopes]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_grid_is_in_order_and_in_reach() {
        let mut valid = 0;
        for number in 0..1_u64 << 20 {
            let bytes = (number << 44).to_be_bytes();
            let Ok(grid) = Grid::read(&mut BitReader::new(&bytes)) else {
                continue;
            };
            valid += 1;
            let mut place = grid.all_slots().start;
            for envelope in 0..grid.envelopes {
                let slots = grid.slots(envelope);
                assert!(slots.start == place && slots.end > place, "{grid:?}");
                place = slots.end;
            }
            assert!((32..=38).contains(&place) && grid.transient.is_none_or(|index| index <= grid.envelopes));
        }
        assert!(valid > 1000);
    }
}
