//! Rows packed with `PackBits`. Every row is packed on its own, so each one begins with a new run, and this tells its length.

use crate::prelude::*;

const SHORTEST_ROW: usize = 16;
const LONGEST_ROW: usize = 1 << 18;
const LEAST_ROWS: usize = 8;
const MOST_LENS: usize = 1024;
/// A program that packs writes one run of bytes that differ, not two, unless it is full.
const FULL_RUN: usize = 128;
const MOST_SPLIT_SHARE: usize = 20;

pub(super) struct Packed {
    /// Lengths that a row can have.
    pub(super) row_lens: Vec<usize>,
    /// All rows up to the end of the data.
    pub(super) samples: Vec<u8>,
}

#[derive(Clone, Copy)]
struct Run {
    at: usize,
    is_repeated: bool,
    len: usize,
}

/// The runs and their bytes; the last one may be cut.
fn unpacked(data: &[u8], most: usize) -> (Vec<Run>, Vec<u8>) {
    const NOTHING: u8 = 128;
    let mut runs = Vec::new();
    let mut bytes = Vec::new();
    let mut rest = data;
    while let Some((&control, behind)) = rest.split_first() {
        if bytes.len() >= most {
            break;
        }
        let at = bytes.len();
        let is_repeated = control > NOTHING;
        if control == NOTHING {
            rest = behind;
            continue;
        }
        if is_repeated {
            let Some((&byte, behind)) = behind.split_first() else {
                break;
            };
            bytes.resize(at + 257 - usize::from(control), byte);
            rest = behind;
        } else {
            let (literal, behind) = behind.split_at(behind.len().min(usize::from(control) + 1));
            if literal.is_empty() {
                break;
            }
            bytes.extend_from_slice(literal);
            rest = behind;
        }
        runs.push(Run {
            at,
            is_repeated,
            len: bytes.len() - at,
        });
    }
    (runs, bytes)
}

/// How many bytes are in rows of `len` bytes that begin with a run of their own, up to the first one that does not.
fn covered_by(len: usize, is_start: &[bool]) -> usize {
    let rows = (0..is_start.len()).step_by(len).take_while(|&at| is_start[at]).count();
    (rows * len).min(is_start.len())
}

/// `None` when the data do not look packed.
pub(super) fn packed(data: &[u8], most: usize) -> Option<Packed> {
    let (runs, samples) = unpacked(data, most);
    let mut is_start = vec![false; samples.len()];
    for run in &runs {
        is_start[run.at] = true;
    }
    let longest = LONGEST_ROW.min(samples.len() / LEAST_ROWS);
    let lens: Vec<(usize, usize)> = (SHORTEST_ROW..=longest)
        .filter(|&len| is_start[len])
        .map(|len| (covered_by(len, &is_start), len))
        .collect();
    let covered = lens.iter().map(|&(covered, len)| covered.saturating_sub(len)).max()?;
    // several rows begin with a run as well, and so does every full one of bytes without repetition
    let row_lens: Vec<usize> = lens
        .iter()
        .filter(|&&(found, _)| found >= covered)
        .map(|&(_, len)| len)
        .take(MOST_LENS)
        .collect();
    let shortest = *row_lens.first()?;
    if covered / shortest < LEAST_ROWS {
        return None;
    }
    let split = runs
        .array_windows()
        .take_while(|[_, next]| next.at < covered)
        .filter(|[run, next]| {
            let is_split = !run.is_repeated && !next.is_repeated && run.len < FULL_RUN;
            is_split && !next.at.is_multiple_of(shortest)
        })
        .count();
    let used = runs.iter().take_while(|run| run.at < covered).count();
    (split * MOST_SPLIT_SHARE <= used).then_some(Packed { row_lens, samples })
}
