//! From the light of high dynamic range to the signal for a usual screen.

use super::Scale;
use crate::decoders::common::media::{ColorInfo, Matrix};

/// White of usual video next to high dynamic range in candelas per square metre, ITU-R BT.2408 section 2.2.
pub(super) const USUAL_WHITE: f64 = 203.0;
/// Where nothing is told about the light of a film.
pub(super) const USUAL_PEAK: f64 = 1000.0;
/// Of screens for usual video, ITU-R BT.1886.
pub(super) const SCREEN_GAMMA: f64 = 2.4;

/// The curve of SMPTE ST 2084, also in ITU-R BT.2100 table 4.
pub(super) mod pq {
    const M1: f64 = 2610.0 / 16384.0;
    const M2: f64 = 2523.0 / 4096.0 * 128.0;
    const C1: f64 = 3424.0 / 4096.0;
    const C2: f64 = 2413.0 / 4096.0 * 32.0;
    const C3: f64 = 2392.0 / 4096.0 * 32.0;
    pub(super) const BRIGHTEST: f64 = 10_000.0;

    /// Candelas per square metre.
    pub(in crate::decoders::common::colors) fn light(signal: f64) -> f64 {
        let root = signal.clamp(0.0, 1.0).powf(1.0 / M2);
        ((root - C1).max(0.0) / (C2 - C3 * root)).powf(1.0 / M1) * BRIGHTEST
    }

    pub(in crate::decoders::common::colors) fn signal(light: f64) -> f64 {
        let part = (light / BRIGHTEST).clamp(0.0, 1.0).powf(M1);
        ((C1 + C2 * part) / (1.0 + C3 * part)).powf(M2)
    }
}

/// Light of a scene for a signal of Hybrid Log-Gamma, ITU-R BT.2100 table 5.
fn hlg_scene(signal: f64) -> f64 {
    const A: f64 = 0.178_832_77;
    const B: f64 = 1.0 - 4.0 * A;
    const C: f64 = 0.559_910_73;
    if signal <= 0.5 {
        signal * signal / 3.0
    } else {
        (((signal - C) / A).exp() + B) / 12.0
    }
}

/// From light of a scene to that of a screen with up to 1000 candelas, as parts of the brightest light of PQ.
fn shine([red, green, blue]: &mut Colors) {
    const GAMMA_LESS_ONE: f32 = 0.2;
    let scale = Scale::new(Matrix::Bt2020, false, 8);
    for ((red, green), blue) in red.iter_mut().zip(green).zip(blue) {
        let luminance = scale.brightness_of([*red, *green, *blue]);
        let factor = (USUAL_PEAK / pq::BRIGHTEST) as f32 * luminance.powf(GAMMA_LESS_ONE);
        for part in [red, green, blue] {
            *part *= factor;
        }
    }
}

/// How bright light becomes on a darker screen, ITU-R BT.2390 section 5.4.1. The dark and middle part stays as it is.
#[derive(Debug, Clone, Copy)]
struct Compression {
    /// Both on the curve of PQ, the target as a part of the source.
    source: f64,
    target: f64,
}

impl Compression {
    fn new(source: f64, target: f64) -> Self {
        let source = pq::signal(source);
        Self {
            source,
            target: pq::signal(target) / source,
        }
    }

    fn apply(self, light: f64) -> f64 {
        let signal = (pq::signal(light) / self.source).min(1.0);
        let knee = 1.5 * self.target - 0.5;
        if signal <= knee || self.target >= 1.0 {
            return light;
        }
        let t = (signal - knee) / (1.0 - knee);
        let (square, cube) = (t * t, t * t * t);
        let bent = (2.0 * cube - 3.0 * square + 1.0) * knee
            + (cube - 2.0 * square + t) * (1.0 - knee)
            + (3.0 * square - 2.0 * cube) * self.target;
        pq::light(bent * self.source)
    }
}

/// From light of these primaries by their number in ITU-T H.273 to that of BT.709.
const fn to_bt709(primaries: u8) -> [[f64; 3]; 3] {
    const BT709: u8 = 1;
    const DISPLAY_P3: u8 = 12;
    match primaries {
        BT709 => [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        DISPLAY_P3 => [
            [1.2249, -0.2249, 0.0],
            [-0.0420, 1.0420, 0.0],
            [-0.0196, -0.0786, 1.0982],
        ],
        // ITU-R BT.2087, high dynamic range has them where nothing is told
        _ => [
            [1.6605, -0.5877, -0.0728],
            [-0.1246, 1.1330, -0.0084],
            [-0.0182, -0.1006, 1.1188],
        ],
    }
}

/// Steps of the tables, more than samples of 10 bits have.
const TABLE_STEPS: usize = 4096;

/// A function of numbers from 0 to 1.
#[derive(Debug, Clone)]
struct Table(Vec<f32>);

impl Table {
    fn new(function: impl Fn(f64) -> f64) -> Self {
        let values = (0..=TABLE_STEPS).map(|step| function(step as f64 / TABLE_STEPS as f64) as f32);
        Self(values.collect())
    }

    #[inline]
    fn at(&self, place: f32) -> f32 {
        /// Next to it the last bit of a number is one step, which is far faster than turning numbers into whole ones.
        const HALF_STEPS: f32 = (TABLE_STEPS / 2) as f32;
        let place = place.clamp(0.0, 1.0) + HALF_STEPS;
        self.0[((place.to_bits() - HALF_STEPS.to_bits()) as usize).min(TABLE_STEPS)]
    }

    fn apply(&self, places: &mut [f32]) {
        for place in places {
            *place = self.at(*place);
        }
    }
}

/// Signals of high dynamic range for a usual screen.
#[derive(Debug, Clone)]
pub(super) struct Dimming {
    is_hlg: bool,
    /// As parts of the brightest light of PQ, for HLG before the screen makes it brighter or darker.
    light: Table,
    /// What light is multiplied with to be a part of the usual white, by the root of the brightest of the colours. All
    /// get the same factor, or they would change.
    factor: Table,
    primaries: [[f32; 3]; 3],
    /// For the root of light, as the curve is too steep at black.
    signal: Table,
}

impl Dimming {
    pub(super) fn new(from: ColorInfo, peak: f64) -> Self {
        const HLG: u8 = 18;
        let is_hlg = from.transfer == HLG;
        let compression = Compression::new(peak, USUAL_WHITE);
        Self {
            is_hlg,
            light: Table::new(|signal| {
                if is_hlg {
                    hlg_scene(signal)
                } else {
                    pq::light(signal) / pq::BRIGHTEST
                }
            }),
            factor: Table::new(|root| {
                let light = (root * root * pq::BRIGHTEST).max(f64::MIN_POSITIVE);
                compression.apply(light) / light * pq::BRIGHTEST / USUAL_WHITE
            }),
            primaries: to_bt709(from.primaries).map(|row| row.map(|share| share as f32)),
            signal: Table::new(|root| (root * root).powf(1.0 / SCREEN_GAMMA)),
        }
    }

    /// In steps over the whole line, which the compiler turns into vectors.
    pub(super) fn apply(&self, colors: &mut Colors) {
        for color in colors.iter_mut() {
            self.light.apply(color);
        }
        if self.is_hlg {
            shine(colors);
        }
        let [red, green, blue] = colors;
        let light = red.iter().zip(&*green).zip(&*blue);
        let mut factors: Vec<f32> = light
            .map(|((red, green), blue)| red.max(*green).max(*blue).sqrt())
            .collect();
        self.factor.apply(&mut factors);
        let [to_red, to_green, to_blue] = self.primaries;
        for (((red, green), blue), factor) in red.iter_mut().zip(green).zip(blue).zip(factors) {
            let light = [*red * factor, *green * factor, *blue * factor];
            let root = |shares: [f32; 3]| {
                let part = shares[0] * light[0] + shares[1] * light[1] + shares[2] * light[2];
                part.max(0.0).sqrt()
            };
            (*red, *green, *blue) = (root(to_red), root(to_green), root(to_blue));
        }
        for color in colors {
            self.signal.apply(color);
        }
    }
}

/// Red, green and blue of a line.
pub(super) type Colors = [Vec<f32>; 3];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curves_have_the_values_of_the_standards() {
        assert!((pq::signal(100.0) - 0.508).abs() < 0.001);
        assert!((pq::signal(1000.0) - 0.7518).abs() < 0.0005);
        assert!((pq::light(pq::signal(203.0)) - 203.0).abs() < 1e-6);
        // ITU-R BT.2408 table 1: 75 percent of the signal are 203 candelas
        for (signal, light) in [(0.75, 203.0), (1.0, 1000.0)] {
            let mut colors = [(); 3].map(|()| vec![hlg_scene(signal) as f32]);
            shine(&mut colors);
            let screen = f64::from(colors[0][0]) * pq::BRIGHTEST;
            assert!((screen - light).abs() < 1.0, "{screen} for {light}");
        }
    }
}
