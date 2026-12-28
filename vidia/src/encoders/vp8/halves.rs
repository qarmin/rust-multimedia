//! Whole planes filtered halfway between their samples, as searches look at every place there several times.

use std::thread;

use crate::{
    decoders::vp8::tables::{SIX_TAP, TAPS},
    encoders::vp8::reference::{START, TAPS_BEFORE, rounded},
};

const TAPS_BEHIND: usize = TAPS - 1 - TAPS_BEFORE;
/// The filter halfway between two samples.
const MIDDLE: [i16; TAPS] = SIX_TAP[4];

/// Have the layout of the plane they come from; without meaning at its edges, where samples for the filter are missing.
pub struct Halves {
    across: Vec<u8>,
    down: Vec<u8>,
    both: Vec<u8>,
}

impl Halves {
    pub fn of(samples: &[u8], stride: usize, threads: usize) -> Self {
        let across = filled(samples.len(), stride, threads, |row, out| {
            let source = &samples[row * stride..][..stride];
            filter(
                std::array::from_fn(|tap| &source[tap..]),
                &mut out[TAPS_BEFORE..stride - TAPS_BEHIND],
            );
        });
        let rows = samples.len() / stride;
        let down = |source: &[u8]| {
            filled(samples.len(), stride, threads, |row, out| {
                if (TAPS_BEFORE..rows - TAPS_BEHIND).contains(&row) {
                    filter(
                        std::array::from_fn(|tap| &source[(row + tap - TAPS_BEFORE) * stride..][..stride]),
                        out,
                    );
                }
            })
        };
        Self {
            down: down(samples),
            both: down(&across),
            across,
        }
    }

    /// Halfway to the next column, the next row or both.
    pub fn samples(&self, across: bool, down: bool) -> &[u8] {
        match (across, down) {
            (_, false) => &self.across,
            (false, true) => &self.down,
            (true, true) => &self.both,
        }
    }
}

/// A plane whose rows `fill` writes, those of a part on each thread.
fn filled(size: usize, stride: usize, threads: usize, fill: impl Fn(usize, &mut [u8]) + Sync) -> Vec<u8> {
    let mut out = vec![0; size];
    let part = (size / stride).div_ceil(threads.max(1));
    let work = |(index, rows): (usize, &mut [u8])| {
        for (row, out) in rows.chunks_exact_mut(stride).enumerate() {
            fill(index * part + row, out);
        }
    };
    let mut parts = out.chunks_mut(part * stride).enumerate();
    let first = parts.next();
    thread::scope(|scope| {
        for part in parts {
            scope.spawn(|| work(part));
        }
        if let Some(part) = first {
            work(part);
        }
    });
    out
}

fn filter(taps: [&[u8]; TAPS], out: &mut [u8]) {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        // SAFETY: the processor has AVX2
        unsafe { filter_avx2(taps, out) };
        return;
    }
    filter_row(taps, out);
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn filter_avx2(taps: [&[u8]; TAPS], out: &mut [u8]) {
    filter_row(taps, out);
}

#[expect(clippy::inline_always, reason = "compiled for AVX2 inside of `filter_avx2`")]
#[inline(always)]
fn filter_row(taps: [&[u8]; TAPS], out: &mut [u8]) {
    let taps = taps.map(|tap| &tap[..out.len()]);
    for (index, out) in out.iter_mut().enumerate() {
        let mut sum = START;
        for (tap, factor) in taps.iter().zip(MIDDLE) {
            sum = sum.wrapping_add(factor.cast_unsigned().wrapping_mul(u16::from(tap[index])));
        }
        *out = rounded(sum);
    }
}
