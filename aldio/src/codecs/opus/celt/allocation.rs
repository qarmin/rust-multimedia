//! How the bits of a frame are shared out among the bands: RFC 6716, section 4.3.3. The encoder does the same, so every rounding matters.
#![expect(clippy::indexing_slicing, reason = "all indexes are bands or qualities")]

use super::{
    super::range::RangeDecoder,
    BANDS, Shape,
    tables::{CHOICE_BITS, EDGES, LIMITS, QUALITIES, WIDTH_BITS},
};
#[cfg(not(feature = "std"))]
use crate::float::Float as _;

/// Bits are counted in eighths.
pub(super) const BIT: i32 = 8;
const BIT_SHIFT: u32 = 3;
pub(super) const MOST_FINE_BITS: i32 = 8;

#[derive(Debug, Default)]
pub(super) struct Allocation {
    /// For the form of the spectrum, in eighths of a bit.
    pub(super) form: [i32; BANDS],
    /// Bits of the finer levels, for each channel.
    pub(super) fine: [i32; BANDS],
    /// Whether bits that are left at the end go to this band only in the second round.
    pub(super) is_second: [bool; BANDS],
    /// Behind the last band that has a form.
    pub(super) end: usize,
    /// The first band whose channels only differ in their levels.
    pub(super) intensity: usize,
    /// Whether both channels are coded on their own.
    pub(super) is_dual: bool,
    /// Bits that are left for the first bands.
    pub(super) balance: i32,
}

/// The most bits that every band can use.
pub(super) fn limits(shape: Shape) -> [i32; BANDS] {
    let table = &LIMITS[shape.doublings][shape.channels - 1];
    core::array::from_fn(|band| ((i32::from(table[band]) + 64) * shape.lines(band) * shape.channels as i32) >> 2)
}

struct Plan<'a> {
    shape: Shape,
    limits: &'a [i32; BANDS],
    /// Fewer bits are not enough for a form.
    least: [i32; BANDS],
}

impl Plan<'_> {
    /// A bit for each channel.
    const fn floor(&self) -> i32 {
        self.shape.channels as i32 * BIT
    }

    /// The bits that all bands use together when they are given `bits`.
    fn sum(&self, bits: impl Fn(usize) -> i32) -> i32 {
        let mut has_form = false;
        let mut sum = 0;
        for band in (self.shape.start..self.shape.end).rev() {
            let bits = bits(band);
            has_form |= bits >= self.least[band];
            sum += self.used(band, bits, has_form);
        }
        sum
    }

    fn used(&self, band: usize, bits: i32, has_form: bool) -> i32 {
        if has_form {
            bits.min(self.limits[band])
        } else if bits >= self.floor() {
            self.floor()
        } else {
            0
        }
    }
}

/// Shares out `total` eighths of a bit. `boosts` are the additional bits of every band.
pub(super) fn allocate(
    range: &mut RangeDecoder<'_>,
    shape: Shape,
    limits: &[i32; BANDS],
    boosts: &[i32; BANDS],
    trim: i32,
    total: i32,
) -> Allocation {
    let Shape {
        start,
        end,
        doublings,
        channels,
    } = shape;
    let width = |band: usize| (EDGES[band + 1] - EDGES[band]) as i32;
    let count = channels as i32;

    let mut total = total.max(0);
    let mut reserve = |bits: i32| {
        let reserved = if total >= bits { bits } else { 0 };
        total -= reserved;
        reserved
    };
    let end_reserve = reserve(BIT);
    let (mut intensity_reserve, mut dual_reserve) = (0, 0);
    if channels == 2 {
        intensity_reserve = reserve(CHOICE_BITS[end - start]);
        if intensity_reserve > 0 {
            dual_reserve = reserve(BIT);
        }
    }

    let mut tilt = [0; BANDS];
    let mut plan = Plan {
        shape,
        limits,
        least: [0; BANDS],
    };
    for band in start..end {
        plan.least[band] = ((3 * width(band)) << doublings << BIT_SHIFT >> 4).max(plan.floor());
        let above = (end - band - 1) as i32;
        tilt[band] = (count * width(band) * (trim - 5 - doublings as i32) * above * (BIT << doublings)) >> 6;
        if shape.lines(band) == 1 {
            tilt[band] -= plan.floor();
        }
    }
    let tilted = |band: usize, bits: i32| if bits > 0 { (bits + tilt[band]).max(0) } else { 0 };
    let wanted = |quality: usize, band: usize| {
        tilted(
            band,
            (count * width(band) * i32::from(QUALITIES[quality][band])) << doublings >> 2,
        )
    };

    // The best quality that is not too much, and then 64 steps on the way to the next one.
    let (mut low, mut high) = (1, QUALITIES.len() - 1);
    while low <= high {
        let middle = usize::midpoint(low, high);
        if plan.sum(|band| wanted(middle, band) + boosts[band]) > total {
            high = middle - 1;
        } else {
            low = middle + 1;
        }
    }
    let (above, below) = (low, low - 1);
    let mut base = [0; BANDS];
    let mut step = [0; BANDS];
    let mut never_skipped = start;
    for band in start..end {
        base[band] = wanted(below, band) + if below > 0 { boosts[band] } else { 0 };
        let next = if above < QUALITIES.len() {
            wanted(above, band)
        } else {
            tilted(band, limits[band])
        };
        step[band] = (next + boosts[band] - base[band]).max(0);
        if boosts[band] > 0 {
            never_skipped = band;
        }
    }
    const STEP_SHIFT: u32 = 6;
    let (mut low, mut high) = (0, 1 << STEP_SHIFT);
    for _ in 0..STEP_SHIFT {
        let middle = i32::midpoint(low, high);
        if plan.sum(|band| base[band] + ((middle * step[band]) >> STEP_SHIFT)) > total {
            high = middle;
        } else {
            low = middle;
        }
    }
    let mut form = [0; BANDS];
    let mut has_form = false;
    for band in (start..end).rev() {
        let bits = base[band] + ((low * step[band]) >> STEP_SHIFT);
        has_form |= bits >= plan.least[band];
        form[band] = plan.used(band, bits, has_form).min(limits[band]);
    }
    let mut sum: i32 = form.iter().sum();

    // The highest bands are skipped as long as the stream says so or they have too few bits.
    let mut coded = end;
    loop {
        let last = coded - 1;
        if last <= never_skipped {
            total += end_reserve;
            break;
        }
        let left = total - sum;
        let lines = (EDGES[coded] - EDGES[start]) as i32;
        let for_line = left / lines;
        let rest = left - lines * for_line;
        let below = (EDGES[last] - EDGES[start]) as i32;
        let mut bits = form[last] + for_line * width(last) + (rest - below).max(0);
        if bits >= plan.least[last].max(plan.floor() + BIT) {
            if range.even_bit() {
                break;
            }
            sum += BIT;
            bits -= BIT;
        }
        sum -= form[last] + intensity_reserve;
        if intensity_reserve > 0 {
            intensity_reserve = CHOICE_BITS[last - start];
        }
        sum += intensity_reserve;
        form[last] = if bits >= plan.floor() { plan.floor() } else { 0 };
        sum += form[last];
        coded = last;
    }

    let intensity = if intensity_reserve > 0 {
        start + range.number((coded + 1 - start) as u32) as usize
    } else {
        0
    };
    if intensity <= start {
        total += dual_reserve;
        dual_reserve = 0;
    }
    let is_dual = dual_reserve > 0 && range.even_bit();

    let left = total - sum;
    let lines = (EDGES[coded] - EDGES[start]) as i32;
    let for_line = left / lines;
    let mut rest = left - lines * for_line;
    for band in start..coded {
        form[band] += for_line * width(band);
    }
    for band in start..coded {
        let more = rest.min(width(band));
        form[band] += more;
        rest -= more;
    }

    let mut allocation = Allocation {
        form,
        end: coded,
        intensity,
        is_dual,
        ..Allocation::default()
    };
    allocation.take_fine_bits(shape, limits);
    allocation
}

impl Allocation {
    /// Gives a part of the bits of every band to finer levels.
    fn take_fine_bits(&mut self, shape: Shape, limits: &[i32; BANDS]) {
        const FINE_OFFSET: i32 = 21;
        let count = shape.channels as i32;
        let channel_shift = shape.channels as u32 - 1;
        let mut balance = 0;
        for band in shape.start..self.end {
            let lines = shape.lines(band);
            let bits = self.form[band] + balance;
            let mut excess;
            if lines > 1 {
                excess = (bits - limits[band]).max(0);
                let bits = bits - excess;
                let has_angle = count == 2 && lines > 2 && !self.is_dual && band < self.intensity;
                let freedom = count * lines + i32::from(has_angle);
                let log = freedom * (WIDTH_BITS[band] + shape.doublings as i32 * BIT);
                let mut offset = (log >> 1) - freedom * FINE_OFFSET;
                if lines == 2 {
                    offset += (freedom * BIT) >> 2;
                }
                if bits + offset < freedom * 2 * BIT {
                    offset += log >> 2;
                } else if bits + offset < freedom * 3 * BIT {
                    offset += log >> 3;
                }
                let mut fine = ((bits + offset + freedom * BIT / 2).max(0) / freedom) >> BIT_SHIFT;
                if count * fine > bits >> BIT_SHIFT {
                    fine = bits >> channel_shift >> BIT_SHIFT;
                }
                fine = fine.min(MOST_FINE_BITS);
                self.is_second[band] = fine * freedom * BIT >= bits + offset;
                self.fine[band] = fine;
                self.form[band] = bits - count * fine * BIT;
            } else {
                // One line only has a sign.
                excess = (bits - count * BIT).max(0);
                self.form[band] = bits - excess;
                self.is_second[band] = true;
            }
            if excess > 0 {
                let more = (excess >> (channel_shift + BIT_SHIFT)).min(MOST_FINE_BITS - self.fine[band]);
                self.fine[band] += more;
                let bits = more * count * BIT;
                self.is_second[band] = bits >= excess - balance;
                excess -= bits;
            }
            balance = excess;
        }
        self.balance = balance;
        for band in self.end..shape.end {
            self.fine[band] = self.form[band] >> channel_shift >> BIT_SHIFT;
            self.form[band] = 0;
            self.is_second[band] = self.fine[band] < 1;
        }
    }
}
