//! Everything that a frame says in front of its excitation: RFC 6716, sections 4.2.7.3 to 4.2.7.7.

#![expect(
    clippy::indexing_slicing,
    reason = "all places are below the number of symbols of a table or of subframes"
)]

use super::{
    super::range::RangeDecoder,
    MAX_FRAME, SUBFRAMES, Speed, excitation,
    lsf::{Book, Frequencies},
    tables as t,
};

/// How a frame depends on the one before it in the same packet.
#[derive(Debug, Clone, Copy)]
pub(super) struct Context {
    pub(super) speed: Speed,
    pub(super) subframes: usize,
    pub(super) is_active: bool,
    /// The frame before it was there, so gains and lags may be differences.
    pub(super) is_relative: bool,
    pub(super) has_scale: bool,
}

/// What the next frame of a channel builds upon.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Memory {
    gain: Option<i32>,
    /// Of a voiced frame.
    lag: Option<i32>,
}

#[derive(Debug)]
pub(super) struct Pitch {
    pub(super) lags: [usize; SUBFRAMES],
    pub(super) filters: [[i8; 5]; SUBFRAMES],
    /// How strongly earlier frames count, with 14 bits behind the point.
    pub(super) scale: u16,
}

#[derive(Debug)]
pub(super) struct Frame {
    /// With 16 bits behind the point.
    pub(super) gains: [i32; SUBFRAMES],
    pub(super) frequencies: Frequencies,
    /// Share of `frequencies` in the first half of the frame, in quarters.
    pub(super) blend: i32,
    /// Only of a voiced frame.
    pub(super) pitch: Option<Pitch>,
    /// With 23 bits behind the point.
    pub(super) excitation: [i32; MAX_FRAME],
}

impl Frame {
    pub(super) fn read(range: &mut RangeDecoder<'_>, context: Context, memory: &mut Memory) -> Self {
        let kind = range.symbol(t::FRAME_TYPES[usize::from(context.is_active)]);
        let is_voiced = kind / 2 == 2;
        let is_long = context.subframes == SUBFRAMES;
        let gains = read_gains(range, context, kind / 2, &mut memory.gain);
        let frequencies = Book::new(context.speed == Speed::Wide).read(range, is_voiced);
        let blend = if is_long {
            range.symbol(t::LSF_BLEND[0]) as i32
        } else {
            4
        };
        let pitch = is_voiced.then(|| read_pitch(range, context, &mut memory.lag));
        if !is_voiced {
            memory.lag = None;
        }
        const EVEN: [u8; 4] = [64; 4];
        let seed = range.symbol(&EVEN) as u32;
        let samples = context.subframes * context.speed.subframe();
        Self {
            gains,
            frequencies,
            blend,
            pitch,
            excitation: excitation::read(range, kind, seed, samples),
        }
    }
}

fn read_gains(
    range: &mut RangeDecoder<'_>,
    context: Context,
    signal: usize,
    memory: &mut Option<i32>,
) -> [i32; SUBFRAMES] {
    const EVEN: [u8; 8] = [32; 8];
    const MAX_FALL: i32 = 16;
    const LARGEST: i32 = 63;
    let mut gains = [0; SUBFRAMES];
    for (index, gain) in gains.iter_mut().take(context.subframes).enumerate() {
        let is_whole = index == 0 && !context.is_relative;
        let log = if is_whole {
            let high = range.symbol(t::GAIN_HIGH[signal]);
            let value = (high << 3 | range.symbol(&EVEN)) as i32;
            memory.map_or(value, |last| value.max(last - MAX_FALL))
        } else {
            let last = memory.unwrap_or(0);
            let change = range.symbol(t::GAIN_CHANGE[0]) as i32;
            (2 * change - MAX_FALL).max(last + change - 4).clamp(0, LARGEST)
        };
        *memory = Some(log);
        *gain = power(((0x1D_1C71 * log) >> 16) + 2090);
    }
    gains
}

/// 2 to the power of a number with 7 bits behind the point, as the format defines it.
const fn power(log: i32) -> i32 {
    let (whole, part) = (log >> 7, log & 127);
    (1 << whole) + (((-174 * part * (128 - part)) >> 16) + part) * ((1 << whole) >> 7)
}

fn read_pitch(range: &mut RangeDecoder<'_>, context: Context, memory: &mut Option<i32>) -> Pitch {
    let speed = context.speed;
    // Lags are 2 to 18 ms long.
    let (lowest, highest) = (2 * speed.per_millisecond() as i32, 18 * speed.per_millisecond() as i32);
    let last = memory.filter(|_| context.is_relative);
    let change = last.and_then(|last| match range.symbol(t::LAG_CHANGE[0]) {
        0 => None,
        change => Some(last + change as i32 - 9),
    });
    let lag = change.unwrap_or_else(|| {
        let high = range.symbol(t::LAG_HIGH[0]) as i32;
        let low = range.symbol(t::LAG_LOW[speed as usize]) as i32;
        high * lowest / 4 + low + lowest
    });
    *memory = Some(lag);

    let is_long = context.subframes == SUBFRAMES;
    let is_narrow = speed == Speed::Narrow;
    let contour = range.symbol(t::CONTOUR[usize::from(!is_narrow) * 2 + usize::from(is_long)]);
    let changes: &[i8] = match (is_narrow, is_long) {
        (true, false) => &t::CONTOURS_NARROW_SHORT[contour],
        (true, true) => &t::CONTOURS_NARROW_LONG[contour],
        (false, false) => &t::CONTOURS_WIDER_SHORT[contour],
        (false, true) => &t::CONTOURS_WIDER_LONG[contour],
    };
    let mut pitch = Pitch {
        lags: [0; SUBFRAMES],
        filters: [[0; 5]; SUBFRAMES],
        scale: 0,
    };
    for (to, change) in pitch.lags.iter_mut().zip(changes) {
        *to = (lag + i32::from(*change)).clamp(lowest, highest) as usize;
    }
    let periodicity = range.symbol(t::PERIODICITY[0]);
    for filter in pitch.filters.iter_mut().take(context.subframes) {
        let index = range.symbol(t::FILTER[periodicity]);
        *filter = match periodicity {
            0 => t::FILTERS_0[index],
            1 => t::FILTERS_1[index],
            _ => t::FILTERS_2[index],
        };
    }
    const SCALES: [u16; 3] = [15565, 12288, 8192];
    let scale = if context.has_scale {
        range.symbol(t::FILTER_SCALE[0])
    } else {
        0
    };
    pitch.scale = SCALES[scale];
    pitch
}
