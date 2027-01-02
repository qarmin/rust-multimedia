//! Cost based choice of the copies of a VP8L image: a shortest path over the pixels priced with the code lengths of a first pass.

use super::{
    vp8l_enc::{Token, prefix_encode, tokenize},
    vp8l_match::{DistanceCodes, MAX_DISTANCE, MAX_LENGTH, MIN_MATCH, match_length, near_distances},
};
use crate::prelude::*;

/// Fixed, so that the output does not depend on the number of threads; copies do not cross bands.
const BAND_ROWS: usize = 256;
const PASSES: usize = 2;
const CHAIN: usize = 8;
/// A copy this long is taken as it is: the search for better ones costs more than it can save.
const TAKE_LENGTH: usize = 256;
const MAX_LENGTHS_PER_DISTANCE: usize = 6;
const UNSEEN_EXTRA_BITS: f32 = 3.0;
const NEAR_DISTANCES: usize = 12;

struct Costs {
    green: Vec<f32>,
    red: [f32; 256],
    blue: [f32; 256],
    alpha: [f32; 256],
    dist: [f32; 40],
}

fn bits_of(counts: &[u32]) -> Vec<f32> {
    let total: u32 = counts.iter().sum::<u32>().max(1);
    let unseen = (total as f32).log2() + UNSEEN_EXTRA_BITS;
    counts
        .iter()
        .map(|&c| {
            if c == 0 {
                unseen
            } else {
                (total as f32 / c as f32).log2()
            }
        })
        .collect()
}

impl Costs {
    fn from_tokens(tokens: &[Token]) -> Self {
        let mut green = vec![0u32; 256 + 24];
        let (mut red, mut blue, mut alpha, mut dist) = ([0u32; 256], [0u32; 256], [0u32; 256], [0u32; 40]);
        for token in tokens {
            match *token {
                Token::Literal(p) => {
                    green[((p >> 8) & 255) as usize] += 1;
                    red[((p >> 16) & 255) as usize] += 1;
                    blue[(p & 255) as usize] += 1;
                    alpha[(p >> 24) as usize] += 1;
                }
                Token::Copy { length, code } => {
                    green[256 + prefix_encode(length).0 as usize] += 1;
                    dist[prefix_encode(code).0 as usize] += 1;
                }
                Token::Cache(_) => {}
            }
        }
        let array = |v: Vec<f32>| -> [f32; 256] { v.try_into().unwrap_or([0.0; 256]) };
        // less than a bit is right for the other codes, which the colour cache saves most pixels
        let green = bits_of(&green).into_iter().map(|bits| bits.max(1.0)).collect();
        Self {
            green,
            red: array(bits_of(&red)),
            blue: array(bits_of(&blue)),
            alpha: array(bits_of(&alpha)),
            dist: bits_of(&dist).try_into().unwrap_or([0.0; 40]),
        }
    }

    fn literal(&self, p: u32) -> f32 {
        self.green[((p >> 8) & 255) as usize]
            + self.red[((p >> 16) & 255) as usize]
            + self.blue[(p & 255) as usize]
            + self.alpha[(p >> 24) as usize]
    }

    /// The price of a distance by its code.
    fn distance(&self, code: u32) -> f32 {
        let (symbol, bits, _) = prefix_encode(code);
        self.dist[symbol as usize] + bits as f32
    }

    /// The price of the length of a copy, without its distance.
    fn length(&self, length: u32) -> f32 {
        let (symbol, bits, _) = prefix_encode(length);
        self.green[256 + symbol as usize] + bits as f32
    }
}

/// Size of an image written with `matches`, without its codes and a colour cache.
pub(super) fn estimated_bits(pixels: &[u32], width: usize, matches: &[(u32, u32)]) -> f32 {
    let tokens = tokenize(pixels, width, 0, matches);
    let costs = Costs::from_tokens(&tokens);
    let bits = tokens.iter().map(|token| match *token {
        Token::Literal(pixel) => costs.literal(pixel),
        Token::Cache(_) => 0.0,
        Token::Copy { length, code } => {
            let (symbol, bits, _) = prefix_encode(code);
            costs.length(length) + costs.dist[symbol as usize] + bits as f32
        }
    });
    bits.sum()
}

/// The lengths worth pricing for a longest match: it and the first length of each smaller prefix bucket. Gives the next of them after each length, zero at the end.
fn shorter_lengths() -> Vec<u16> {
    (0..=MAX_LENGTH)
        .map(|length| {
            if length <= MIN_MATCH {
                return 0;
            }
            let bits = prefix_encode(length as u32).1;
            let bucket_start = ((length - 1) >> bits << bits) + 1;
            let next = if bucket_start < length {
                bucket_start
            } else {
                length - 1
            };
            if next < MIN_MATCH { 0 } else { next as u16 }
        })
        .collect()
}

/// The longest copies from a set of distances at each pixel of a band.
struct Candidates {
    /// How many of `copies` belong to each pixel.
    counts: Vec<u8>,
    copies: Vec<Candidate>,
}

/// Length less one in the low bits, distance above them.
#[derive(Clone, Copy)]
struct Candidate(u32);

impl Candidate {
    const LENGTH_BITS: u32 = MAX_LENGTH.ilog2();

    fn new(length: usize, distance: usize) -> Self {
        const { assert!(MAX_DISTANCE >> (u32::BITS - Self::LENGTH_BITS) == 0) };
        Self((length - 1) as u32 | (distance as u32) << Self::LENGTH_BITS)
    }

    fn length(self) -> usize {
        (self.0 as usize & (MAX_LENGTH - 1)) + 1
    }

    fn distance(self) -> usize {
        (self.0 >> Self::LENGTH_BITS) as usize
    }
}

/// Copies from the nearest pixels and from those with the same hash, within `pixels[start..end]`: of each pixel those that are longer than all before them or have a cheaper distance.
fn candidates(
    pixels: &[u32],
    chains: &[u32],
    width: usize,
    (start, end): (usize, usize),
    costs: &Costs,
    codes: &DistanceCodes,
) -> Candidates {
    let price = |distance: usize| costs.distance(codes.code(distance));
    let mut near: Vec<(usize, f32)> = near_distances(width, NEAR_DISTANCES)
        .into_iter()
        .filter(|&distance| distance <= MAX_DISTANCE)
        .map(|distance| (distance, price(distance)))
        .collect();
    near.sort_by(|a, b| a.1.total_cmp(&b.1));
    let mut near_ends = vec![0usize; near.len()];
    // where the copies from the hash chain of the pixel before end
    let (mut far_ends, mut before) = (Vec::<(usize, usize)>::with_capacity(CHAIN), Vec::with_capacity(CHAIN));
    let mut counts = vec![0u8; end - start];
    let mut copies = Vec::new();
    let mut skip_until = start;
    for at in start..(end + 1).saturating_sub(MIN_MATCH) {
        if at < skip_until {
            continue;
        }
        let limit = MAX_LENGTH.min(end - at);
        let (mut longest, mut cheapest) = (0, f32::INFINITY);
        let first = copies.len();
        for (&(distance, price), known_end) in near.iter().zip(&mut near_ends) {
            if distance > at - start || longest == limit || pixels[at + longest] != pixels[at + longest - distance] {
                continue;
            }
            let length = match_length(pixels, at, distance, known_end.saturating_sub(at), limit);
            *known_end = at + length;
            if length > longest && length >= MIN_MATCH {
                longest = length;
                cheapest = cheapest.min(price);
                copies.push(Candidate::new(length, distance));
            }
        }
        core::mem::swap(&mut far_ends, &mut before);
        far_ends.clear();
        let mut candidate = chains[at] as usize;
        for _ in 0..CHAIN {
            if candidate < start || candidate == u32::MAX as usize {
                break;
            }
            let distance = at - candidate;
            candidate = chains[candidate] as usize;
            if distance > MAX_DISTANCE || near.iter().any(|near| near.0 == distance) {
                continue;
            }
            let may_be_longer = longest < limit && pixels[at + longest] == pixels[at + longest - distance];
            if !may_be_longer && price(distance) >= cheapest {
                continue;
            }
            let known = before
                .iter()
                .find(|known| known.0 == distance)
                .map_or(at, |known| known.1);
            let length = match_length(pixels, at, distance, known.saturating_sub(at), limit);
            far_ends.push((distance, at + length));
            if length >= MIN_MATCH {
                longest = longest.max(length);
                cheapest = cheapest.min(price(distance));
                copies.push(Candidate::new(length, distance));
            }
        }
        if longest >= TAKE_LENGTH {
            skip_until = at + longest;
        }
        counts[at - start] = (copies.len() - first) as u8;
    }
    Candidates { counts, copies }
}

/// `(length, distance)` at every start of a copy, like `lz77`, chosen by price instead of greedily.
pub(super) fn optimal_matches(
    pixels: &[u32],
    width: usize,
    greedy: &[(u32, u32)],
    chains: &[u32],
    threads: usize,
) -> Vec<(u32, u32)> {
    let codes = DistanceCodes::new(width);
    let shorter = shorter_lengths();
    let rows = pixels.len() / width.max(1);
    let band_len = BAND_ROWS.min(rows.max(1)) * width;
    let ranges: Vec<(usize, usize)> = (0..pixels.len())
        .step_by(band_len.max(1))
        .map(|start| (start, (start + band_len).min(pixels.len())))
        .collect();
    crate::threading::map_parallel(&ranges, threads, |&(start, end)| {
        let band = &pixels[start..end];
        // copies from outside the band are dropped, those that reach out of it cut
        let mut matches: Vec<(u32, u32)> = greedy[start..end]
            .iter()
            .enumerate()
            .map(|(i, &(length, distance))| {
                let length = (length as usize).min(end - start - i);
                if distance as usize > i || length < MIN_MATCH {
                    (0, 0)
                } else {
                    (length as u32, distance)
                }
            })
            .collect();
        let price = |matches: &[(u32, u32)]| Costs::from_tokens(&tokenize(band, width, 0, matches));
        let mut costs = price(&matches);
        let candidates = candidates(pixels, chains, width, (start, end), &costs, &codes);
        for pass in 0..PASSES {
            if pass > 0 {
                costs = price(&matches);
            }
            matches = parse(band, &candidates, &costs, &codes, &shorter);
        }
        matches
    })
    .concat()
}

fn parse(
    pixels: &[u32],
    candidates: &Candidates,
    costs: &Costs,
    codes: &DistanceCodes,
    shorter: &[u16],
) -> Vec<(u32, u32)> {
    let n = pixels.len();
    let length_costs: Vec<f32> = (0..=MAX_LENGTH)
        .map(|length| costs.length(length.max(1) as u32))
        .collect();
    let mut cost = vec![f32::INFINITY; n + 1];
    let mut step = vec![(1u32, 0u32); n + 1];
    cost[0] = 0.0;
    let mut copies = candidates.copies.iter();
    for (i, (&pixel, &count)) in pixels.iter().zip(&candidates.counts).enumerate() {
        let here = cost[i];
        let literal = here + costs.literal(pixel);
        if literal < cost[i + 1] {
            cost[i + 1] = literal;
            step[i + 1] = (1, 0);
        }
        for copy in copies.by_ref().take(usize::from(count)) {
            let distance = copy.distance();
            let (symbol, bits, _) = prefix_encode(codes.code(distance));
            let mut length = copy.length();
            for _ in 0..MAX_LENGTHS_PER_DISTANCE {
                if length == 0 {
                    break;
                }
                let total = here + (length_costs[length] + costs.dist[symbol as usize] + bits as f32);
                if total < cost[i + length] {
                    cost[i + length] = total;
                    step[i + length] = (length as u32, distance as u32);
                }
                length = usize::from(shorter[length]);
            }
        }
    }
    let mut found = vec![(0u32, 0u32); n];
    let mut at = n;
    while at > 0 {
        let (length, distance) = step[at];
        if length > 1 || distance > 0 {
            found[at - length as usize] = (length, distance);
        }
        at -= length as usize;
    }
    found
}
