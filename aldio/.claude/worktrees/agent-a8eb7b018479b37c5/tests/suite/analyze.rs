//! Made up signals whose loudness and peaks are known. The cases with a number are those of EBU Tech 3341 and 3342.

use std::{f32::consts::TAU, time::Duration};

use aldio::{
    Block,
    analyze::{Analysis, AnalyzeOptions, Analyzer, analyze},
    samples::{AudioSpec, Channels, SampleFormat},
};

use crate::samples::samples;

const RATE: u32 = 48_000;
/// 5.0, whose surround channels are at the sides.
const FIVE_CHANNELS: u32 = 0x607;

fn measure_as(channels: Channels, format: SampleFormat, rate: u32, samples: &[f32]) -> Analysis {
    let spec = AudioSpec {
        sample_rate: rate,
        channels,
        format,
    };
    let mut analyzer = Analyzer::new(&AnalyzeOptions::default());
    let count = usize::from(channels.count());
    // The size of the pieces must not matter.
    for (piece, len) in samples.chunks(1777 * count).zip(0..) {
        analyzer.push(&Block {
            samples: piece,
            spec,
            position: len * 1777,
        });
    }
    analyzer.finish()
}

fn measure(samples: &[f32]) -> Analysis {
    measure_as(Channels::MONO, SampleFormat::F32, RATE, samples)
}

fn level(decibels: f32) -> f32 {
    10_f32.powf(decibels / 20.0)
}

/// Tones of 1000 Hz, each with its seconds and its level, equal in both channels.
fn tones(parts: &[(f32, f32)], rate: u32) -> Analysis {
    let mut samples = Vec::new();
    for &(seconds, decibels) in parts {
        let len = (seconds * rate as f32).round() as u32;
        let tone = |index: u32| level(decibels) * (TAU * (index as f32 * 1000.0 / rate as f32).fract()).sin();
        samples.extend((0..len).map(tone).flat_map(|sample| [sample; 2]));
    }
    measure_as(Channels::STEREO, SampleFormat::F32, rate, &samples)
}

#[track_caller]
fn assert_near(found: Option<f32>, expected: f32, tolerance: f32) {
    let found = found.unwrap();
    assert!((found - expected).abs() <= tolerance, "{found} instead of {expected}");
}

#[test]
fn loudness_of_the_ebu() {
    for rate in [32_000, 44_100, RATE, 96_000] {
        for level in [-23.0, -33.0] {
            let loudness = tones(&[(20.0, level)], rate).loudness;
            assert_near(loudness.integrated, level, 0.1);
            assert_near(loudness.max_momentary, level, 0.1);
            assert_near(loudness.max_short_term, level, 0.1);
            assert_near(loudness.replay_gain(), -18.0 - level, 0.1);
        }
    }
    let third = [(10.0, -36.0), (60.0, -23.0), (10.0, -36.0)];
    let fourth = [
        (10.0, -72.0),
        (10.0, -36.0),
        (60.0, -23.0),
        (10.0, -36.0),
        (10.0, -72.0),
    ];
    let fifth = [(20.0, -26.0), (20.1, -20.0), (20.0, -26.0)];
    for parts in [&third[..], &fourth, &fifth] {
        assert_near(tones(parts, RATE).loudness.integrated, -23.0, 0.1);
    }
    let ninth = [(1.34, -20.0), (1.66, -30.0)].repeat(5);
    assert_near(tones(&ninth, RATE).loudness.max_short_term, -23.0, 0.1);
    let twelfth = [(0.18, -20.0), (0.22, -30.0)].repeat(25);
    assert_near(tones(&twelfth, RATE).loudness.max_momentary, -23.0, 0.1);
    for index in 0..20 {
        let start = index as f32;
        let tenth = [(start * 0.15, -200.0), (3.0, -23.0), (1.0, -200.0)];
        assert_near(tones(&tenth, RATE).loudness.max_short_term, -23.0, 0.1);
        let thirteenth = [(start * 0.02, -200.0), (0.4, -23.0), (1.0, -200.0)];
        assert_near(tones(&thirteenth, RATE).loudness.max_momentary, -23.0, 0.1);
    }
}

#[test]
fn channels_have_weights() {
    let levels = [-28.0, -28.0, -24.0, -30.0, -30.0].map(level);
    let tone = |index: u32| (TAU * (index as f32 / 48.0).fract()).sin();
    let frames = (0..20 * RATE).map(tone);
    let samples: Vec<_> = frames.flat_map(|sample| levels.map(|level| level * sample)).collect();
    let five = Channels::with_mask(5, FIVE_CHANNELS);
    let loudness = measure_as(five, SampleFormat::F32, RATE, &samples).loudness;
    assert_near(loudness.integrated, -23.0, 0.1);
}

#[test]
fn range_of_the_ebu() {
    let parts = |levels: &[f32]| levels.iter().map(|&level| (20.0, level)).collect::<Vec<_>>();
    for (levels, expected) in [
        (&[-20.0, -30.0][..], 10.0),
        (&[-20.0, -15.0], 5.0),
        (&[-40.0, -20.0], 20.0),
        (&[-50.0, -35.0, -20.0, -35.0, -50.0], 15.0),
    ] {
        assert_near(tones(&parts(levels), RATE).loudness.range, expected, 1.0);
    }
}

#[test]
fn true_peaks_of_the_ebu() {
    for (divisor, degrees, amplitude, expected) in [
        (4.0, 0.0, 0.5, -6.0),
        (4.0, 45.0, 0.5, -6.0),
        (6.0, 60.0, 0.5, -6.0),
        (8.0, 67.5, 0.5, -6.0),
        (4.0, 45.0, 1.41, 3.0),
    ] {
        let fade = |index: u32| (index.min(48_000 - index) as f32 / 480.0).min(1.0);
        let tone = |index: u32| {
            let turn = (index as f32 / divisor).fract() + degrees / 360.0;
            fade(index) * amplitude * (TAU * turn).sin()
        };
        let samples: Vec<_> = (0..48_000).map(tone).collect();
        let peak = 20.0 * measure(&samples).true_peak.log10();
        assert!(
            (expected - 0.4..=expected + 0.2).contains(&peak),
            "{divisor} {degrees}: {peak}"
        );
    }
}

#[test]
fn clipping_and_silence_have_places() {
    let mut samples = vec![0.0; 2 * 8 * 1000];
    // One channel goes on when the other one stops; two samples are too few.
    samples[2 * 2000..2 * 2010].fill(32767.0 / 32768.0);
    samples[2 * 2010 + 1] = 32767.0 / 32768.0;
    for sample in samples[2 * 2010 + 1..].iter_mut().step_by(2).take(5) {
        *sample = 32767.0 / 32768.0;
    }
    samples[2 * 3000] = -1.0;
    samples[2 * 3001] = -1.0;
    for sample in samples[2 * 3100..].iter_mut().step_by(2).take(3) {
        *sample = -1.0;
    }
    let found = measure_as(Channels::STEREO, SampleFormat::I16, 1000, &samples);
    let time = Duration::from_millis;
    assert_eq!(found.clipping.listed, [time(2000)..time(2015), time(3100)..time(3103)]);
    assert_eq!(found.clipping.total, time(18));
    assert_eq!(found.silence.listed, [time(0)..time(2000), time(3103)..time(8000)]);
    assert_eq!(found.silence.count, 2);
    assert_eq!(found.duration, time(8000));
    assert!(found.sample_peak >= 1.0 && found.true_peak >= found.sample_peak);
}

/// Noise of which only frequencies below `limit` are left.
fn noise(limit: f32) -> Vec<f32> {
    const HALF: i32 = 200;
    let mut state = 1_u32;
    let white: Vec<_> = std::iter::repeat_with(|| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 16) as f32 / 65536.0 - 0.5
    })
    .take(3 * RATE as usize)
    .collect();
    let part = 2.0 * limit / RATE as f32;
    let tap = |place: i32| {
        let window = 0.5 + 0.5 * (TAU * place as f32 / (2 * HALF) as f32).cos();
        let turn = TAU / 2.0 * place as f32;
        window * if place == 0 { part } else { (turn * part).sin() / turn }
    };
    let taps: Vec<_> = (-HALF..=HALF).map(tap).collect();
    let filtered = |window: &[f32]| window.iter().zip(&taps).map(|(sample, tap)| sample * tap).sum::<f32>();
    let round = |sample: f32| (sample * 32768.0).round() / 32768.0;
    white
        .windows(taps.len())
        .map(|window| round(filtered(window)))
        .collect()
}

#[test]
fn the_end_of_the_spectrum_is_found() {
    for limit in [11_000.0, 16_000.0, 19_000.0] {
        let end = measure(&noise(limit)).spectrum_end.unwrap() as f32;
        assert!((end - limit).abs() <= 300.0, "{end} instead of {limit}");
    }
    assert_eq!(measure(&noise(24_000.0)).spectrum_end, None);
    assert_eq!(tones(&[(5.0, -10.0)], RATE).spectrum_end, None);
}

#[test]
fn odd_sound_does_no_harm() {
    assert_eq!(measure(&[]).loudness, measure(&vec![0.0; 4 * RATE as usize]).loudness);
    let odd = [f32::NAN, f32::INFINITY, f32::MAX, f32::MIN, -0.0, 1e-40];
    let found = measure(&odd.repeat(20_000));
    assert!(found.sample_peak.is_finite());
    assert!(measure_as(Channels::new(40), SampleFormat::F32, 1, &odd.repeat(200)).duration > Duration::ZERO);
}

#[test]
fn healthy_files_are_measured_to_their_end() {
    for sample in samples("flac") {
        let found = analyze(&sample.data[..], &AnalyzeOptions::default()).unwrap();
        assert!(found.problems.is_empty(), "{}", sample.name);
        assert!(found.duration > Duration::ZERO, "{}", sample.name);
        assert!(found.true_peak >= found.sample_peak, "{}", sample.name);
    }
}
