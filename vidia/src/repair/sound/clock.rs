//! The rate of the pictures from the length of the sound, and the rate of the sound from what is a usual rate of pictures.

use super::Gap;
use crate::{media::TimeBase, repair::reference::frame_time};

/// Of pictures in a second, more common ones in front.
const USUAL: [&[f64]; 3] = [
    &[25.0, 30.0, 30_000.0 / 1001.0, 24.0, 24_000.0 / 1001.0],
    &[50.0, 60.0, 60_000.0 / 1001.0, 15.0, 15_000.0 / 1001.0],
    &[12.5, 12.0, 10.0, 20.0, 8.0, 6.0, 5.0, 48.0, 100.0, 120.0, 240.0],
];
/// Of coded sound in a second.
const USUAL_BITS: [f64; 13] = [
    32e3, 48e3, 56e3, 64e3, 80e3, 96e3, 112e3, 128e3, 160e3, 192e3, 224e3, 256e3, 320e3,
];
const PLAUSIBLE: std::ops::RangeInclusive<f64> = 1.0..=1000.0;
/// A rate that the file tells is right when the sound is as long as this.
const TOLERANCE: f64 = 0.002;
const DEFAULT: f64 = 25.0;

/// A place where the file goes from pictures to sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Knot {
    /// In front of it.
    pictures: usize,
    /// Of the sound, for each channel, up to here.
    samples: u64,
}

/// How pictures and sound advance through the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Clock {
    knots: Vec<Knot>,
    all: Knot,
    /// Between two places, what most of them have at most.
    step: Knot,
}

impl Clock {
    /// From the gap of every piece of sound and the times at which it begins and ends, and the number of all pictures.
    pub(super) fn new(pieces: impl Iterator<Item = (usize, u64, u64)>, gaps: &[Gap], pictures: usize) -> Self {
        let mut knots: Vec<Knot> = Vec::new();
        let mut all = Knot { pictures, samples: 0 };
        for (gap, start, end) in pieces {
            let pictures = gaps.get(gap).map_or(0, |gap| gap.pictures);
            all.samples = end;
            if knots.last().is_none_or(|last| last.pictures != pictures) {
                knots.push(Knot {
                    pictures,
                    samples: start,
                });
            }
        }
        let steps = knots.iter().zip(knots.iter().skip(1));
        let steps = steps.map(|(before, after)| {
            let samples = after.samples.saturating_sub(before.samples);
            (after.pictures - before.pictures, samples)
        });
        let (pictures, samples): (Vec<_>, Vec<_>) = steps.unzip();
        let step = Knot {
            pictures: usual_most(pictures),
            samples: usual_most(samples),
        };
        Self { knots, all, step }
    }

    /// Whether pictures and sound take turns, so that a cut file has as much of one as of the other.
    const fn is_comparable(&self) -> bool {
        self.knots.len() > 1
    }

    /// Part of the whole length by which pictures or sound may be ahead.
    fn slack(&self) -> f64 {
        const STEPS: f64 = 1.25;
        let part = |step: f64, whole: f64| step * STEPS / whole.max(1.0);
        let pictures = part(self.step.pictures as f64, self.all.pictures as f64);
        pictures.max(part(self.step.samples as f64, self.all.samples as f64))
    }

    /// Of the sound during one picture: by all of the file, and by what most of its parts have, as one of the two may be far
    /// ahead at the start or at a cut.
    fn samples_per_picture(&self) -> [Option<f64>; 2] {
        const LEAST_KNOTS: usize = 8;
        let ratio =
            |samples: u64, pictures: usize| (samples > 0 && pictures > 0).then(|| samples as f64 / pictures as f64);
        let whole = ratio(self.all.samples, self.all.pictures);
        let half = self.knots.len() / 2;
        let parts = self.knots.iter().zip(self.knots.iter().skip(half));
        let parts = parts.filter_map(|(start, end)| {
            let samples = end.samples.saturating_sub(start.samples);
            ratio(samples, end.pictures - start.pictures)
        });
        let mut parts: Vec<_> = parts.collect();
        parts.sort_by(f64::total_cmp);
        let usual = parts.get(parts.len() / 2).copied();
        [whole, usual.filter(|_| self.knots.len() >= LEAST_KNOTS)]
    }

    /// Whether the pictures come evenly: how far they are ahead changes no more than from one place to the next.
    fn is_steady(&self, samples_per_picture: f64) -> bool {
        const STEPS: f64 = 1.2;
        const MOST_ODD: usize = 10;
        let ahead = |knot: &Knot| knot.samples as f64 - knot.pictures as f64 * samples_per_picture;
        let mut all: Vec<_> = self.knots.iter().map(ahead).collect();
        all.sort_by(f64::total_cmp);
        let Some(&usual) = all.get(all.len() / 2) else {
            return true;
        };
        let most = STEPS * (self.step.samples as f64).max(self.step.pictures as f64 * samples_per_picture);
        // the first and the last place often have more
        let odd = all.iter().filter(|&&ahead| (ahead - usual).abs() > most).count();
        odd <= 2 + all.len() / MOST_ODD
    }

    /// Times at which so many pictures follow each other, in samples of the sound, where they do not come evenly.
    fn times(&self, count: usize, rate: u32, samples_per_picture: f64) -> Vec<i64> {
        /// Parts of a second. Knots nearer to each other would make the pictures as uneven as the order of the file is.
        const LEAST: u64 = 2;
        const LARGE_STEP: u64 = 2;
        let first_steps = self.knots.first().zip(self.knots.get(1));
        let is_ahead = first_steps.is_some_and(|(first, second)| {
            second.samples.saturating_sub(first.samples) > self.step.samples * LARGE_STEP
        });
        let mut knots: Vec<Knot> = Vec::new();
        for &knot in self.knots.iter().skip(usize::from(is_ahead)) {
            let last = knots.last();
            if last.is_none_or(|last| {
                knot.samples >= last.samples + u64::from(rate) / LEAST && knot.pictures > last.pictures
            }) {
                knots.push(knot);
            }
        }
        let first = knots.first().copied().unwrap_or(Knot {
            pictures: 0,
            samples: 0,
        });
        // the first picture is shown when the sound begins
        let ahead = first.samples as f64 - first.pictures as f64 * samples_per_picture;
        let mut parts = knots.iter().zip(knots.iter().skip(1)).peekable();
        let mut last = -1;
        let times = (0..count).map(|picture| {
            while parts.next_if(|(_, end)| end.pictures <= picture).is_some() {}
            let inside = parts.peek().filter(|(start, _)| start.pictures <= picture);
            let (from, slope) = inside.map_or_else(
                || {
                    let is_before = picture < first.pictures;
                    let near = knots.last().filter(|_| !is_before).copied().unwrap_or(first);
                    (near, samples_per_picture)
                },
                |(start, end)| {
                    let step = (end.samples - start.samples) as f64 / (end.pictures - start.pictures) as f64;
                    (**start, step)
                },
            );
            let place = picture as f64 - from.pictures as f64;
            let time = from.samples as f64 + place * slope - ahead;
            last = (time.round() as i64).max(last + 1);
            last
        });
        times.collect()
    }
}

/// Nine of ten values are not larger.
fn usual_most<T: Ord + Copy + Default>(mut values: Vec<T>) -> T {
    values.sort_unstable();
    values.get(values.len() * 9 / 10).copied().unwrap_or_default()
}

/// How far two rates are apart, as a part of them.
fn distance(first: f64, second: f64) -> f64 {
    (first / second).ln().abs()
}

/// The nearest usual rate of pictures: how rare it is, the rate, and how far away.
fn nearest(pictures: f64, tolerance: f64, known: Option<f64>) -> Option<(usize, f64, f64)> {
    if let Some(known) = known {
        return Some((0, known, distance(pictures, known)));
    }
    let of_rank = |(rank, rates): (usize, &&[f64])| {
        let rates = rates.iter().map(|&rate| (rank, rate, distance(pictures, rate)));
        rates.min_by(|a, b| a.2.total_cmp(&b.2))
    };
    let all: Vec<_> = USUAL.iter().enumerate().filter_map(of_rank).collect();
    let near = all.iter().find(|(.., distance)| *distance <= tolerance);
    near.or_else(|| all.iter().min_by(|a, b| a.2.total_cmp(&b.2))).copied()
}

/// The rate of the sound with the times of the pictures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Timing {
    pub(super) rate: u32,
    pub(super) frame_time: TimeBase,
    /// In samples of the sound, where the pictures do not come evenly.
    pub(super) times: Option<Vec<i64>>,
}

#[cfg(feature = "avi")]
impl Timing {
    /// Whether what the video says about its rate contradicts the length of the sound.
    pub(super) fn is_far_from(&self, measured: &Self) -> bool {
        const FAR: f64 = 0.1;
        distance(self.frame_time.seconds(1), measured.frame_time.seconds(1)) > FAR
    }
}

/// A rate of the sound and what it means for the pictures.
#[derive(Debug, Clone, Copy)]
struct Candidate {
    rate: u32,
    samples_per_picture: f64,
    /// In a second.
    pictures: f64,
    usual: f64,
    is_usual: bool,
    is_steady: bool,
    /// Lower is better.
    order: (f64, usize, f64),
}

const UNSURE: f64 = 0.05;
/// Samples in a second of most sound.
const CD: u32 = 44_100;
const VIDEO: u32 = 48_000;

fn candidates(rates: &[u32], clock: &Clock, known: Option<f64>, bits: Option<f64>) -> Vec<Candidate> {
    let tolerance = if clock.is_comparable() {
        clock.slack().max(TOLERANCE)
    } else {
        UNSURE
    };
    let distance_of_bits = |rate: u32| {
        let bits = bits.map_or(0.0, |bits| bits * f64::from(rate));
        let usual = USUAL_BITS.iter().map(|&usual| distance(bits, usual));
        usual.min_by(f64::total_cmp).map_or(UNSURE, |found| found.min(UNSURE))
    };
    // the shorter the file, the less its pictures tell, and the more counts what most files have
    let rareness = |rate: u32| if rate == CD || rate == VIDEO { 0.0 } else { tolerance };
    let mut found = Vec::new();
    for samples_per_picture in clock.samples_per_picture().into_iter().flatten() {
        let is_steady = clock.is_steady(samples_per_picture);
        found.extend(rates.iter().filter_map(|&rate| {
            let pictures = f64::from(rate) / samples_per_picture;
            let (rank, usual, distance) =
                nearest(pictures, tolerance, known).filter(|_| PLAUSIBLE.contains(&pictures))?;
            let is_usual = distance <= tolerance;
            Some(Candidate {
                rate,
                samples_per_picture,
                pictures,
                usual,
                is_usual,
                is_steady,
                order: if is_steady || known.is_some() {
                    (
                        if is_usual { 0.0 } else { distance },
                        rank,
                        distance + distance_of_bits(rate) + rareness(rate),
                    )
                } else {
                    (distance_of_bits(rate) + rareness(rate), 0, 0.0)
                },
            })
        }));
    }
    found
}

/// `bits` is the size of the coded sound of one channel sample.
pub(super) fn choose(rates: &[u32], clock: &Clock, known: Option<f64>, bits: Option<f64>) -> Timing {
    let of_known = known.map(|known| {
        // some encoders count fields
        let known = [known, known / 2.0].map(|known| candidates(rates, clock, Some(known), bits));
        known
            .concat()
            .into_iter()
            .filter(|found| found.is_usual)
            .collect::<Vec<_>>()
    });
    let found = match of_known {
        Some(found) if !found.is_empty() => found,
        _ => candidates(rates, clock, None, bits),
    };
    let best = found.into_iter().min_by(|a, b| {
        let order = a.order.0.total_cmp(&b.order.0).then(a.order.1.cmp(&b.order.1));
        order.then(a.order.2.total_cmp(&b.order.2))
    });
    let Some(best) = best else {
        return Timing {
            rate: rates.first().copied().unwrap_or(CD),
            frame_time: frame_time(known.unwrap_or(DEFAULT)),
            times: None,
        };
    };
    // pictures and sound have to stay in step more than the rate has to be a usual one
    let right = if best.is_usual && distance(best.pictures, best.usual) <= UNSURE {
        best.usual
    } else if clock.is_comparable() {
        best.pictures
    } else {
        known.unwrap_or(DEFAULT)
    };
    let times = || clock.times(clock.all.pictures, best.rate, best.samples_per_picture);
    Timing {
        rate: best.rate,
        frame_time: frame_time(right),
        times: (clock.is_comparable() && !best.is_steady).then(times),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pictures and sound in small steps.
    fn clock(pictures: usize, samples: u64) -> Clock {
        const STEPS: usize = 100;
        let gaps: Vec<_> = (0..=STEPS)
            .map(|step| Gap {
                range: 0..1,
                pictures: step * pictures / STEPS,
            })
            .collect();
        let time = |step: usize| step.min(STEPS) as u64 * samples / STEPS as u64;
        let pieces = (0..=STEPS).map(|step| (step, time(step), time(step + 1)));
        Clock::new(pieces, &gaps, pictures)
    }

    #[test]
    fn a_usual_rate_of_pictures_tells_that_of_the_sound() {
        let both = [44_100, 48_000];
        let timing = |clock: Clock, known| {
            let timing = choose(&both, &clock, known, None);
            assert_eq!(timing.times, None);
            (timing.rate, timing.frame_time)
        };
        assert_eq!(timing(clock(500, 960_500), None), (48_000, TimeBase::new(1000, 25_000)));
        assert_eq!(timing(clock(600, 881_000), None), (44_100, TimeBase::new(1000, 30_000)));
        // the rate that the video tells comes first
        assert_eq!(timing(clock(550, 960_000), Some(27.5)).0, 48_000);
        // pictures of a phone in the dark
        let slow = choose(&[44_100], &clock(5420, 8_820_000), None, None);
        assert_eq!(slow.frame_time, TimeBase::new(1000, 27_100));
    }

    #[test]
    fn bits_tell_the_rate_of_sound_with_uneven_pictures() {
        let gaps: Vec<_> = (0..400_usize)
            .map(|step| Gap {
                range: 0..1,
                pictures: step.min(200) + step.saturating_sub(200) * 2,
            })
            .collect();
        let pieces = (0..400).map(|step| (step as usize, step * 1024, (step + 1) * 1024));
        let clock = Clock::new(pieces, &gaps, 598);
        assert!(!clock.is_steady(clock.samples_per_picture()[0].unwrap()));
        let timing = choose(&[44_100, 48_000], &clock, None, Some(128_000.0 / 48_000.0));
        assert_eq!(timing.rate, 48_000);
        let times = timing.times.unwrap();
        assert_eq!(times.len(), 598);
        assert!((times[100] - 102_400).abs() < 6000, "{}", times[100]);
        assert!((times[500] - 358_400).abs() < 6000, "{}", times[500]);
    }
}
