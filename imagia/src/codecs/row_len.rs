//! The length of a row told from uncompressed samples alone: at the right distance a sample resembles the one above it, at any other one the picture
//! is compared with a part of it that has nothing to do with the place.

use crate::prelude::*;

/// Pixels of one, three and four bytes come back at this distance in the same channel.
const SAME_CHANNEL: usize = 12;
const SHORTEST: usize = 16;
const LONGEST: usize = 1 << 18;
const LEAST_ROWS: usize = 8;

/// Bytes compared in one piece.
const RUN: usize = 192;
/// Pieces for the search over all lengths, and for the choice between the best ones.
const RUNS: usize = 64;
const RUNS_OF_CHOICE: usize = 1024;
/// Places in a part of the file from which the one with the most detail is taken.
const TRIES: usize = 8;
/// Distances that tell how much two unrelated places differ.
const UNRELATED: usize = 64;

const CANDIDATES: usize = 24;
/// Neighbouring rows differ at most by this share of what unrelated places differ by.
#[cfg(feature = "bmp")]
const MOST_DIFFERENCE: f32 = 0.7;
/// The part of the depth of a valley that the one of a divisor has to have to be taken instead: several rows are as alike as two.
#[cfg(feature = "bmp")]
const DEPTH_OF_DIVISOR: f32 = 0.65;
/// How much less than the lengths around it a length has to differ, so that slopes of colour are no rows.
const LEAST_DEPTH: f32 = 0.02;

struct Run<'a> {
    samples: &'a [u8],
    at: usize,
    unrelated: f32,
}

fn difference(a: &[u8], b: &[u8]) -> u32 {
    a.iter().zip(b).map(|(a, b)| u32::from(a.abs_diff(*b))).sum()
}

impl Run<'_> {
    /// 0 for the same bytes `distance` later, about 1 for unrelated ones.
    fn differs_at(&self, distance: usize) -> f32 {
        let here = &self.samples[self.at..][..RUN];
        let there = &self.samples[self.at + distance..][..RUN];
        difference(here, there) as f32 / self.unrelated
    }
}

/// Pieces spread over the file; those of one colour tell nothing and are left out.
fn runs(samples: &[u8], count: usize, longest: usize) -> Vec<Run<'_>> {
    let Some(room) = samples.len().checked_sub(longest + RUN + SAME_CHANNEL) else {
        return Vec::new();
    };
    let try_len = room / (count * TRIES);
    (0..count)
        .filter_map(|part| {
            let detail = |at: usize| difference(&samples[at..][..RUN], &samples[at + SAME_CHANNEL..][..RUN]);
            let at = (0..TRIES)
                .map(|attempt| (part * TRIES + attempt) * try_len)
                .max_by_key(|&at| detail(at))?;
            let unrelated: u32 = (1..=UNRELATED)
                .map(|k| difference(&samples[at..][..RUN], &samples[at + longest * k / UNRELATED..][..RUN]))
                .sum();
            (unrelated > 0).then(|| Run {
                samples,
                at,
                unrelated: unrelated as f32 / UNRELATED as f32,
            })
        })
        .collect()
}

fn mean_difference(runs: &[Run<'_>], distance: usize) -> f32 {
    runs.iter().map(|run| run.differs_at(distance)).sum::<f32>() / runs.len() as f32
}

/// A length at which rows differ less than at the ones around it.
#[derive(Clone, Copy)]
struct Valley {
    len: usize,
    difference: f32,
    /// The mean of both sides, one group of pixels away.
    around: f32,
}

impl Valley {
    fn depth(&self) -> f32 {
        1.0 - self.difference / self.around
    }
}

/// The deepest valleys of the difference between a place and the one a length later.
fn valleys(samples: &[u8], longest: usize, step_len: usize) -> Vec<Valley> {
    let searched = runs(samples, RUNS, longest);
    let chosen_by = runs(samples, RUNS_OF_CHOICE, longest);
    if searched.is_empty() || chosen_by.is_empty() {
        return Vec::new();
    }
    let mut differences = vec![0.0; longest / step_len + 1];
    for run in &searched {
        for (step, sum) in differences.iter_mut().enumerate() {
            *sum += run.differs_at(step * step_len);
        }
    }
    let is_valley = |step: usize| {
        let here = differences[step];
        let is_lower =
            |by: usize| here < differences[step - by] && differences.get(step + by).is_none_or(|&behind| here < behind);
        is_lower(1) && is_lower(SAME_CHANNEL / step_len)
    };
    let mut steps: Vec<usize> = (SHORTEST / step_len..differences.len())
        .filter(|&step| is_valley(step))
        .collect();
    steps.sort_by(|&a, &b| differences[a].total_cmp(&differences[b]));
    steps.truncate(CANDIDATES);

    steps
        .into_iter()
        .map(|step| {
            let len = step * step_len;
            let behind = (len + SAME_CHANNEL).min(longest);
            let around = mean_difference(&chosen_by, len - SAME_CHANNEL) + mean_difference(&chosen_by, behind);
            Valley {
                len,
                difference: mean_difference(&chosen_by, len),
                around: around / 2.0,
            }
        })
        .collect()
}

/// Lengths that could be the one of a row and what rows differ by then, for rows that start at multiples of `step` bytes, a divisor of 12.
fn possible(samples: &[u8], step: usize) -> Vec<Valley> {
    let longest = (samples.len() / LEAST_ROWS).min(LONGEST) / step * step;
    if longest < SHORTEST {
        return Vec::new();
    }
    let mut valleys = valleys(samples, longest, step);
    valleys.retain(|valley| valley.depth() > LEAST_DEPTH);
    valleys
}

/// What [`row_len`] chooses from, for rows that start anywhere.
#[cfg(feature = "tiff")]
pub(crate) fn possible_lens(samples: &[u8]) -> Vec<usize> {
    possible(samples, 1).iter().map(|valley| valley.len).collect()
}

/// The bytes from one row to the next, a multiple of four, or `None` when no length stands out.
#[cfg(feature = "bmp")]
pub(crate) fn row_len(samples: &[u8]) -> Option<usize> {
    const STEP: usize = 4;
    let valleys = possible(samples, STEP);
    let best = valleys.iter().min_by(|a, b| a.difference.total_cmp(&b.difference))?;
    if best.difference > MOST_DIFFERENCE {
        return None;
    }
    valleys
        .iter()
        .filter(|valley| best.len.is_multiple_of(valley.len) && valley.depth() >= best.depth() * DEPTH_OF_DIVISOR)
        .map(|valley| valley.len)
        .min()
}
