//! Choice of the strengths of CDEF by the squared error against the source.

use super::{
    cdef::{Block, MAX_SEC_CODED, PaddedPlane, Place, Strength},
    effort::Effort,
    grid::{Grid, SUPERBLOCK},
    picture::{Plane, Planes},
    pixel::Pixel,
};
use crate::encoders::common::share;

const PRIMARY: [u8; 8] = [0, 1, 2, 4, 6, 9, 12, 15];
const SECONDARY: usize = MAX_SEC_CODED as usize + 1;
const CANDIDATES: usize = PRIMARY.len() * SECONDARY;
const MAX_PRESETS: usize = 4;
const PRESET_HEADER_BITS: usize = 12;
const BASE_DAMPING: u32 = 3;
const DAMPING_SHIFT: u32 = 6;

pub struct CdefChoice {
    pub presets: Vec<Strength>,
    pub bits: u32,
    pub damping: u32,
    /// The preset of every superblock in the order of coding, zero where the filter does not run.
    pub numbers: Vec<u8>,
}

/// How much smaller the squared error of a superblock becomes with every candidate.
#[derive(Clone)]
struct Gains {
    luma: [i64; CANDIDATES],
    chroma: [i64; CANDIDATES],
}

impl Gains {
    const NONE: Self = Self {
        luma: [0; CANDIDATES],
        chroma: [0; CANDIDATES],
    };

    const fn of(&self, (luma, chroma): (usize, usize)) -> i64 {
        self.luma[luma] + self.chroma[chroma]
    }
}

/// The candidates that are looked at when only every so many-th strength is.
fn tried((primary, secondary): (usize, usize)) -> impl Iterator<Item = usize> {
    (0..CANDIDATES).filter(move |index| {
        (index / SECONDARY).is_multiple_of(primary) && (index % SECONDARY).is_multiple_of(secondary)
    })
}

const fn candidate(index: usize) -> (u8, u8) {
    (PRIMARY[index / SECONDARY], (index % SECONDARY) as u8)
}

/// The blocks that the filter touches, by superblock: only those with a coded residual.
fn coded_places<S: Pixel>(luma: &Plane<S>, grid: &Grid, threads: usize) -> Vec<Vec<Place>> {
    let columns = grid.columns.div_ceil(SUPERBLOCK);
    let of_row = |first: usize| {
        let mut places = vec![Vec::new(); columns];
        for y in (first..grid.rows.min(first + SUPERBLOCK)).step_by(2) {
            for x in (0..grid.columns).step_by(2) {
                if !grid.at(x, y).is_skipped {
                    places[x / SUPERBLOCK].push(Place::new(luma, 4 * x, 4 * y));
                }
            }
        }
        places
    };
    share::map((0..grid.rows).step_by(SUPERBLOCK).collect(), threads, of_row).concat()
}

fn error<S: Pixel, const SIZE: usize>(plane: &Plane<S>, x: usize, y: usize, block: &Block<SIZE>) -> i64 {
    let rows = plane.data[y * plane.w + x..].chunks(plane.w).zip(block);
    let sum: i32 = rows
        .map(|(source, row)| {
            let differences = source[..SIZE].iter().zip(row).map(|(&a, &b)| a.get() - i32::from(b));
            differences.map(|difference| difference * difference).sum::<i32>()
        })
        .sum();
    i64::from(sum)
}

fn block<S: Pixel, const SIZE: usize>(plane: &Plane<S>, x: usize, y: usize) -> Block<SIZE> {
    std::array::from_fn(|row| {
        let start = (y + row) * plane.w + x;
        std::array::from_fn(|column| plane.data[start + column].get() as i16)
    })
}

/// Whether a block counts when only half of them do, like the fields of one colour on a chessboard.
const fn is_sampled(place: &Place) -> bool {
    (place.x / 8 + place.y / 8).is_multiple_of(2)
}

struct Search<'a, S> {
    recon: &'a Planes<S>,
    padded: [PaddedPlane; 3],
    source: &'a Planes<S>,
    damping: i32,
    steps: (usize, usize),
    samples_half: bool,
}

impl<S: Pixel> Search<'_, S> {
    fn gains(&self, places: &[Place]) -> Gains {
        let mut gains = Gains::NONE;
        for place in places.iter().filter(|place| !self.samples_half || is_sampled(place)) {
            let (x, y) = (place.x, place.y);
            let before = error::<S, 8>(&self.source[0], x, y, &block(&self.recon[0], x, y));
            let mut filter = place.luma(&self.padded[0], self.damping);
            let mut of_place = [0; CANDIDATES];
            for index in tried(self.steps) {
                let (primary, _) = candidate(index);
                if let Some(weaker) = index.checked_sub(SECONDARY * self.steps.0)
                    && filter.is_same(primary, candidate(weaker).0)
                {
                    of_place[index] = of_place[weaker];
                } else if let Some(after) = filter.run(candidate(index)) {
                    of_place[index] = before - error(&self.source[0], x, y, &after);
                }
            }
            for (gain, of_place) in gains.luma.iter_mut().zip(of_place) {
                *gain += of_place;
            }
            let (x, y) = (x / 2, y / 2);
            for plane in 1..3 {
                let before = error::<S, 4>(&self.source[plane], x, y, &block(&self.recon[plane], x, y));
                let mut filter = place.chroma(&self.padded[plane], self.damping);
                for index in tried(self.steps) {
                    if let Some(after) = filter.run(candidate(index)) {
                        gains.chroma[index] += before - error(&self.source[plane], x, y, &after);
                    }
                }
            }
        }
        gains
    }
}

/// The presets, each the one that helps most next to those before it, as long as they are worth their bits.
fn choose(gains: &[&Gains], bit_cost: f32) -> Vec<(usize, usize)> {
    let mut chosen = Vec::new();
    let mut reached = vec![i64::MIN; gains.len()];
    let mut total = i64::MIN;
    while chosen.len() < MAX_PRESETS {
        let pairs = (0..CANDIDATES).flat_map(|luma| (0..CANDIDATES).map(move |chroma| (luma, chroma)));
        let with = |pair| {
            gains
                .iter()
                .zip(&reached)
                .map(|(gains, &reached)| gains.of(pair).max(reached))
                .sum::<i64>()
        };
        // the first of equals is the weakest one
        let Some((sum, pair)) = pairs.map(|pair| (with(pair), pair)).rev().max_by_key(|&(sum, _)| sum) else {
            break;
        };
        let bits = (PRESET_HEADER_BITS + gains.len()) as f32;
        if !chosen.is_empty() && ((sum - total) as f32) < bit_cost * bits {
            break;
        }
        chosen.push(pair);
        total = sum;
        for (reached, gains) in reached.iter_mut().zip(gains) {
            *reached = gains.of(pair).max(*reached);
        }
    }
    chosen
}

/// Writes a block into samples in rows of `width`.
fn put<S: Pixel, const SIZE: usize>(
    samples: &mut [S],
    width: usize,
    (x, y): (usize, usize),
    block: Option<Block<SIZE>>,
) {
    for (to, from) in samples[y * width + x..].chunks_mut(width).zip(block.iter().flatten()) {
        for (to, &from) in to.iter_mut().zip(from) {
            *to = S::cut(from.into());
        }
    }
}

/// Picks the presets and the one of every superblock and filters the picture. A bit is worth `bit_cost` of squared error.
pub fn choose_and_apply<S: Pixel>(
    recon: &mut Planes<S>,
    source: &Planes<S>,
    grid: &Grid,
    quantizer: u8,
    bit_cost: f32,
    (effort, threads): (&Effort, usize),
) -> CdefChoice {
    let damping = BASE_DAMPING + (u32::from(quantizer) >> DAMPING_SHIFT);
    let places = coded_places(&recon[0], grid, threads);
    let search = Search {
        recon,
        padded: std::array::from_fn(|plane| PaddedPlane::new(&recon[plane])),
        source,
        damping: damping as i32,
        steps: effort.cdef_steps,
        samples_half: effort.samples_filters,
    };
    let gains = share::map(places.iter().collect(), threads, |places| search.gains(places));
    let padded = search.padded;
    let coded: Vec<&Gains> = gains
        .iter()
        .zip(&places)
        .filter(|(_, places)| !places.is_empty())
        .map(|(gains, _)| gains)
        .collect();
    let chosen = choose(
        &coded,
        if effort.samples_filters {
            bit_cost / 2.0
        } else {
            bit_cost
        },
    );
    let numbers: Vec<u8> = gains
        .iter()
        .map(|gains| {
            (0..chosen.len())
                .rev()
                .max_by_key(|&index| gains.of(chosen[index]))
                .unwrap_or(0) as u8
        })
        .collect();
    let presets: Vec<Strength> = chosen
        .iter()
        .map(|&(luma, chroma)| Strength {
            luma: candidate(luma),
            chroma: candidate(chroma),
        })
        .collect();
    let columns = grid.columns.div_ceil(SUPERBLOCK);
    let side = 4 * SUPERBLOCK;
    let widths = [recon[0].w, recon[1].w];
    let [luma, u, v] = recon;
    let rows = luma.data.chunks_mut(side * widths[0]);
    let rows = rows.zip(u.data.chunks_mut(side / 2 * widths[1]));
    let rows = rows.zip(v.data.chunks_mut(side / 2 * widths[1]));
    let of_rows = places.chunks(columns).zip(numbers.chunks(columns));
    let rows = rows
        .zip(of_rows)
        .map(|(((luma, u), v), (places, numbers))| ([luma, u, v], places, numbers));
    share::map(rows.collect(), threads, |([luma, u, v], places, numbers)| {
        let mut chroma = [u, v];
        for (places, &number) in places.iter().zip(numbers) {
            let preset = presets[usize::from(number)];
            for place in places {
                let (x, y) = (place.x, place.y % side);
                let filtered = place.luma(&padded[0], damping as i32).run(preset.luma);
                put(luma, widths[0], (x, y), filtered);
                for (samples, padded) in chroma.iter_mut().zip(&padded[1..]) {
                    let filtered = place.chroma(padded, damping as i32).run(preset.chroma);
                    put(samples, widths[1], (x / 2, y / 2), filtered);
                }
            }
        }
    });
    CdefChoice {
        bits: presets.len().next_power_of_two().ilog2(),
        presets,
        damping,
        numbers,
    }
}
