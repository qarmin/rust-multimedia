//! The coded data of one channel: windows, scale factors, spectrum.
#![expect(
    clippy::indexing_slicing,
    reason = "numbers of windows and bands are checked when they are read"
)]

use alloc::boxed::Box;
use core::ops::Range;

use super::{
    Fault,
    bands::Bands,
    huffman::{Codebook, Codebooks, QUADS},
    prediction::{Prediction, Predictor},
    shaping::Shaping,
};
#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::{bits::BitReader, lazy::LazyLock, simd};

pub(super) const LINES: usize = 1024;
pub(super) const SHORT_LINES: usize = 128;
pub(super) const SHORT_WINDOWS: usize = 8;
pub(super) const MAX_BANDS: usize = SHORT_WINDOWS * 16;
/// Scale factor that stands for a factor of 1.
const UNIT_SCALE: i32 = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Sequence {
    #[default]
    Long,
    Start,
    Short,
    Stop,
}

/// Common to both channels of a pair, or of one channel.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Windows {
    pub(super) sequence: Sequence,
    /// Whether the window is one of Kaiser and Bessel instead of a sine.
    pub(super) is_kbd: bool,
    pub(super) bands: usize,
    /// Windows in each group.
    groups: [u8; SHORT_WINDOWS],
    group_count: usize,
    prediction: Option<Prediction>,
}

impl Windows {
    pub(super) fn read(reader: &mut BitReader<'_>, bands: &Bands) -> Result<Self, Fault> {
        reader.bit();
        let sequence = match reader.bits(2) {
            0 => Sequence::Long,
            1 => Sequence::Start,
            2 => Sequence::Short,
            _ => Sequence::Stop,
        };
        let is_kbd = reader.bit();
        let mut windows = Self {
            sequence,
            is_kbd,
            groups: [1; SHORT_WINDOWS],
            group_count: 1,
            bands: 0,
            prediction: None,
        };
        if sequence == Sequence::Short {
            windows.bands = reader.bits(4) as usize;
            for _ in 1..SHORT_WINDOWS {
                if reader.bit() {
                    windows.groups[windows.group_count - 1] += 1;
                } else {
                    windows.group_count += 1;
                }
            }
        } else {
            windows.bands = reader.bits(6) as usize;
            let has_prediction = reader.bit();
            if has_prediction {
                if bands.predicted == 0 {
                    return Err("a frame uses prediction, which AAC-LC does not have");
                }
                windows.prediction = Some(Prediction::read(reader, windows.bands, bands.predicted)?);
            }
        }
        if windows.bands >= windows.borders(bands).len() {
            return Err("a frame has more bands than its sample rate allows");
        }
        Ok(windows)
    }

    /// Bands of all groups.
    pub(super) const fn band_count(&self) -> usize {
        self.group_count * self.bands
    }

    pub(super) fn is_short(&self) -> bool {
        self.sequence == Sequence::Short
    }

    /// Borders of the bands of one window.
    pub(super) fn borders(&self, bands: &Bands) -> &'static [u16] {
        if self.is_short() { bands.short } else { bands.long }
    }

    /// The number and the lines of every coded band, for each window in its group.
    #[inline(always)]
    pub(super) fn coded_bands(&self, bands: &Bands) -> impl Iterator<Item = (usize, Range<usize>)> + use<> {
        let borders = &self.borders(bands)[..=self.bands];
        let (count, groups) = (self.bands, self.groups);
        let mut next_window = 0;
        (0..self.group_count).flat_map(move |group| {
            let first_window = next_window;
            next_window += usize::from(groups[group]);
            let windows = first_window..next_window;
            borders.windows(2).enumerate().flat_map(move |(band, border)| {
                let (start, end) = (usize::from(border[0]), usize::from(border[1]));
                windows.clone().map(move |window| {
                    (
                        group * count + band,
                        window * SHORT_LINES + start..window * SHORT_LINES + end,
                    )
                })
            })
        })
    }
}

/// What the lines of a band are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Content {
    #[default]
    Zero,
    /// Coded with one of the spectral codebooks, counted from 0.
    Coded(u8),
    Noise,
    /// The left channel with another factor.
    Intensity {
        is_inverted: bool,
    },
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Band {
    pub(super) content: Content,
    /// For the lines, the strength of noise, or the share of the left channel.
    pub(super) factor: f32,
}

#[derive(Debug)]
pub(super) struct Channel {
    pub(super) windows: Windows,
    pub(super) bands: [Band; MAX_BANDS],
    pub(super) shaping: Shaping,
    pub(super) spectrum: [f32; LINES],
    predictor: Predictor,
}

impl Default for Channel {
    fn default() -> Self {
        Self {
            windows: Windows::default(),
            bands: [Band::default(); MAX_BANDS],
            shaping: Shaping::default(),
            spectrum: [0.0; LINES],
            predictor: Predictor::default(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Pulse {
    line: usize,
    amount: f32,
}

impl Channel {
    /// Makes the block empty.
    pub(super) fn silence(&mut self) {
        self.spectrum.fill(0.0);
        self.windows = Windows::default();
        self.shaping = Shaping::default();
        self.forget();
    }

    /// Forgets the blocks before this one.
    pub(super) fn forget(&mut self) {
        self.predictor.reset();
    }

    /// Adds what the blocks before this one tell about it, in streams of the type Main.
    pub(super) fn predict(&mut self, bands: &Bands) {
        if bands.predicted == 0 {
            return;
        }
        if self.windows.is_short() {
            self.predictor.reset();
            return;
        }
        let contents = &self.bands[..self.windows.band_count()];
        self.predictor
            .run(self.windows.prediction, contents, bands, &mut self.spectrum);
    }

    /// Reads `individual_channel_stream`. `windows` are those that both channels of a pair share.
    pub(super) fn read(
        &mut self,
        reader: &mut BitReader<'_>,
        bands: &Bands,
        windows: Option<Windows>,
    ) -> Result<(), Fault> {
        let gain = reader.bits(8) as i32;
        self.windows = match windows {
            Some(windows) => windows,
            None => Windows::read(reader, bands)?,
        };
        self.read_sections(reader)?;
        self.read_factors(reader, gain)?;
        let mut pulses = [None; 4];
        if reader.bit() {
            if self.windows.is_short() {
                return Err("a frame of short windows has pulses");
            }
            read_pulses(reader, bands, &mut pulses)?;
        }
        self.shaping = if reader.bit() {
            Shaping::read(reader, self.windows.is_short(), bands.shaping_order)?
        } else {
            Shaping::default()
        };
        let has_gain_control = reader.bit();
        if has_gain_control {
            return Err("a frame uses gain control, which AAC-LC does not have");
        }
        self.read_spectrum(reader, bands, pulses)
    }

    pub(super) fn shape(&mut self, bands: &Bands) {
        self.shaping.apply(&self.windows, bands, &mut self.spectrum);
    }

    fn read_sections(&mut self, reader: &mut BitReader<'_>) -> Result<(), Fault> {
        let len_bits = if self.windows.is_short() { 3 } else { 5 };
        let longest = (1 << len_bits) - 1;
        for group in self.bands[..self.windows.band_count()].chunks_exact_mut(self.windows.bands.max(1)) {
            let mut start = 0;
            while start < group.len() {
                let content = match reader.bits(4) as u8 {
                    0 => Content::Zero,
                    book @ 1..=11 => Content::Coded(book - 1),
                    13 => Content::Noise,
                    14 => Content::Intensity { is_inverted: true },
                    15 => Content::Intensity { is_inverted: false },
                    _ => return Err("a band has a codebook that does not exist"),
                };
                let mut len = 0;
                loop {
                    let part = reader.bits(len_bits) as usize;
                    len += part;
                    if part != longest || start + len > group.len() {
                        break;
                    }
                }
                if len == 0 && reader.is_overrun() {
                    return Err("a frame is cut off");
                }
                let section = group.get_mut(start..start + len);
                let section = section.ok_or("the sections of a frame are longer than its bands")?;
                section.fill(Band { content, factor: 0.0 });
                start += len;
            }
        }
        Ok(())
    }

    fn read_factors(&mut self, reader: &mut BitReader<'_>, gain: i32) -> Result<(), Fault> {
        /// Difference between the gain of a frame and the usual strength of noise.
        const NOISE_OFFSET: i32 = 90;
        const FIRST_NOISE_BITS: u32 = 9;
        let codebooks = Codebooks::get();
        let codes = &codebooks.scale;
        let (mut scale, mut noise, mut position) = (gain, gain - NOISE_OFFSET, 0);
        let mut is_first_noise = true;
        for band in &mut self.bands[..self.windows.band_count()] {
            let exponent = match band.content {
                Content::Zero => continue,
                Content::Coded(_) => {
                    scale += read_difference(reader, codes);
                    if !(0..256).contains(&scale) {
                        return Err("a scale factor is out of range");
                    }
                    scale - UNIT_SCALE
                }
                Content::Noise => {
                    noise += if core::mem::take(&mut is_first_noise) {
                        reader.bits(FIRST_NOISE_BITS) as i32 - (1 << (FIRST_NOISE_BITS - 1))
                    } else {
                        read_difference(reader, codes)
                    };
                    noise
                }
                Content::Intensity { .. } => {
                    position += read_difference(reader, codes);
                    -position
                }
            };
            band.factor = codebooks.factor(exponent);
        }
        Ok(())
    }

    #[expect(
        clippy::use_self,
        reason = "the macro makes a function of its own, which knows no `Self`"
    )]
    fn read_spectrum(
        &mut self,
        reader: &mut BitReader<'_>,
        bands: &Bands,
        pulses: [Option<Pulse>; 4],
    ) -> Result<(), Fault> {
        let (this, pulses) = (self, &pulses);
        simd::dispatch!(
            Channel::read_lines,
            (this: &mut Channel, reader: &mut BitReader<'_>, bands: &Bands, pulses: &[Option<Pulse>; 4]) -> Result<(), Fault>
        )
    }

    #[inline(always)]
    fn read_lines(
        &mut self,
        shared: &mut BitReader<'_>,
        bands: &Bands,
        pulses: &[Option<Pulse>; 4],
    ) -> Result<(), Fault> {
        // A copy stays in registers.
        let mut local = *shared;
        let reader = &mut local;
        let books = Codebooks::get();
        let powers = &**POWERS;
        self.spectrum.fill(0.0);
        let borders = self.windows.borders(bands);
        let mut contents = self.bands.iter();
        let mut first_line = 0;
        // Written out, because the iterator of `coded_bands` is slower where nearly every band has lines.
        for &windows in &self.windows.groups[..self.windows.group_count] {
            let windows = usize::from(windows);
            for border in borders[..=self.windows.bands].windows(2) {
                let (start, end) = (usize::from(border[0]), usize::from(border[1]));
                let Some(&Band { content, factor }) = contents.next() else {
                    break;
                };
                let Content::Coded(book) = content else {
                    continue;
                };
                for window in 0..windows {
                    let window = first_line + window * SHORT_LINES;
                    let lines = &mut self.spectrum[window + start..window + end];
                    read_band(reader, (book, books), powers, factor, lines);
                    if reader.is_overrun() {
                        return Err("a frame is cut off");
                    }
                    for Pulse { line, amount } in pulses.iter().flatten() {
                        if let Some(value) = line.checked_sub(start).and_then(|place| lines.get_mut(place)) {
                            *value = with_pulse(*value, *amount, factor);
                        }
                    }
                }
            }
            first_line += windows * SHORT_LINES;
        }
        *shared = local;
        Ok(())
    }
}

/// Reads how much a scale factor differs from the one before.
#[inline]
pub(super) fn read_difference(reader: &mut BitReader<'_>, codes: &Codebook) -> i32 {
    const DIFFERENCE_OF_0: i32 = 60;
    reader.refill();
    i32::from(codes.read(reader)) - DIFFERENCE_OF_0
}

/// Reads the lines of a band with one of the spectral codebooks.
#[inline(always)]
fn read_band(
    reader: &mut BitReader<'_>,
    (book, books): (u8, &Codebooks),
    powers: &[f32; VALUES],
    factor: f32,
    lines: &mut [f32],
) {
    let codes = &books.spectrum[usize::from(book)];
    match book {
        0 | 1 => read_quads(reader, codes, lines, |_, quad| {
            books.quads.centered[quad].map(|value| value * factor)
        }),
        2 | 3 => read_quads(reader, codes, lines, |ahead, quad| {
            let (powers, ones) = (&books.quads.powers[quad], &books.quads.ones_before[quad]);
            let signs = ahead.signs(books.quads.ones[quad]);
            let mut values = [0.0; 4];
            for (place, value) in values.iter_mut().enumerate() {
                *value = signed(powers[place] * factor, signs << (ones[place] & 3));
            }
            values
        }),
        4 | 5 => read_pairs(reader, codes, lines, |_, pair| {
            pair.map(|value| {
                let value = value as i32 - 4;
                powers[value.unsigned_abs() as usize].copysign(value as f32) * factor
            })
        }),
        6..=9 => read_pairs(reader, codes, lines, |ahead, pair| {
            let signs = ahead.pair_signs(pair);
            [
                signed(powers[pair[0]] * factor, signs[0]),
                signed(powers[pair[1]] * factor, signs[1]),
            ]
        }),
        _ => {
            for lines in lines.as_chunks_mut::<2>().0 {
                reader.refill();
                let (ahead, pair) = Ahead::read(reader, codes);
                let pair = [pair >> 5, pair & 31];
                let signs = ahead.pair_signs(pair);
                let first = powers[long_value(reader, pair[0])] * factor;
                let second = powers[long_value(reader, pair[1])] * factor;
                *lines = [signed(first, signs[0]), signed(second, signs[1])];
            }
        }
    }
}

/// The bits of a code together with the signs at its end.
#[derive(Clone, Copy)]
struct Ahead {
    bits: u32,
    len: u32,
}

impl Ahead {
    /// Reads a code and returns its value, too.
    #[inline(always)]
    fn read(reader: &mut BitReader<'_>, codes: &Codebook) -> (Self, usize) {
        let bits = reader.peek(u32::BITS) as u32;
        let (value, len) = codes.read_with_len(reader);
        (Self { bits, len }, usize::from(value))
    }

    /// The last `count` bits on top, with others behind them.
    #[inline(always)]
    const fn signs(self, count: u32) -> u32 {
        self.bits << (self.len - count)
    }

    /// The signs of two values in the highest bits. Only values that are not 0 have one.
    #[inline(always)]
    fn pair_signs(self, [first, second]: [usize; 2]) -> [u32; 2] {
        let first_bits = u32::from(first != 0);
        let signs = self.signs(first_bits + u32::from(second != 0));
        [signs, signs << first_bits]
    }
}

/// Adds to the coded number behind a value.
fn with_pulse(value: f32, amount: f32, factor: f32) -> f32 {
    let coded = (value.abs() / factor).powf(0.75).round() + amount;
    let changed = coded.powf(4.0 / 3.0) * factor;
    if value > 0.0 { changed } else { -changed }
}

fn read_pulses(reader: &mut BitReader<'_>, bands: &Bands, pulses: &mut [Option<Pulse>; 4]) -> Result<(), Fault> {
    let count = reader.bits(2) as usize + 1;
    let band = reader.bits(6) as usize;
    let mut line = usize::from(*bands.long.get(band).ok_or("a pulse is in a band that does not exist")?);
    for pulse in &mut pulses[..count] {
        line += reader.bits(5) as usize;
        let amount = reader.bits(4) as f32;
        if line >= LINES {
            return Err("a pulse is behind the end of the spectrum");
        }
        *pulse = Some(Pulse { line, amount });
    }
    Ok(())
}

/// The largest value that a long code can hold, and one more.
const VALUES: usize = 1 << 13;

/// Numbers to the power of 4/3.
static POWERS: LazyLock<Box<[f32; VALUES]>> = LazyLock::new(|| {
    let mut powers = Box::new([0.0; VALUES]);
    for (value, power) in powers.iter_mut().enumerate() {
        *power = (value as f64).powf(4.0 / 3.0) as f32;
    }
    powers
});

/// Codes that fit together into what [`BitReader::refill`] loads: none is longer than 16 bits, or 20 with its signs.
const CODES_AT_ONCE: usize = 2;

#[inline(always)]
fn read_quads(
    reader: &mut BitReader<'_>,
    codes: &Codebook,
    lines: &mut [f32],
    values: impl Fn(Ahead, usize) -> [f32; 4],
) {
    for lines in lines.chunks_mut(4 * CODES_AT_ONCE) {
        reader.refill();
        for lines in lines.as_chunks_mut::<4>().0 {
            let (ahead, quad) = Ahead::read(reader, codes);
            *lines = values(ahead, quad & (QUADS - 1));
        }
    }
}

#[inline(always)]
fn read_pairs(
    reader: &mut BitReader<'_>,
    codes: &Codebook,
    lines: &mut [f32],
    values: impl Fn(Ahead, [usize; 2]) -> [f32; 2],
) {
    for lines in lines.chunks_mut(2 * CODES_AT_ONCE) {
        reader.refill();
        for lines in lines.as_chunks_mut::<2>().0 {
            let (ahead, pair) = Ahead::read(reader, codes);
            *lines = values(ahead, [pair >> 5, pair & 31]);
        }
    }
}

/// Gives a number the sign in the highest bit, if it is not 0.
#[inline(always)]
fn signed(magnitude: f32, sign: u32) -> f32 {
    // Without a branch, because nobody can guess which numbers are 0.
    f32::from_bits(magnitude.to_bits() | sign & u32::from(magnitude != 0.0) << 31)
}

/// A value of 16 is followed by a longer one, whose length is coded in ones.
#[inline(always)]
fn long_value(reader: &mut BitReader<'_>, value: usize) -> usize {
    const ESCAPE: usize = 16;
    /// Of the longest value that is allowed.
    const MOST_ONES: u32 = 8;
    if value != ESCAPE {
        return value;
    }
    let ones = (reader.peek(MOST_ONES) as u8).leading_ones();
    reader.skip(ones + 1);
    let bits = ones + 4;
    let rest = reader.peek(bits) as usize;
    reader.skip(bits);
    ((1 << bits) + rest).min(VALUES - 1)
}
