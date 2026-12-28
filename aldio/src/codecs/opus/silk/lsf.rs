//! Line spectral frequencies and the filters made of them: RFC 6716, section 4.2.7.5. All steps are exact, because encoders count on them.

#![expect(
    clippy::indexing_slicing,
    reason = "all places are below the order of the filter or come from a table"
)]

use super::{super::range::RangeDecoder, tables as t};

pub(super) const MAX_ORDER: usize = 16;
const NARROW_ORDER: usize = 10;

/// With 15 bits behind the point.
pub(super) type Frequencies = [i32; MAX_ORDER];

/// What depends on the bandwidth.
#[derive(Debug, Clone, Copy)]
pub(super) struct Book {
    is_wide: bool,
    pub(super) order: usize,
}

impl Book {
    pub(super) const fn new(is_wide: bool) -> Self {
        Self {
            is_wide,
            order: if is_wide { MAX_ORDER } else { NARROW_ORDER },
        }
    }

    fn spaces(self) -> &'static [i32] {
        if self.is_wide {
            &t::LSF_SPACE_WIDE
        } else {
            &t::LSF_SPACE_NARROW
        }
    }

    pub(super) fn read(self, range: &mut RangeDecoder<'_>, is_voiced: bool) -> Frequencies {
        const LARGEST: i32 = 4;
        let first = range.symbol(t::LSF_FIRST[usize::from(self.is_wide) * 2 + usize::from(is_voiced)]);
        let (books, tables, first_book): (&[u8], _, _) = if self.is_wide {
            (t::LSF_BOOKS_WIDE[first], &t::LSF_SECOND_WIDE, b'i')
        } else {
            (t::LSF_BOOKS_NARROW[first], &t::LSF_SECOND_NARROW, b'a')
        };
        let mut steps = [0; MAX_ORDER];
        for (step, book) in steps.iter_mut().zip(books) {
            *step = range.symbol(tables[usize::from(book - first_book)]) as i32 - LARGEST;
            if step.abs() == LARGEST {
                *step += step.signum() * range.symbol(t::LSF_EXTENSION[0]) as i32;
            }
        }
        let mut frequencies = self.join(first, &steps);
        self.separate(&mut frequencies);
        frequencies
    }

    /// Adds the second stage, which is predicted from its next value, to the vector of the first one.
    fn join(self, first: usize, steps: &[i32; MAX_ORDER]) -> Frequencies {
        const DEAD_ZONE: i32 = 102;
        let (vector, lists, step_size): (&[u8], &[u8], _) = if self.is_wide {
            (&t::LSF_VECTORS_WIDE[first], t::LSF_WEIGHTS_WIDE[first], 9830)
        } else {
            (&t::LSF_VECTORS_NARROW[first], t::LSF_WEIGHTS_NARROW[first], 11796)
        };
        let vector_at = |place: usize| vector.get(place).map_or(256, |&value| i32::from(value));
        let mut frequencies = [0; MAX_ORDER];
        let mut rest = 0;
        for place in (0..self.order).rev() {
            let predicted = lists.get(place).map_or(0, |list| {
                (rest * i32::from(t::LSF_PREDICTION[usize::from(list - b'A')][place])) >> 8
            });
            let step = steps[place];
            rest = predicted + ((((step << 10) - step.signum() * DEAD_ZONE) * step_size) >> 16);
            let below = if place == 0 { 0 } else { vector_at(place - 1) };
            let (here, above) = (vector_at(place), vector_at(place + 1));
            let square = (1024 / (here - below) + 1024 / (above - here)) << 16;
            frequencies[place] = ((here << 7) + (rest << 14) / root(square)).clamp(0, i32::from(i16::MAX));
        }
        frequencies
    }

    /// Moves frequencies apart that are too close to each other.
    fn separate(self, frequencies: &mut Frequencies) {
        const END: i32 = 1 << 15;
        const ROUNDS: usize = 20;
        let (order, spaces) = (self.order, self.spaces());
        let frequencies = &mut frequencies[..order];
        for _ in 0..ROUNDS {
            let mut worst = (i32::MAX, 0);
            for (place, space) in spaces.iter().enumerate() {
                let below = if place == 0 { 0 } else { frequencies[place - 1] };
                let above = frequencies.get(place).copied().unwrap_or(END);
                worst = worst.min((above - below - space, place));
            }
            let (room, place) = worst;
            if room >= 0 {
                return;
            }
            let space = spaces[place];
            if place == 0 {
                frequencies[0] = space;
            } else if place == order {
                frequencies[order - 1] = END - space;
            } else {
                let lowest = (space >> 1) + spaces[..place].iter().sum::<i32>();
                let highest = END - (space >> 1) - spaces[place + 1..].iter().sum::<i32>();
                let center = (frequencies[place - 1] + frequencies[place] + 1) >> 1;
                let center = center.min(highest).max(lowest);
                frequencies[place - 1] = center - (space >> 1);
                frequencies[place] = frequencies[place - 1] + space;
            }
        }
        frequencies.sort_unstable();
        let mut lowest = 0;
        for (frequency, space) in frequencies.iter_mut().zip(spaces) {
            *frequency = (*frequency).max((lowest + space).min(i32::from(i16::MAX)));
            lowest = *frequency;
        }
        let mut highest = END;
        for (frequency, space) in frequencies.iter_mut().zip(&spaces[1..]).rev() {
            *frequency = (*frequency).min(highest - space);
            highest = *frequency;
        }
    }

    /// The filter of the linear prediction, with 12 bits behind the point.
    pub(super) fn filter(self, frequencies: &Frequencies) -> [i32; MAX_ORDER] {
        const STABLE_ROUNDS: u32 = 16;
        let mut filter = self.polynomial(frequencies);
        let filter = &mut filter[..self.order];
        limit_range(filter);
        let round = |value: &i64| (value + 16) >> 5;
        for step in 0..STABLE_ROUNDS {
            if is_stable(filter.iter().map(round)) {
                break;
            }
            weaken(filter, 65536 - (2 << step));
        }
        let mut result = [0; MAX_ORDER];
        for (to, from) in result.iter_mut().zip(filter.iter()) {
            *to = round(from) as i32;
        }
        result
    }

    /// Multiplies the pairs of roots; 17 bits are behind the point.
    fn polynomial(self, frequencies: &Frequencies) -> [i64; MAX_ORDER] {
        let order: &[usize] = if self.is_wide {
            &t::LSF_ORDER_WIDE
        } else {
            &t::LSF_ORDER_NARROW
        };
        let mut cosines = [0; MAX_ORDER];
        for (&place, frequency) in order.iter().zip(frequencies) {
            let (index, part) = ((frequency >> 8) as usize, frequency & 0xff);
            let (here, next) = (t::COSINE[index], t::COSINE[index + 1]);
            cosines[place] = i64::from((here * 256 + (next - here) * part + 4) >> 3);
        }
        let half = self.order / 2;
        let product = |first: usize| {
            let mut sum = [0_i64; MAX_ORDER / 2 + 1];
            sum[0] = 1 << 16;
            sum[1] = -cosines[first];
            for pair in 1..half {
                let factor = cosines[2 * pair + first];
                let old = sum;
                // The products are symmetric around their middle.
                let old = |place: usize| if place == pair + 1 { old[pair - 1] } else { old[place] };
                for place in 1..=pair + 1 {
                    let far = if place < 2 { 0 } else { old(place - 2) };
                    sum[place] = old(place) + far - ((factor * old(place - 1) + 32768) >> 16);
                }
            }
            sum
        };
        let (even, odd) = (product(0), product(1));
        let mut filter = [0; MAX_ORDER];
        for place in 0..half {
            let difference = odd[place + 1] - odd[place];
            let sum = even[place + 1] + even[place];
            filter[place] = -difference - sum;
            filter[self.order - 1 - place] = difference - sum;
        }
        filter
    }
}

/// Square root with 9 bits behind the point of a number with 18, as the format defines it.
fn root(square: i32) -> i32 {
    let len = u32::BITS - square.cast_unsigned().leading_zeros();
    let part = square >> (len - 8) & 127;
    let base = (if len & 1 == 1 { 32768 } else { 46214 }) >> ((32 - len) >> 1);
    base + ((213 * part * base) >> 16)
}

/// Expands the bandwidth, which makes the filter weaker.
fn weaken(filter: &mut [i64], start: i64) {
    let mut factor = start;
    for value in filter {
        *value = (*value * factor) >> 16;
        factor = (start * factor + 32768) >> 16;
    }
}

/// Makes the values fit into 16 bits when they have 12 behind the point.
fn limit_range(filter: &mut [i64]) {
    const ROUNDS: usize = 10;
    const MOST: i64 = 163_838;
    let largest = i64::from(i16::MAX);
    for _ in 0..ROUNDS {
        let mut place = 0;
        for (index, value) in filter.iter().enumerate() {
            if value.abs() > filter[place].abs() {
                place = index;
            }
        }
        let value = ((filter[place].abs() + 16) >> 5).min(MOST);
        if value <= largest {
            return;
        }
        let factor = 65470 - ((value - largest) << 14) / ((value * (place as i64 + 1)) >> 2);
        weaken(filter, factor);
    }
    for value in filter {
        *value = ((*value + 16) >> 5).clamp(-largest - 1, largest) << 5;
    }
}

/// Whether the filter with 12 bits behind the point does not run away.
fn is_stable(filter: impl Iterator<Item = i64>) -> bool {
    const LARGEST: i64 = 16_773_022;
    const SMALLEST_INVERSE_GAIN: i64 = 107_374;
    let mut row = [0_i64; MAX_ORDER];
    let mut order = 0;
    let mut sum = 0;
    for (to, value) in row.iter_mut().zip(filter) {
        *to = value << 12;
        sum += value;
        order += 1;
    }
    if sum > 4096 {
        return false;
    }
    let mut inverse_gain = 1_i64 << 30;
    for last in (0..order).rev() {
        if row[last].abs() > LARGEST {
            return false;
        }
        let reflection = -row[last] << 7;
        let rest = (1 << 30) - ((reflection * reflection) >> 32);
        inverse_gain = ((inverse_gain * rest) >> 32) << 2;
        if inverse_gain < SMALLEST_INVERSE_GAIN {
            return false;
        }
        if last == 0 {
            break;
        }
        let len = u64::BITS - rest.cast_unsigned().leading_zeros();
        let short = len - 16;
        let inverse = ((1 << 29) - 1) / (rest >> (short + 1));
        let error = (1 << 29) - (((rest << (15 - short)) * inverse) >> 16);
        let gain = (inverse << 16) + ((error * inverse) >> 13);
        let old = row;
        for place in 0..last {
            let product = (old[last - place - 1] * reflection + (1 << 30)) >> 31;
            let value = (old[place] - product).clamp(i64::from(i32::MIN), i64::from(i32::MAX));
            row[place] = (value * gain + (1 << (len - 1))) >> len;
            // RFC 8251, section 6
            if i32::try_from(row[place]).is_err() {
                return false;
            }
        }
    }
    true
}
