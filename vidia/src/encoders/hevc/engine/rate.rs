//! Keeps the size of the stream at a bit rate. The look ahead tells how many bits the pictures that wait will take with any quantiser, and the
//! quantiser is the one with which they, and as many more like them, use up what is left of the budget.

use std::collections::HashMap;

use crate::encoders::{
    common::{Budget, BufferLevel, FrameDuration},
    hevc::engine::headers::SliceKind,
};

const HIGHEST_QP: f64 = 51.0;
/// Pictures behind those that wait, which are taken to be like these.
const HORIZON: f64 = 20.0;
/// Bits that double with this many steps of the quantiser, for the first guess.
const QP_PER_DOUBLING: f64 = 6.0;
const ROUNDS: usize = 4;
/// Good enough, in steps of the quantiser.
const TOLERANCE: f64 = 0.1;
/// How much of what the pictures before tell about the predictions is kept with every picture.
const MEMORY: f64 = 0.9;
/// Pictures of average size that the first guess of a correction counts as much as.
const TRUST: f64 = 2.0;

/// How far the predictions for each kind of pictures are off, as found with a few clips.
const FACTORS: [f64; 3] = [0.5, 0.9, 1.0];
/// How much smaller than with the present quantiser pictures are made at once to pay back a debt.
const MOST_AT_ONCE: f64 = 16.0;

/// Bits of a picture as predicted before any correction.
pub type Forecast = (SliceKind, f64);

/// How far the predictions for one kind of pictures are off.
struct Correction {
    predicted: f64,
    actual: f64,
}

impl Correction {
    fn factor(&self) -> f64 {
        self.actual / self.predicted
    }
}

pub struct Rate {
    /// Bits for each picture.
    share: f64,
    /// Bits used beyond the budget so far.
    debt: f64,
    pub qp: f64,
    finest_qp: f64,
    corrections: [Correction; 3],
    expected: HashMap<usize, Forecast>,
    /// Bits of all key pictures but the first one.
    later_keys: f64,
    /// Number of pictures so far.
    pictures: f64,
    buffer: Option<BufferLevel>,
}

const fn index_of(kind: SliceKind) -> usize {
    match kind {
        SliceKind::Idr => 0,
        SliceKind::P => 1,
        SliceKind::B => 2,
    }
}

impl Rate {
    /// `buffer` is that of a player for which every picture has to be there in time.
    pub fn new(budget: Budget, picture_duration: FrameDuration, buffer: Option<BufferLevel>) -> Self {
        let share = f64::from(budget.bits_per_second) * f64::from(picture_duration.numerator)
            / f64::from(picture_duration.denominator);
        Self {
            share,
            debt: 0.0,
            qp: budget.first_qp,
            finest_qp: budget.finest_qp,
            corrections: FACTORS.map(|factor| Correction {
                predicted: TRUST * share,
                actual: TRUST * share * factor,
            }),
            expected: HashMap::new(),
            later_keys: 0.0,
            pictures: 0.0,
            buffer,
        }
    }

    /// Bits that key pictures behind the first one took so far, for each picture.
    fn key_share(&self) -> f64 {
        self.later_keys / self.pictures.max(HORIZON)
    }

    fn corrected(&self, (kind, bits): Forecast) -> f64 {
        bits * self.corrections[index_of(kind)].factor()
    }

    /// Finds the quantiser for the next pictures. `forecast` gives those of all pictures that wait with some quantiser; none follow at the end.
    pub fn choose(&mut self, is_end: bool, mut forecast: impl FnMut(f64) -> Vec<Forecast>) {
        for _ in 0..ROUNDS {
            let forecasts = forecast(self.qp);
            let mut wanted: f64 = forecasts.iter().map(|&forecast| self.corrected(forecast)).sum();
            let mut budget = forecasts.len() as f64 * self.share - self.debt;
            if !is_end {
                let predicted = forecasts.iter().filter(|(kind, _)| *kind != SliceKind::Idr);
                let (sum, count) = predicted.fold((0.0, 0.0), |(sum, count), &forecast| {
                    (sum + self.corrected(forecast), count + 1.0)
                });
                if count > 0.0 {
                    wanted += HORIZON * (sum / count + self.key_share());
                    budget += HORIZON * self.share;
                }
            }
            // a debt that cannot be paid back at once is paid back as fast as is sensible
            let budget = budget.max(wanted / MOST_AT_ONCE);
            let step = (wanted / budget).log2() * QP_PER_DOUBLING;
            self.qp = (self.qp + step).clamp(self.finest_qp, HIGHEST_QP);
            if step.abs() < TOLERANCE {
                break;
            }
        }
    }

    /// Notes what a picture should take with the quantiser that was found.
    pub fn expect(&mut self, display: usize, forecast: Forecast) {
        self.expected.insert(display, forecast);
    }

    /// Steps by which to coarsen pictures of these sizes in bytes, the finest of them coded with `qp`, when one would come too late to the player.
    /// `None` when all are in time or nothing is coarser.
    pub fn steps_to_fit(&self, qp: i32, sizes: &[usize]) -> Option<i32> {
        let qp = f64::from(qp);
        let coarser = self.buffer.as_ref()?.coarser(qp, sizes)?;
        Some((coarser - qp).ceil() as i32)
    }

    /// A picture is coded with a coarser quantiser than it was expected to.
    pub fn coarsen(&mut self, display: usize, steps: i32) {
        if let Some((_, bits)) = self.expected.get_mut(&display) {
            *bits *= (-f64::from(steps) / QP_PER_DOUBLING).exp2();
        }
    }

    /// Takes in the sizes in bytes of pictures that go to the player, in the order of decoding.
    pub fn send(&mut self, sizes: &[usize]) {
        if let Some(buffer) = &mut self.buffer {
            buffer.take(sizes);
        }
    }

    /// Takes in the size of a picture.
    pub fn learn(&mut self, display: usize, bits: f64) {
        self.debt += bits - self.share;
        if let Some((kind, predicted)) = self.expected.remove(&display) {
            if kind == SliceKind::Idr && self.pictures > 0.0 {
                self.later_keys += bits;
            }
            self.pictures += 1.0;
            let correction = &mut self.corrections[index_of(kind)];
            correction.predicted = correction.predicted * MEMORY + predicted;
            correction.actual = correction.actual * MEMORY + bits;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoders::common::{DecoderBuffer, EncoderConfig};

    const RATE: u32 = 250_000;
    const SHARE: f64 = 10_000.0;
    const PICTURES: usize = 240;
    const WAITING: usize = 24;

    /// A key picture and P pictures whose sizes double with every six steps of the quantiser; `error` is how wrong the forecast is.
    fn total(size: impl Fn(usize) -> f64, error: f64) -> f64 {
        let mut rate = Rate::new(
            Budget {
                bits_per_second: RATE,
                first_qp: 30.0,
                finest_qp: 0.0,
            },
            FrameDuration::new(1, 25),
            None,
        );
        let kind = |index: usize| if index == 0 { SliceKind::Idr } else { SliceKind::P };
        let bits = |index: usize, qp: f64| size(index) * (-qp / QP_PER_DOUBLING).exp2();
        let mut sum = 0.0;
        for index in 0..PICTURES {
            let end = (index + WAITING).min(PICTURES);
            rate.choose(end == PICTURES, |qp| {
                (index..end)
                    .map(|index| (kind(index), bits(index, qp) * error))
                    .collect()
            });
            rate.expect(index, (kind(index), bits(index, rate.qp) * error));
            rate.learn(index, bits(index, rate.qp));
            sum += bits(index, rate.qp);
        }
        sum / (PICTURES as f64 * SHARE)
    }

    #[test]
    fn a_picture_that_comes_too_late_is_made_coarser() {
        const DISPLAY: usize = 3;
        let mut config = EncoderConfig::new(64, 48, 25);
        // holds two pictures of average size
        config.decoder_buffer = Some(DecoderBuffer {
            bits: 2 * SHARE as u32,
            bits_per_second: RATE,
        });
        let budget = Budget {
            bits_per_second: RATE,
            first_qp: 30.0,
            finest_qp: 0.0,
        };
        let mut rate = Rate::new(budget, config.frame_duration, BufferLevel::of(&config));
        assert_eq!(rate.steps_to_fit(20, &[2500]), None);
        assert_eq!(rate.steps_to_fit(20, &[5000]), Some(6));
        assert_eq!(rate.steps_to_fit(51, &[5000]), None);
        rate.send(&[2500]);
        assert_eq!(rate.steps_to_fit(20, &[2500]), Some(6));
        rate.expect(DISPLAY, (SliceKind::P, 100.0));
        rate.coarsen(DISPLAY, 12);
        assert!((rate.expected[&DISPLAY].1 - 25.0).abs() < 1e-9);
    }

    #[test]
    fn the_budget_is_used_up_whatever_the_forecasts_say() {
        for error in [0.3, 1.0, 4.0] {
            let even = total(|index| if index == 0 { 5e6 } else { 1e6 }, error);
            assert!((even - 1.0).abs() < 0.03, "{even}");
            // a scene that is much harder at the end
            let uneven = total(|index| if index < 200 { 2e5 } else { 3e6 }, error);
            assert!((uneven - 1.0).abs() < 0.1, "{uneven}");
        }
    }
}
