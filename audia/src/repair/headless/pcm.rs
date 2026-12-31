//! Tells how PCM is stored by its samples alone: read the right way, sound can be predicted from what came before, and read in any other way it looks like noise.

use std::ops::Range;

use super::channels;
use crate::{
    error::Result,
    input::Input,
    media::{Endian, PcmEncoding, PcmLayout},
};

const WINDOWS: u64 = 48;
/// Holds whole samples of every form.
const WINDOW_BYTES: u64 = 6144;
/// Less of it says nothing.
const LEAST_WINDOWS: usize = 2;
const LEAST_BYTES: u64 = 4096;
/// Every form repeats itself after so many bytes when nothing but one value is there.
const COMMON_BYTES: usize = 24;
const MOST_CHANNELS: u16 = 8;
const MOST_CHANNELS_OF_BYTES: u16 = 2;
/// The part of its bits that a sample of sound needs at most when it is predicted. Noise needs all of them.
const MOST_OF_BITS: f64 = 0.94;
/// How much a prediction has to save in samples of one byte, where no other byte tells whether they are sound.
const LEAST_PREDICTED: f64 = 0.95;
/// The part of their bits that such samples need at most to be sound without that, because they stay near silence.
const MOST_ALONE: f64 = 0.85;
/// The part of its bits that a sample needs at most compared with one that begins a byte earlier or later.
const MOST_OF_OTHER_PHASES: f64 = 0.97;
const BITS_PER_BYTE: f64 = 8.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Form {
    Float64,
    Float32,
    Signed32,
    Signed24,
    Signed16,
    Unsigned8,
    ALaw,
    MuLaw,
}

impl Form {
    /// Those that can be told for certain come first.
    pub(super) const ALL: [Self; 8] = [
        Self::Float64,
        Self::Float32,
        Self::Signed32,
        Self::Signed24,
        Self::Signed16,
        Self::Unsigned8,
        Self::ALaw,
        Self::MuLaw,
    ];

    pub(super) const fn bytes(self) -> u16 {
        match self {
            Self::Float64 => 8,
            Self::Float32 | Self::Signed32 => 4,
            Self::Signed24 => 3,
            Self::Signed16 => 2,
            Self::Unsigned8 | Self::ALaw | Self::MuLaw => 1,
        }
    }

    pub(super) const fn layout(self) -> PcmLayout {
        let bytes = self.bytes() as u8;
        PcmLayout {
            encoding: match self {
                Self::Float64 | Self::Float32 => PcmEncoding::Float,
                Self::Signed32 | Self::Signed24 | Self::Signed16 => PcmEncoding::Signed,
                Self::Unsigned8 => PcmEncoding::Unsigned,
                Self::ALaw => PcmEncoding::ALaw,
                Self::MuLaw => PcmEncoding::MuLaw,
            },
            endian: Endian::Little,
            bytes,
            bits: bytes * 8,
        }
    }

    /// The one that most files of this form have, because no sample tells it.
    pub(super) const fn usual_rate(self) -> u32 {
        match self {
            Self::Signed16 => 44_100,
            Self::Float64 | Self::Float32 | Self::Signed32 | Self::Signed24 => 48_000,
            Self::Unsigned8 => 11_025,
            Self::ALaw | Self::MuLaw => 8000,
        }
    }

    const fn is_float(self) -> bool {
        matches!(self, Self::Float64 | Self::Float32)
    }

    /// A number that grows with the level. That of floating point has steps like the numbers themselves.
    fn level(self, sample: &[u8]) -> i64 {
        const ALAW_TOGGLE: u8 = 0x55;
        const SIGN: u8 = 0x80;
        match (self, sample) {
            (Self::Float64, &[a, b, c, d, e, f, g, h]) => {
                let bits = i64::from_le_bytes([a, b, c, d, e, f, g, h]);
                let magnitude = (bits & i64::MAX) >> 4;
                if bits < 0 { -magnitude } else { magnitude }
            }
            (Self::Float32, &[a, b, c, d]) => {
                let bits = i32::from_le_bytes([a, b, c, d]);
                let magnitude = i64::from(bits & i32::MAX);
                if bits < 0 { -magnitude } else { magnitude }
            }
            (Self::Signed32, &[a, b, c, d]) => i32::from_le_bytes([a, b, c, d]).into(),
            (Self::Signed24, &[a, b, c]) => i64::from(i32::from_le_bytes([0, a, b, c]) >> 8),
            (Self::Signed16, &[a, b]) => i16::from_le_bytes([a, b]).into(),
            (Self::Unsigned8, &[a]) => i64::from(a) - 0x80,
            // Both count steps from the smallest one on.
            (Self::ALaw, &[a]) => {
                let code = a ^ ALAW_TOGGLE;
                let steps = i64::from(code & !SIGN);
                if code & SIGN == 0 { -steps } else { steps }
            }
            (Self::MuLaw, &[a]) => {
                let code = !a;
                let steps = i64::from(code & !SIGN);
                if code & SIGN == 0 { steps } else { -steps }
            }
            _ => 0,
        }
    }

    fn value(self, sample: &[u8]) -> f64 {
        match (self, sample) {
            (Self::Float32, &[a, b, c, d]) => f32::from_le_bytes([a, b, c, d]).into(),
            (Self::Float64, &[a, b, c, d, e, f, g, h]) => f64::from_le_bytes([a, b, c, d, e, f, g, h]),
            _ => self.level(sample) as f64,
        }
    }

    /// Whether a number of floating point is one that sound has.
    fn is_usual(self, sample: &[u8]) -> bool {
        const USUAL: Range<f64> = 1e-12..1e10;
        let value = self.value(sample);
        value == 0.0 || USUAL.contains(&value.abs())
    }
}

/// How the samples of a file are stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Pcm {
    pub(super) form: Form,
    pub(super) channels: u16,
}

impl Pcm {
    pub(super) const fn frame_bytes(self) -> u16 {
        self.form.bytes() * self.channels
    }
}

/// What is known about the samples from elsewhere.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Known {
    pub(super) layout: Option<PcmLayout>,
    pub(super) sample_bytes: Option<u16>,
    pub(super) channels: Option<u16>,
    /// A place where a sample begins.
    pub(super) start: Option<u64>,
}

impl Known {
    fn allows(&self, form: Form, phase: u64) -> bool {
        self.layout.is_none_or(|known| {
            let layout = form.layout();
            (known.encoding, known.bytes) == (layout.encoding, layout.bytes)
        }) && self.sample_bytes.is_none_or(|bytes| bytes == form.bytes())
            && self.start.is_none_or(|start| start % u64::from(form.bytes()) == phase)
    }
}

/// How samples are stored, and the remainder of the places at which they begin by their length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Found {
    pub(super) pcm: Pcm,
    pub(super) phase: u64,
}

/// Parts of the file, spread over all of it, each with its place.
struct Windows(Vec<(u64, Vec<u8>)>);

impl Windows {
    fn read(input: &mut Input<'_>, sound: Range<u64>) -> Result<Self> {
        let bytes = sound.end.saturating_sub(sound.start);
        let count = (bytes / WINDOW_BYTES).clamp(1, WINDOWS);
        let mut windows = Vec::new();
        for index in 0..count {
            input.control().cancel.check()?;
            let place = sound.start + (bytes / count) * index;
            let len = WINDOW_BYTES.min(sound.end - place) as usize;
            let data = input.up_to(place, len)?;
            let is_steady = data.iter().zip(data.iter().skip(COMMON_BYTES)).all(|(a, b)| a == b);
            if !is_steady {
                windows.push((place, data.to_vec()));
            }
        }
        Ok(Self(windows))
    }

    /// The levels of whole samples in each window and the number of the first one. `None` for numbers of floating point that no sound has.
    fn levels(&self, form: Form, phase: u64) -> Option<Vec<(u64, Vec<i64>)>> {
        const USUAL_OF_100: usize = 98;
        /// The others may be damaged.
        const USUAL_WINDOWS_OF_100: usize = 75;
        let width = u64::from(form.bytes());
        let mut usual_windows = 0;
        let levels = self
            .0
            .iter()
            .map(|(place, data)| {
                let skipped = (phase + width - place % width) % width;
                let samples = data.get(skipped as usize..).unwrap_or_default();
                let samples = samples.chunks_exact(usize::from(form.bytes()));
                let all = samples.len();
                let mut usual = 0;
                let levels = samples.map(|sample| {
                    usual += usize::from(form.is_usual(sample));
                    form.level(sample)
                });
                let levels = levels.collect();
                usual_windows += usize::from(usual * 100 >= all * USUAL_OF_100);
                ((place + skipped) / width, levels)
            })
            .collect();
        (!form.is_float() || usual_windows * 100 >= self.0.len() * USUAL_WINDOWS_OF_100).then_some(levels)
    }

    /// The numbers that the samples stand for, with the number of the first one in each window.
    fn values(&self, form: Form, phase: u64) -> Vec<(u64, Vec<f64>)> {
        let width = u64::from(form.bytes());
        let of_window = |(place, data): &(u64, Vec<u8>)| {
            let skipped = (phase + width - place % width) % width;
            let samples = data.get(skipped as usize..).unwrap_or_default();
            let samples = samples.chunks_exact(usize::from(form.bytes()));
            // Noise at a damaged place can be a number that hides all others.
            let values = samples.map(|sample| if form.is_usual(sample) { form.value(sample) } else { 0.0 });
            ((place + skipped) / width, values.collect())
        };
        self.0.iter().map(of_window).collect()
    }
}

/// Bits that a sample needs, as those of a steep distribution around zero.
#[derive(Default, Clone, Copy)]
struct Bits {
    sum: f64,
    samples: usize,
}

impl Bits {
    fn of(size: f64, samples: usize, most: f64) -> Self {
        let mean = size / samples.max(1) as f64;
        let each = (2.0 * std::f64::consts::E).mul_add(mean, 1.0).log2().min(most);
        Self {
            sum: each * samples as f64,
            samples,
        }
    }

    fn add(&mut self, other: Self) {
        self.sum += other.sum;
        self.samples += other.samples;
    }

    fn mean(self) -> f64 {
        self.sum / self.samples.max(1) as f64
    }
}

/// What a channel needs without and with a prediction.
#[derive(Default, Clone, Copy)]
struct Cost {
    alone: Bits,
    predicted: Bits,
}

/// The least that one channel needs in one window.
fn cost(channel: &[i64], before: Option<&[i64]>, most: f64) -> Cost {
    let mut sizes = [0.0_f64; 4];
    let mut joint = [0.0_f64; 3];
    let mut last = [0_i64; 3];
    let mut last_joint = [0_i64; 2];
    for (index, &value) in channel.iter().enumerate() {
        let first = value - last[0];
        let second = first - last[1];
        let third = second - last[2];
        last = [value, first, second];
        for (size, error) in sizes.iter_mut().zip([value, first, second, third]) {
            *size += error.unsigned_abs() as f64;
        }
        if let Some(&other) = before.and_then(|before| before.get(index)) {
            let difference = value - other;
            let first = difference - last_joint[0];
            let second = first - last_joint[1];
            last_joint = [difference, first];
            for (size, error) in joint.iter_mut().zip([difference, first, second]) {
                *size += error.unsigned_abs() as f64;
            }
        }
    }
    let joint = if before.is_some() { joint } else { [f64::MAX; 3] };
    let least = sizes.iter().chain(&joint).copied().fold(f64::MAX, f64::min);
    Cost {
        alone: Bits::of(sizes[0], channel.len(), most),
        predicted: Bits::of(least, channel.len(), most),
    }
}

/// Whether the levels go up and down around zero, unlike those of text or tables.
fn is_around_zero(levels: &[(u64, Vec<i64>)]) -> bool {
    /// Of 100 levels.
    const LEAST_ON_EACH_SIDE: usize = 2;
    let all = levels.iter().map(|(_, levels)| levels.len()).sum::<usize>();
    let below = levels
        .iter()
        .flat_map(|(_, levels)| levels)
        .filter(|&&level| level < 0)
        .count();
    below.min(all - below) * 100 >= all * LEAST_ON_EACH_SIDE
}

/// Bits that each byte of the file needs, `None` when it is no sound in this form, unless that is certain.
fn bits_per_byte(levels: &[(u64, Vec<i64>)], pcm: Pcm, is_certain: bool) -> Option<f64> {
    let channels = usize::from(pcm.channels);
    let most = f64::from(pcm.form.bytes()) * BITS_PER_BYTE;
    let mut costs = vec![Cost::default(); channels];
    for (first, levels) in levels {
        // Zeros below the sound, as when 16 bits stand in 24, are no part of it.
        let shift = levels
            .iter()
            .fold(0, |all, &level| all | level)
            .trailing_zeros()
            .min(63);
        let mut split = vec![Vec::new(); channels];
        // The windows do not begin with the same channel.
        let turn = (*first % channels as u64) as usize;
        for (index, &level) in levels.iter().enumerate() {
            if let Some(channel) = split.get_mut((index + turn) % channels) {
                channel.push(level >> shift);
            }
        }
        let mut before: Option<&[i64]> = None;
        for (total, channel) in costs.iter_mut().zip(&split) {
            let cost = cost(channel, before, most);
            total.alone.add(cost.alone);
            total.predicted.add(cost.predicted);
            before = Some(channel);
        }
    }
    let is_noise = |cost: &Cost| cost.predicted.mean() > most * MOST_OF_BITS;
    let sum = |bits: fn(&Cost) -> Bits| costs.iter().map(|cost| bits(cost).mean()).sum::<f64>() / channels as f64;
    let (alone, predicted) = (sum(|cost| cost.alone), sum(|cost| cost.predicted));
    let is_told = pcm.form.bytes() > 1 || predicted < alone * LEAST_PREDICTED || alone < most * MOST_ALONE;
    (is_certain || is_told && !costs.iter().any(is_noise)).then_some(predicted / f64::from(pcm.form.bytes()))
}

/// Finds out how the samples in a part of the file are stored, `None` when they look like nothing.
pub(super) fn find(input: &mut Input<'_>, sound: Range<u64>, known: &Known) -> Result<Option<Found>> {
    let windows = Windows::read(input, sound)?;
    if (windows.0.iter().map(|(_, data)| data.len() as u64).sum::<u64>()) < LEAST_BYTES
        || windows.0.len() < LEAST_WINDOWS
    {
        return Ok(None);
    }
    let mut best: Option<(f64, Found)> = None;
    for form in Form::ALL {
        // Numbers of floating point that sound has are none by chance.
        let is_certain = form.is_float() || known.sample_bytes.is_some() || known.layout.is_some();
        // One byte says too little for more of them, which only find patterns.
        let most = if form.bytes() == 1 {
            MOST_CHANNELS_OF_BYTES
        } else {
            MOST_CHANNELS
        };
        let most = most.max(known.channels.unwrap_or_default().min(MOST_CHANNELS));
        let mut of_phases = Vec::new();
        for phase in (0..u64::from(form.bytes())).filter(|&phase| known.allows(form, phase)) {
            let Some(levels) = windows.levels(form, phase) else {
                continue;
            };
            if !is_certain && !is_around_zero(&levels) {
                continue;
            }
            let mut least = BITS_PER_BYTE;
            for channels in 1..=most {
                input.control().cancel.check()?;
                if let Some(bits) = bits_per_byte(&levels, Pcm { form, channels }, is_certain) {
                    least = least.min(bits);
                }
            }
            of_phases.push((least, phase));
        }
        of_phases.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (Some(&(bits, phase)), other) = (of_phases.first(), of_phases.get(1)) else {
            continue;
        };
        let is_told = is_certain || other.is_none_or(|(other, _)| bits < other * MOST_OF_OTHER_PHASES);
        if is_told && bits < BITS_PER_BYTE && best.is_none_or(|(least, _)| bits < least) {
            let pcm = Pcm { form, channels: 1 };
            best = Some((bits, Found { pcm, phase }));
        }
        // By chance no other bytes are numbers of floating point that sound has.
        if form.is_float() && best.is_some() {
            break;
        }
    }
    let Some((
        _,
        Found {
            pcm: Pcm { form, .. },
            phase,
        },
    )) = best
    else {
        return Ok(None);
    };
    let channels = match known.channels {
        Some(channels) => channels,
        None => channels::count(&windows.values(form, phase), MOST_CHANNELS, &input.control().cancel)?,
    };
    Ok(Some(Found {
        pcm: Pcm { form, channels },
        phase,
    }))
}

/// Whether a short part of the file that begins at `place` looks like sound of the form that was found.
pub(super) fn is_like(data: &[u8], place: u64, found: Found) -> bool {
    let form = found.pcm.form;
    let windows = Windows(vec![(place, data.to_vec())]);
    let Some(levels) = windows.levels(form, found.phase) else {
        return false;
    };
    // The number of channels may be wrong, which must not make sound look like noise.
    (1..=MOST_CHANNELS).any(|channels| bits_per_byte(&levels, Pcm { form, channels }, form.is_float()).is_some())
}
