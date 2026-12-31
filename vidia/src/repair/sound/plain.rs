//! Sound without compression, whose samples change little from one to the next when they are read in the right way.

use std::ops::Range;

use memchr::memmem;

use super::{
    Gap,
    clock::{Clock, Timing, choose},
};
use crate::{
    containers::mp4::bare::{BareSound, SoundEntry, SoundSample},
    media::{AudioCodec, TrackKind},
};

/// The usual ones first.
const RATES: [u32; 10] = [
    48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 11_025, 8000, 96_000, 12_000,
];
const LAYOUTS: [Layout; 4] = [
    Layout::new(2, Coding::LittleEndian),
    Layout::new(2, Coding::BigEndian),
    Layout::new(3, Coding::LittleEndian),
    Layout::new(3, Coding::BigEndian),
];
const OF_ONE_BYTE: [Coding; 3] = [Coding::Unsigned, Coding::MuLaw, Coding::ALaw];
/// Gaps that are looked at to find the layout, and bytes of each.
const TRIALS: usize = 200;
const TRIAL_BYTES: usize = 1 << 14;
const LEAST_GAPS: usize = 4;
/// Largest mean step between samples as a part of their mean size. Random numbers have 1.33.
const SMOOTH: f64 = 0.7;
/// For samples of one byte, which are recognized by how many of them are silent as well.
const SMOOTH_BYTES: f64 = 0.8;
const NOISE: f64 = 1.2;
/// The next best layout has to be so much worse.
const CLEARLY: f64 = 1.3;

/// What the bytes of a sample stand for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Coding {
    Unsigned,
    /// The laws of ITU-T G.711.
    MuLaw,
    ALaw,
    LittleEndian,
    BigEndian,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Layout {
    bytes: usize,
    coding: Coding,
}

/// Sums over the samples of a piece of sound.
#[derive(Debug, Clone, Copy, Default)]
struct Steps {
    size: f64,
    /// Between neighbours, for those that begin at an even and at an odd place.
    even: f64,
    odd: f64,
    /// Between every sample and the next but one.
    double: f64,
}

impl Layout {
    const fn new(bytes: usize, coding: Coding) -> Self {
        Self { bytes, coding }
    }

    const fn entry(self) -> SoundEntry {
        match self.coding {
            Coding::MuLaw => SoundEntry::Law { is_a: false },
            Coding::ALaw => SoundEntry::Law { is_a: true },
            coding => SoundEntry::Pcm {
                bytes: self.bytes as u16,
                is_big_endian: matches!(coding, Coding::BigEndian),
            },
        }
    }

    /// For one byte, how much more common the eighth of the values around silence is than the one farthest from it.
    fn quietness(self, parts: &[&[u8]]) -> f64 {
        const CODES: usize = 256;
        const EIGHTH: usize = CODES / 8;
        let mut counts = [0_u32; CODES];
        for &byte in parts.iter().flat_map(|part| part.iter()) {
            if let Some(count) = counts.get_mut(usize::from(byte)) {
                *count += 1;
            }
        }
        let mut codes: Vec<_> = (0..=u8::MAX).zip(counts).collect();
        codes.sort_by(|a, b| f64::total_cmp(&self.value(&[a.0]).abs(), &self.value(&[b.0]).abs()));
        let sum = |codes: &[(u8, u32)]| codes.iter().map(|&(_, count)| f64::from(count)).sum::<f64>();
        let quiet = codes.first_chunk::<EIGHTH>().map_or(0.0, |codes| sum(codes));
        let loud = codes.last_chunk::<EIGHTH>().map_or(0.0, |codes| sum(codes));
        (quiet - loud) / sum(&codes).max(1.0)
    }

    fn value(self, sample: &[u8]) -> f64 {
        const ZERO: u8 = 0x80;
        let first = sample.first().copied().unwrap_or(ZERO);
        let mut wide = [0; 4];
        let place = if self.coding == Coding::BigEndian {
            0
        } else {
            wide.len() - self.bytes
        };
        if let Some(part) = wide.get_mut(place..place + self.bytes) {
            part.copy_from_slice(sample);
        }
        let value = match self.coding {
            Coding::Unsigned => i32::from(first) - i32::from(ZERO),
            Coding::MuLaw => of_mu_law(first),
            Coding::ALaw => of_a_law(first),
            Coding::LittleEndian => i32::from_le_bytes(wide),
            Coding::BigEndian => i32::from_be_bytes(wide),
        };
        f64::from(value)
    }

    fn steps(self, data: &[u8]) -> Steps {
        let samples = data.chunks_exact(self.bytes).map(|sample| self.value(sample));
        let (mut last, mut before) = (0.0, 0.0);
        let mut steps = Steps::default();
        for (index, value) in samples.enumerate() {
            let step = f64::abs(value - last);
            // data that is filled up with one byte is no quiet sound
            if self.bytes == 1 && step == 0.0 {
                continue;
            }
            steps.size += f64::abs(value);
            *(if index % 2 == 0 {
                &mut steps.odd
            } else {
                &mut steps.even
            }) += step;
            steps.double += f64::abs(value - before);
            before = last;
            last = value;
        }
        steps
    }
}

fn of_mu_law(code: u8) -> i32 {
    const BIAS: i32 = 0x84;
    let code = !code;
    let size = (((i32::from(code & 0xF) << 3) + BIAS) << (code >> 4 & 7)) - BIAS;
    if code & 0x80 == 0 { size } else { -size }
}

fn of_a_law(code: u8) -> i32 {
    const INVERTED: u8 = 0x55;
    const HALF_STEP: i32 = 8;
    const LEADING_ONE: i32 = 0x100;
    let code = code ^ INVERTED;
    let size = (i32::from(code & 0xF) << 4) + HALF_STEP;
    let size = match code >> 4 & 7 {
        0 => size,
        exponent => (size + LEADING_ONE) << (exponent - 1),
    };
    if code & 0x80 == 0 { -size } else { size }
}

impl Steps {
    fn add(self, other: Self) -> Self {
        Self {
            size: self.size + other.size,
            even: self.even + other.even,
            odd: self.odd + other.odd,
            double: self.double + other.double,
        }
    }

    /// Low for sound, whatever the number of its channels.
    fn roughness(self) -> f64 {
        (self.even + self.odd).min(self.double) / self.size
    }

    /// The two values of a pair differ in another way than those of two pairs.
    fn is_stereo(self) -> bool {
        const DIFFERENCE: f64 = 1.15;
        let (low, high) = (self.even.min(self.odd), self.even.max(self.odd));
        self.double < self.even + self.odd || high > low * DIFFERENCE
    }
}

/// The sound between the pictures, with the times of the pictures that follow from it.
pub(super) fn find(data: &[u8], gaps: &[Gap], pictures: usize, known: Option<f64>) -> Option<(BareSound, Timing)> {
    if gaps.len() < LEAST_GAPS {
        return None;
    }
    let (layout, channels) = layout(data, gaps)?;
    let block = layout.bytes * usize::from(channels);
    let mut samples = Vec::new();
    let mut pieces = Vec::new();
    let mut time = 0;
    for (index, gap) in gaps.iter().enumerate() {
        let range = if index == 0 {
            behind_header(data, gap, block)
        } else {
            let numbers = numbers_at_end(data.get(gap.range.clone()).unwrap_or_default());
            let length = gap.range.len() - numbers;
            gap.range.start..gap.range.start + length / block * block
        };
        let part = data.get(range.clone()).unwrap_or_default();
        let is_noise = layout.steps(part.get(..TRIAL_BYTES).unwrap_or(part)).roughness() > NOISE;
        if part.is_empty() || is_noise {
            continue;
        }
        let duration = u32::try_from(range.len() / block).ok()?;
        samples.push(SoundSample { range, time, duration });
        let start = time;
        time += i64::from(duration);
        pieces.push((index, start.unsigned_abs(), time.unsigned_abs()));
    }
    let of_seconds = known.is_none().then(|| rate_of_seconds(&samples)).flatten();
    let rates = of_seconds.map_or_else(|| RATES.to_vec(), |rate| vec![rate]);
    let timing = choose(&rates, &Clock::new(pieces.into_iter(), gaps, pictures), known, None);
    let rate = timing.rate;
    let sound = BareSound {
        kind: TrackKind::Audio {
            codec: AudioCodec::Other,
            sample_rate: rate,
            channels,
        },
        entry: layout.entry(),
        rate,
        channels,
        samples,
        delay: 0,
    };
    Some((sound, timing)).filter(|(sound, _)| sound.samples.len() >= LEAST_GAPS)
}

/// The rate when every piece holds a second, as cameras write them.
fn rate_of_seconds(samples: &[SoundSample]) -> Option<u32> {
    /// Some cameras write 11024 samples and call it a second.
    const INEXACT: u32 = 20;
    let mut lengths: Vec<_> = samples.iter().map(|sample| sample.duration).collect();
    lengths.sort_unstable();
    let usual = *lengths.get(lengths.len() / 2)?;
    RATES.into_iter().find(|rate| rate.abs_diff(usual) <= INEXACT)
}

/// Format of the samples and number of channels.
fn layout(data: &[u8], gaps: &[Gap]) -> Option<(Layout, u16)> {
    // the first one may begin with headers, the last one is cut
    let parts = gaps.iter().skip(1).take(gaps.len() - 2).take(TRIALS);
    let parts: Vec<_> = parts
        .filter_map(|gap| data.get(gap.range.clone()))
        .map(|part| part.get(..part.len() - numbers_at_end(part)).unwrap_or(part))
        .collect();
    let steps = LAYOUTS.map(|layout| {
        let parts = parts.iter().map(|part| part.get(..TRIAL_BYTES).unwrap_or(part));
        let sum = parts.map(|part| layout.steps(part)).fold(Steps::default(), Steps::add);
        (layout, sum)
    });
    let mut steps: Vec<_> = steps.into_iter().filter(|(_, steps)| steps.size > 0.0).collect();
    steps.sort_by(|a, b| a.1.roughness().total_cmp(&b.1.roughness()));
    let &[(mut layout, mut best), (_, second), ..] = steps.as_slice() else {
        return None;
    };
    let is_clear = best.roughness() * CLEARLY < second.roughness();
    if !is_clear {
        (layout, best) = of_one_byte(&parts)?;
    }
    let channels = if best.is_stereo() { 2 } else { 1 };
    let block = layout.bytes * usize::from(channels);
    let whole = parts.iter().filter(|part| part.len() % block == 0).count();
    let smooth = if layout.bytes == 1 { SMOOTH_BYTES } else { SMOOTH };
    (best.roughness() < smooth && whole * 10 >= parts.len() * 9).then_some((layout, channels))
}

/// Samples of one byte are as smooth in pairs, whatever the order of the two bytes is.
fn of_one_byte(parts: &[&[u8]]) -> Option<(Layout, Steps)> {
    const LEAST: f64 = 0.4;
    const AHEAD: f64 = 0.1;
    let mut layouts = OF_ONE_BYTE.map(|coding| {
        let layout = Layout::new(1, coding);
        (layout, layout.quietness(parts))
    });
    layouts.sort_by(|a, b| b.1.total_cmp(&a.1));
    let [(layout, best), (_, second), _] = layouts;
    let steps = parts.iter().map(|part| part.get(..TRIAL_BYTES).unwrap_or(part));
    let steps = steps.map(|part| layout.steps(part)).fold(Steps::default(), Steps::add);
    (best > LEAST && best > second + AHEAD).then_some((layout, steps))
}

/// Bytes of a track with the numbers of the pictures, which cameras write behind the sound.
fn numbers_at_end(data: &[u8]) -> usize {
    const LEAST: usize = 2;
    let numbers = data.rchunks_exact(size_of::<u32>());
    let mut numbers = numbers.map(|bytes| bytes.iter().fold(0_u32, |number, &byte| number << 8 | u32::from(byte)));
    let mut last = numbers.next().unwrap_or(0);
    let before = numbers.take_while(|&number| {
        let is_before = number.checked_add(1) == Some(last);
        last = number;
        is_before
    });
    let count = before.count() + 1;
    if count >= LEAST { count * size_of::<u32>() } else { 0 }
}

/// The first gap without the header of the box with the media data, as whole samples up to its end.
fn behind_header(data: &[u8], gap: &Gap, block: usize) -> Range<usize> {
    const NAME: &[u8] = b"mdat";
    const HEADERS: usize = 1 << 16;
    const LARGE_SIZE: usize = 8;
    const HAS_LARGE_SIZE: [u8; 4] = [0, 0, 0, 1];
    let part = data.get(gap.range.clone()).unwrap_or_default();
    let head = part.get(..HEADERS).unwrap_or(part);
    let name = memmem::find(head, NAME);
    let start = name.map_or(0, |name| {
        let is_large = head.get(..name).is_some_and(|front| front.ends_with(&HAS_LARGE_SIZE));
        name + NAME.len() + if is_large { LARGE_SIZE } else { 0 }
    });
    let length = part.len().saturating_sub(start);
    gap.range.end - length / block * block..gap.range.end
}

#[cfg(test)]
mod tests {
    use super::*;

    const PICTURE: [u8; 32] = [0xA7; 32];

    /// Two tones between pictures, a 25th of a second each.
    fn recording(channels: usize, bytes: impl Fn(i16) -> [u8; 2]) -> (Vec<u8>, Vec<Gap>) {
        const RATE: usize = 48_000;
        const PART: usize = RATE / 25;
        let mut data = vec![0; 4];
        data.extend_from_slice(b"mdat");
        let mut gaps = Vec::new();
        for pictures in 0..10 {
            let start = if pictures == 0 { 0 } else { data.len() };
            for time in pictures * PART..(pictures + 1) * PART {
                for channel in 0..channels {
                    let phase = time as f64 / (20.0 + channel as f64 * 9.0);
                    data.extend(bytes((phase.sin() * 9000.0) as i16));
                }
            }
            gaps.push(Gap {
                range: start..data.len(),
                pictures,
            });
            data.extend(PICTURE);
        }
        (data, gaps)
    }

    #[test]
    fn layout_and_rate_follow_from_the_samples() {
        for (channels, is_big_endian) in [(1, false), (2, false), (2, true)] {
            let order = if is_big_endian {
                i16::to_be_bytes
            } else {
                i16::to_le_bytes
            };
            let (data, gaps) = recording(channels, order);
            let (sound, timing) = find(&data, &gaps, 10, Some(25.0)).unwrap();
            assert_eq!((sound.rate, usize::from(sound.channels)), (48_000, channels));
            assert_eq!(
                sound.entry,
                SoundEntry::Pcm {
                    bytes: 2,
                    is_big_endian
                }
            );
            assert_eq!((timing.frame_time.seconds(1), timing.times), (0.04, None));
            assert_eq!(sound.samples[0].range.start, 8);
            assert_eq!(sound.samples.iter().map(|sample| sample.duration).sum::<u32>(), 19_200);
        }
    }

    #[test]
    fn samples_of_one_byte_are_told_apart() {
        const RATE: usize = 8000;
        let sample = |time: usize| (time as f64 / 9.0).sin() * (time as f64 / 700.0).sin().powi(4) * 0.05;
        let nearest = |layout: Layout, value: f64| {
            let away = |code: &u8| (layout.value(&[*code]) - value).abs();
            (0..=u8::MAX).min_by(|a, b| away(a).total_cmp(&away(b))).unwrap()
        };
        for (coding, loudest) in [
            (Coding::Unsigned, 127.0),
            (Coding::MuLaw, 32_124.0),
            (Coding::ALaw, 32_256.0),
        ] {
            let layout = Layout::new(1, coding);
            let data: Vec<_> = (0..RATE * 4)
                .map(|time| nearest(layout, sample(time) * loudest))
                .collect();
            let gaps = data.chunks(RATE / 5).enumerate();
            let gaps: Vec<_> = gaps
                .map(|(index, part)| Gap {
                    range: index * (RATE / 5)..index * (RATE / 5) + part.len(),
                    pictures: index * 5,
                })
                .collect();
            let (sound, _) = find(&data, &gaps, 100, Some(25.0)).unwrap();
            assert_eq!(
                (sound.entry, sound.rate, sound.channels),
                (layout.entry(), 8000, 1),
                "{coding:?}"
            );
        }
    }

    #[test]
    fn noise_is_no_sound() {
        let mut state = 1_u32;
        let (mut data, gaps) = recording(2, i16::to_le_bytes);
        for byte in &mut data {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *byte = (state >> 24) as u8;
        }
        assert!(find(&data, &gaps, 10, None).is_none());
    }
}
