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
const RATES: [u32; 9] = [48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 11_025, 8000, 96_000];
const LAYOUTS: [Layout; 4] = [
    Layout::new(2, false),
    Layout::new(2, true),
    Layout::new(3, false),
    Layout::new(3, true),
];
/// Gaps that are looked at to find the layout, and bytes of each.
const TRIALS: usize = 200;
const TRIAL_BYTES: usize = 1 << 14;
const LEAST_GAPS: usize = 4;
/// Largest mean step between samples as a part of their mean size. Random numbers have 1.33.
const SMOOTH: f64 = 0.7;
const NOISE: f64 = 1.2;
/// The next best layout has to be so much worse.
const CLEARLY: f64 = 1.3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Layout {
    bytes: usize,
    is_big_endian: bool,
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
    const fn new(bytes: usize, is_big_endian: bool) -> Self {
        Self { bytes, is_big_endian }
    }

    fn value(self, sample: &[u8]) -> f64 {
        let mut wide = [0; 4];
        let place = if self.is_big_endian { 0 } else { wide.len() - self.bytes };
        if let Some(part) = wide.get_mut(place..place + self.bytes) {
            part.copy_from_slice(sample);
        }
        let value = if self.is_big_endian {
            i32::from_be_bytes(wide)
        } else {
            i32::from_le_bytes(wide)
        };
        f64::from(value)
    }

    fn steps(self, data: &[u8]) -> Steps {
        let samples = data.chunks_exact(self.bytes).map(|sample| self.value(sample));
        let (mut last, mut before) = (0.0, 0.0);
        let mut steps = Steps::default();
        for (index, value) in samples.enumerate() {
            steps.size += f64::abs(value);
            let step = f64::abs(value - last);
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
    let timing = choose(&RATES, &Clock::new(pieces.into_iter(), gaps, pictures), known, None);
    let rate = timing.rate;
    let sound = BareSound {
        kind: TrackKind::Audio {
            codec: AudioCodec::Other,
            sample_rate: rate,
            channels,
        },
        entry: SoundEntry::Pcm {
            bytes: layout.bytes as u16,
            is_big_endian: layout.is_big_endian,
        },
        rate,
        channels,
        samples,
        delay: 0,
    };
    Some((sound, timing)).filter(|(sound, _)| sound.samples.len() >= LEAST_GAPS)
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
    let &[(layout, best), (_, second), ..] = steps.as_slice() else {
        return None;
    };
    let is_clear = best.roughness() < SMOOTH && best.roughness() * CLEARLY < second.roughness();
    let channels = if best.is_stereo() { 2 } else { 1 };
    let block = layout.bytes * usize::from(channels);
    let whole = parts.iter().filter(|part| part.len() % block == 0).count();
    (is_clear && whole * 10 >= parts.len() * 9).then_some((layout, channels))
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
