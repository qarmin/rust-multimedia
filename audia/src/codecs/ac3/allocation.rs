//! How many bits each line of a spectrum has, computed from its exponents as the encoder does it (clause 6.2.2).
#![expect(
    clippy::indexing_slicing,
    reason = "lines are below 256 and bands below 50, which the tables cover"
)]

use super::tables::{HEARING, SUMS};

pub(super) const LINES: usize = 256;
pub(super) const BANDS: usize = 50;

/// First line of each band, and the end of the last one (table 6.12).
const STARTS: [usize; BANDS + 1] = {
    const WIDTHS: [(usize, usize); 5] = [(28, 1), (7, 3), (6, 6), (4, 12), (5, 24)];
    let mut starts = [0; BANDS + 1];
    let (mut band, mut kind) = (0, 0);
    while kind < WIDTHS.len() {
        let end = band + WIDTHS[kind].0;
        while band < end {
            starts[band + 1] = starts[band] + WIDTHS[kind].1;
            band += 1;
        }
        kind += 1;
    }
    starts
};

const BAND_OF_LINE: [u8; STARTS[BANDS]] = {
    let mut bands = [0; STARTS[BANDS]];
    let mut band = 0;
    while band < BANDS {
        let mut line = STARTS[band];
        while line < STARTS[band + 1] {
            bands[line] = band as u8;
            line += 1;
        }
        band += 1;
    }
    bands
};

/// The part of the model that all channels share (tables 6.6 to 6.10).
#[derive(Debug, Clone, Copy)]
pub(super) struct Model {
    slow_decay: i32,
    fast_decay: i32,
    slow_gain: i32,
    knee: i32,
    floor: i32,
    rate_code: usize,
}

impl Model {
    /// Of streams that do not tell it.
    pub(super) const USUAL: [usize; 5] = [2, 1, 1, 2, 7];

    pub(super) fn new([slow_decay, fast_decay, slow_gain, knee, floor]: [usize; 5], rate_code: usize) -> Self {
        Self {
            slow_decay: [0x0f, 0x11, 0x13, 0x15][slow_decay],
            fast_decay: [0x3f, 0x53, 0x67, 0x7b][fast_decay],
            slow_gain: [0x540, 0x4d8, 0x478, 0x410][slow_gain],
            knee: [0, 0x700, 0x900, 0xb00][knee],
            floor: [0x2f0, 0x2b0, 0x270, 0x230, 0x1f0, 0x170, 0xf0, -0x800][floor],
            rate_code,
        }
    }
}

/// The part of the model that each channel has for itself.
#[derive(Debug, Clone, Copy)]
pub(super) struct Demand {
    /// Lines with bits.
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) fast_gain: usize,
    /// Of the coarse and the fine offset together.
    pub(super) noise_offset: i32,
    /// Start of the two decays, for the channel that others are joined in.
    pub(super) leaks: [i32; 2],
}

/// Writes the quantizer of each line, out of a table for the distance from the mask.
pub(super) fn allocate(
    model: &Model,
    demand: &Demand,
    exponents: &[u8; LINES],
    corrections: Option<&[i16; BANDS]>,
    quantizers: &[u8; 64],
    out: &mut [u8; LINES],
) {
    let Demand { start, end, .. } = *demand;
    if start >= end {
        return;
    }
    let level = |line: usize| 3072 - (i32::from(exponents[line]) << 7);
    let first = usize::from(BAND_OF_LINE[start]);
    let bands = usize::from(BAND_OF_LINE[end - 1]) + 1;
    let mut levels = [0; BANDS + 1];
    for band in first..bands {
        let lines = STARTS[band].max(start)..STARTS[band + 1].min(end);
        levels[band] = lines.map(level).reduce(add_levels).unwrap_or_default();
    }
    let mut mask = excitation(model, demand, &levels, first, bands);
    for band in first..bands {
        if levels[band] < model.knee {
            mask[band] += (model.knee - levels[band]) >> 2;
        }
        mask[band] = mask[band].max(HEARING[model.rate_code][band]);
        mask[band] += corrections.map_or(0, |corrections| i32::from(corrections[band]));
        mask[band] = ((mask[band] - demand.noise_offset - model.floor).max(0) & 0x1fe0) + model.floor;
    }
    for line in start..end {
        let distance = (level(line) - mask[usize::from(BAND_OF_LINE[line])]) >> 5;
        out[line] = quantizers[distance.clamp(0, 63) as usize];
    }
}

fn add_levels(a: i32, b: i32) -> i32 {
    let difference = (a.abs_diff(b) >> 1) as usize;
    a.max(b) + SUMS.get(difference).copied().map_or(0, i32::from)
}

fn excitation(model: &Model, demand: &Demand, levels: &[i32; BANDS + 1], first: usize, bands: usize) -> [i32; BANDS] {
    /// Bands whose lowest tones mask less than the model says.
    const LOW_BANDS: usize = 22;
    const LOW_CHANNEL_BANDS: usize = 7;
    let fast_gain = (demand.fast_gain as i32 + 1) << 7;
    let [mut fast, mut slow] = demand.leaks;
    let mut mask = [0; BANDS];
    let mut band = first;
    if first == 0 {
        let is_low_channel = bands == LOW_CHANNEL_BANDS;
        let mut correction = 0;
        let mut correct = |band: usize| {
            if !(is_low_channel && band == LOW_CHANNEL_BANDS - 1) {
                correction = low_correction(correction, levels[band], levels[band + 1], band);
            }
            correction
        };
        for band in 0..2 {
            mask[band] = levels[band] - fast_gain - correct(band);
        }
        band = LOW_CHANNEL_BANDS;
        for early in 2..LOW_CHANNEL_BANDS {
            let correction = correct(early);
            fast = levels[early] - fast_gain;
            slow = levels[early] - model.slow_gain;
            mask[early] = fast - correction;
            let is_last = is_low_channel && early == LOW_CHANNEL_BANDS - 1;
            if !is_last && levels[early] <= levels[early + 1] {
                band = early + 1;
                break;
            }
        }
        while band < bands.min(LOW_BANDS) {
            let correction = correct(band);
            fast = (fast - model.fast_decay).max(levels[band] - fast_gain);
            slow = (slow - model.slow_decay).max(levels[band] - model.slow_gain);
            mask[band] = (fast - correction).max(slow);
            band += 1;
        }
    }
    for band in band..bands {
        fast = (fast - model.fast_decay).max(levels[band] - fast_gain);
        slow = (slow - model.slow_decay).max(levels[band] - model.slow_gain);
        mask[band] = fast.max(slow);
    }
    mask
}

/// `calc_lowcomp` of the standard.
fn low_correction(before: i32, level: i32, next: i32, band: usize) -> i32 {
    let jump = match band {
        0..7 => 384,
        7..20 => 320,
        _ => return (before - 128).max(0),
    };
    if level + 256 == next {
        jump
    } else if level > next {
        (before - 64).max(0)
    } else {
        before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bands_cover_all_lines() {
        assert_eq!(STARTS[BANDS], 253);
        assert_eq!((STARTS[28], STARTS[35], STARTS[41], STARTS[45]), (28, 49, 85, 133));
        assert_eq!((BAND_OF_LINE[30], BAND_OF_LINE[31], BAND_OF_LINE[252]), (28, 29, 49));
    }

    #[test]
    fn levels_add_like_powers() {
        assert_eq!(add_levels(1000, 1000), 1064);
        assert_eq!(add_levels(0, 3000), 3000);
        assert_eq!(add_levels(100, 104), 104 + 62);
    }
}
