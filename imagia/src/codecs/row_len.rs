//! The length of a row told from uncompressed samples alone: at the right distance a sample resembles the one above it, at any other one the picture
//! is compared with a part of it that has nothing to do with the place.

use crate::prelude::*;

/// Rows of every layout looked for here start at multiples of four bytes.
const STEP: usize = 4;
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
const MOST_DIFFERENCE: f32 = 0.7;
/// The part of the depth of a valley that the one of a divisor has to have to be taken instead: several rows are as alike as two.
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
fn valleys(samples: &[u8], longest: usize) -> Vec<Valley> {
    let searched = runs(samples, RUNS, longest);
    let chosen_by = runs(samples, RUNS_OF_CHOICE, longest);
    if searched.is_empty() || chosen_by.is_empty() {
        return Vec::new();
    }
    let mut differences = vec![0.0; longest / STEP + 1];
    for run in &searched {
        for (step, sum) in differences.iter_mut().enumerate() {
            *sum += run.differs_at(step * STEP);
        }
    }
    let is_valley = |step: usize| {
        let here = differences[step];
        let is_lower =
            |by: usize| here < differences[step - by] && differences.get(step + by).is_none_or(|&behind| here < behind);
        is_lower(1) && is_lower(SAME_CHANNEL / STEP)
    };
    let mut steps: Vec<usize> = (SHORTEST / STEP..differences.len())
        .filter(|&step| is_valley(step))
        .collect();
    steps.sort_by(|&a, &b| differences[a].total_cmp(&differences[b]));
    steps.truncate(CANDIDATES);

    steps
        .into_iter()
        .map(|step| {
            let len = step * STEP;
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

/// The bytes from one row to the next, `None` when no length stands out.
pub(crate) fn row_len(samples: &[u8]) -> Option<usize> {
    let longest = (samples.len() / LEAST_ROWS).min(LONGEST) / STEP * STEP;
    if longest < SHORTEST {
        return None;
    }
    let mut valleys = valleys(samples, longest);
    valleys.retain(|valley| valley.depth() > LEAST_DEPTH);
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
