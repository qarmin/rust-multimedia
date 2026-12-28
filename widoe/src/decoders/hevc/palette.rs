//! Coding units whose samples come from a small set of colors, ITU-T H.265 clauses 7.3.8.13, 7.4.9.13 and 8.4.4.2.7.

use crate::decoders::hevc::{
    arithmetic::ArithmeticDecoder,
    coding_unit::CodingUnit,
    context_tables::context,
    fault::{Fault, Outcome},
    format::{Format, Sample},
    screen_content::{Color, MOST_PREDICTED_COLORS, PaletteFormat},
    slice_decoder::SliceDecoder,
    transform_unit::LEVEL_SCALES,
};

const INVALID: Fault = Fault::Invalid("palette of an HEVC coding unit");
const LARGEST_SIDE: usize = 32;
const PLACES: usize = LARGEST_SIDE * LARGEST_SIDE;

/// Memory for one unit with a palette.
pub struct PaletteScratch {
    colors: Vec<Color>,
    /// Indices as they are coded, before the ones that cannot occur are left out.
    coded: Vec<u8>,
    /// Index into the colors at each place, by rows of the side of the unit. Rows are columns in a transposed unit.
    map: Box<[u8; PLACES]>,
    /// Values of samples that have no color in the palette, by the same places.
    escapes: Box<[[u32; 3]; PLACES]>,
}

impl PaletteScratch {
    pub fn new() -> Self {
        Self {
            colors: Vec::new(),
            coded: Vec::new(),
            map: Box::new([0; PLACES]),
            escapes: Box::new([[0; 3]; PLACES]),
        }
    }
}

/// How the indices of a unit are coded.
struct Indices {
    /// Largest index, that of escaped samples if there are any.
    highest: usize,
    ends_with_copy: bool,
    is_transposed: bool,
}

/// Place of a position in the scan that goes through rows forth and back, clause 6.5.6.
const fn traverse(position: usize, log2_side: u32) -> usize {
    let side = 1 << log2_side;
    let row = position >> log2_side;
    if row & 1 == 0 {
        position
    } else {
        (row << log2_side) + side - 1 - (position & (side - 1))
    }
}

impl<F: Format> SliceDecoder<'_, F> {
    pub fn decode_palette(&mut self, unit: &CodingUnit, format: PaletteFormat) -> Outcome<()> {
        self.parse_colors(format)?;
        let count = self.scratch.palette.colors.len();
        let has_escapes = count == 0 || self.arithmetic.bypass();
        let mut indices = Indices {
            highest: count + usize::from(has_escapes) - 1,
            ends_with_copy: false,
            is_transposed: false,
        };
        let places = unit.side() * unit.side();
        if indices.highest > 0 {
            self.parse_indices(&mut indices, places)?;
        }
        if has_escapes {
            self.parse_qp_delta()?;
            if !unit.is_lossless {
                self.parse_chroma_choice();
            }
        }
        if indices.highest > 0 {
            self.parse_runs(&indices, unit.log2_side)?;
        } else {
            self.scratch.palette.map[..places].fill(0);
        }
        let escape = has_escapes.then_some(indices.highest as u8);
        if let Some(escape) = escape {
            self.parse_escapes(unit, escape, indices.is_transposed)?;
        }
        self.draw_palette(unit, escape, indices.is_transposed);
        Ok(())
    }

    /// The colors of the unit, and those that the next one can take over, formulas 7-82 and 8-79.
    fn parse_colors(&mut self, format: PaletteFormat) -> Outcome<()> {
        let sequence = self.slice.sequence;
        let arithmetic = &mut self.arithmetic;
        let colors = &mut self.scratch.palette.colors;
        colors.clear();
        let mut known = std::mem::take(&mut arithmetic.contexts.colors);
        let mut is_used = [false; MOST_PREDICTED_COLORS];
        let mut place = 0;
        while place < known.len() && colors.len() < format.most_colors {
            match arithmetic.bypass_golomb(0).ok_or(INVALID)? {
                1 => break,
                run => place += run.saturating_sub(1) as usize,
            }
            colors.push(*known.get(place).ok_or(INVALID)?);
            is_used[place] = true;
            place += 1;
        }
        let first_new = colors.len();
        if first_new < format.most_colors {
            let count = arithmetic.bypass_golomb(0).ok_or(INVALID)? as usize;
            ensure_palette(first_new + count <= format.most_colors)?;
            colors.resize(first_new + count, Color::default());
        }
        let planes = if sequence.chroma_format == 0 { 1 } else { 3 };
        for plane in 0..planes {
            for color in &mut colors[first_new..] {
                color[plane] = arithmetic.bypass_bits(sequence.depths[usize::from(plane > 0)]) as u16;
            }
        }
        let mut is_used = is_used.iter();
        known.retain(|_| is_used.next() == Some(&false));
        known.splice(..0, colors.iter().copied());
        known.truncate(format.most_predicted);
        arithmetic.contexts.colors = known;
        Ok(())
    }

    fn parse_indices(&mut self, indices: &mut Indices, places: usize) -> Outcome<()> {
        /// Clause 9.3.3.14
        const MOST_PREFIX: u32 = 4;
        let arithmetic = &mut self.arithmetic;
        let rice = 3 + (indices.highest as u32 + 1) / 8;
        let prefix = (0..MOST_PREFIX).find(|_| !arithmetic.bypass()).unwrap_or(MOST_PREFIX);
        let rest = if prefix < MOST_PREFIX {
            arithmetic.bypass_bits(rice)
        } else {
            arithmetic.bypass_golomb(rice + 1).ok_or(INVALID)?
        };
        let count = ((prefix << rice) + rest) as usize + 1;
        ensure_palette(count <= places)?;
        let coded = &mut self.scratch.palette.coded;
        coded.clear();
        for position in 0..count {
            // from the second one on, the index next to it cannot come again
            let highest = indices.highest - usize::from(position > 0);
            coded.push(arithmetic.bypass_truncated(highest as u32) as u8);
        }
        indices.ends_with_copy = arithmetic.bin(context::PALETTE_COPY);
        indices.is_transposed = arithmetic.bin(context::PALETTE_TRANSPOSE);
        Ok(())
    }

    fn parse_runs(&mut self, indices: &Indices, log2_side: u32) -> Outcome<()> {
        let (side, places) = (1_usize << log2_side, 1_usize << (2 * log2_side));
        let palette = &mut self.scratch.palette;
        let arithmetic = &mut self.arithmetic;
        let mut coded = palette.coded.iter().copied();
        let map = &mut *palette.map;
        let mut position = 0;
        let mut was_copy = false;
        while position < places {
            let is_copy = position >= side
                && !was_copy
                && if coded.len() > 0 {
                    position < places - 1 && arithmetic.bin(context::PALETTE_COPY)
                } else {
                    true
                };
            let mut index = 0;
            let mut first_context = PALETTE_COPY_RUN;
            if !is_copy {
                index = coded.next().ok_or(INVALID)?;
                first_context = index_run_context(index);
                if position > 0 {
                    let before = traverse(position - 1, log2_side);
                    let left_out = if was_copy {
                        map[traverse(position, log2_side) - side]
                    } else {
                        map[before]
                    };
                    index += u8::from(index >= left_out);
                }
            }
            let behind = places - position - 1;
            let length = if coded.len() > 0 || is_copy != indices.ends_with_copy {
                let reserved = coded.len() + usize::from(indices.ends_with_copy);
                let most = behind.checked_sub(reserved).ok_or(INVALID)?;
                1 + parse_run(arithmetic, most as u32, is_copy, first_context) as usize
            } else {
                1 + behind
            };
            for position in position..position + length {
                let place = traverse(position, log2_side);
                map[place] = if is_copy { map[place - side] } else { index };
            }
            position += length;
            was_copy = is_copy;
        }
        ensure_palette(coded.len() == 0)
    }

    fn parse_escapes(&mut self, unit: &CodingUnit, escape: u8, is_transposed: bool) -> Outcome<()> {
        const ORDER: u32 = 3;
        let depths = self.slice.sequence.depths;
        let palette = &mut self.scratch.palette;
        let side_mask = unit.side() - 1;
        for (plane, target) in self.work.planes.iter().enumerate() {
            let size = target.size;
            if size.width == 0 {
                continue;
            }
            let (x_mask, y_mask) = ((1 << size.across) - 1, (1 << size.down) - 1);
            let (x_mask, y_mask) = if is_transposed {
                (y_mask, x_mask)
            } else {
                (x_mask, y_mask)
            };
            let depth = depths[usize::from(plane > 0)];
            for position in 0..unit.side() * unit.side() {
                let place = traverse(position, unit.log2_side);
                let (x, y) = (place & side_mask, place >> unit.log2_side);
                if palette.map[place] != escape || x & x_mask != 0 || y & y_mask != 0 {
                    continue;
                }
                palette.escapes[place][plane] = if unit.is_lossless {
                    self.arithmetic.bypass_bits(depth)
                } else {
                    let value = self.arithmetic.bypass_golomb(ORDER).ok_or(INVALID)?;
                    ensure_palette(value >> (depth + 1) == 0)?;
                    value
                };
            }
        }
        Ok(())
    }

    fn draw_palette(&mut self, unit: &CodingUnit, escape: Option<u8>, is_transposed: bool) {
        let qps: [i32; 3] = std::array::from_fn(|plane| self.plane_qp(plane).max(0));
        let palette = &self.scratch.palette;
        for (plane, target) in self.work.planes.iter_mut().enumerate() {
            let size = target.size;
            if size.width == 0 {
                continue;
            }
            let highest = (1_i64 << self.slice.sequence.depths[usize::from(plane > 0)]) - 1;
            let factor = LEVEL_SCALES[qps[plane] as usize % 6] << (qps[plane] / 6);
            let (width, height) = (unit.side() >> size.across, unit.side() >> size.down);
            let stride = target.stride;
            let rows = target.at(unit.x >> size.across, unit.y >> size.down).chunks_mut(stride);
            for (y, row) in rows.take(height).enumerate() {
                for (x, sample) in row[..width].iter_mut().enumerate() {
                    let (x, y) = (x << size.across, y << size.down);
                    let place = if is_transposed {
                        x << unit.log2_side | y
                    } else {
                        y << unit.log2_side | x
                    };
                    let index = palette.map[place];
                    let value = if escape == Some(index) {
                        let value = palette.escapes[place][plane];
                        if unit.is_lossless {
                            value as i32
                        } else {
                            ((i64::from(value) * factor + 32) >> 6).min(highest) as i32
                        }
                    } else {
                        i32::from(palette.colors[usize::from(index)][plane])
                    };
                    *sample = F::Sample::new(value);
                }
            }
        }
    }
}

fn ensure_palette(condition: bool) -> Outcome<()> {
    if condition { Ok(()) } else { Err(INVALID) }
}

/// First context of the length of runs that repeat the row before, table 9-51.
const PALETTE_COPY_RUN: usize = context::PALETTE_RUN + 5;

/// Formula 9-63
const fn index_run_context(index: u8) -> usize {
    context::PALETTE_RUN
        + match index {
            0 => 0,
            1 | 2 => 1,
            _ => 2,
        }
}

/// `PaletteRunMinus1`, which is at most `most`.
fn parse_run(arithmetic: &mut ArithmeticDecoder<'_>, most: u32, is_copy: bool, first_context: usize) -> u32 {
    /// Table 9-51, from the second bin on.
    const COPY: [usize; 4] = [6, 6, 7, 7];
    const INDEX: [usize; 4] = [3, 3, 4, 4];
    if most == 0 {
        return 0;
    }
    let contexts = if is_copy { COPY } else { INDEX };
    let longest = most.ilog2() + 1;
    let prefix = (0..longest).find(|&bin| {
        let is_more = match bin {
            0 => arithmetic.bin(first_context),
            1..=4 => arithmetic.bin(context::PALETTE_RUN + contexts[bin as usize - 1]),
            _ => arithmetic.bypass(),
        };
        !is_more
    });
    let prefix = prefix.unwrap_or(longest);
    if prefix < 2 {
        return prefix;
    }
    let offset = 1 << (prefix - 1);
    if most == offset {
        return offset;
    }
    offset + arithmetic.bypass_truncated((most - offset).min(offset - 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_goes_back_in_every_second_row() {
        let places: Vec<_> = (0..8).map(|position| traverse(position, 2)).collect();
        assert_eq!(places, [0, 1, 2, 3, 7, 6, 5, 4]);
    }
}
