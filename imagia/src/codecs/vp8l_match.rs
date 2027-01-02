//! Copies in VP8L images: the codes of their distances, hash chains and a greedy search.

use crate::prelude::*;

pub(super) const MAX_LENGTH: usize = 4096;
pub(super) const MIN_MATCH: usize = 3;
pub(super) const MAX_DISTANCE: usize = (1 << 20) - 120;
const HASH_BITS: u32 = 20;

const DISTANCE_MAP: [(i8, i8); 120] = [
    (0, 1),
    (1, 0),
    (1, 1),
    (-1, 1),
    (0, 2),
    (2, 0),
    (1, 2),
    (-1, 2),
    (2, 1),
    (-2, 1),
    (2, 2),
    (-2, 2),
    (0, 3),
    (3, 0),
    (1, 3),
    (-1, 3),
    (3, 1),
    (-3, 1),
    (2, 3),
    (-2, 3),
    (3, 2),
    (-3, 2),
    (0, 4),
    (4, 0),
    (1, 4),
    (-1, 4),
    (4, 1),
    (-4, 1),
    (3, 3),
    (-3, 3),
    (2, 4),
    (-2, 4),
    (4, 2),
    (-4, 2),
    (0, 5),
    (3, 4),
    (-3, 4),
    (4, 3),
    (-4, 3),
    (5, 0),
    (1, 5),
    (-1, 5),
    (5, 1),
    (-5, 1),
    (2, 5),
    (-2, 5),
    (5, 2),
    (-5, 2),
    (4, 4),
    (-4, 4),
    (3, 5),
    (-3, 5),
    (5, 3),
    (-5, 3),
    (0, 6),
    (6, 0),
    (1, 6),
    (-1, 6),
    (6, 1),
    (-6, 1),
    (2, 6),
    (-2, 6),
    (6, 2),
    (-6, 2),
    (4, 5),
    (-4, 5),
    (5, 4),
    (-5, 4),
    (3, 6),
    (-3, 6),
    (6, 3),
    (-6, 3),
    (0, 7),
    (7, 0),
    (1, 7),
    (-1, 7),
    (5, 5),
    (-5, 5),
    (7, 1),
    (-7, 1),
    (4, 6),
    (-4, 6),
    (6, 4),
    (-6, 4),
    (2, 7),
    (-2, 7),
    (7, 2),
    (-7, 2),
    (3, 7),
    (-3, 7),
    (7, 3),
    (-7, 3),
    (5, 6),
    (-5, 6),
    (6, 5),
    (-6, 5),
    (8, 0),
    (4, 7),
    (-4, 7),
    (7, 4),
    (-7, 4),
    (8, 1),
    (8, 2),
    (6, 6),
    (-6, 6),
    (8, 3),
    (5, 7),
    (-5, 7),
    (7, 5),
    (-7, 5),
    (8, 4),
    (6, 7),
    (-6, 7),
    (7, 6),
    (-7, 6),
    (8, 5),
    (7, 7),
    (-7, 7),
    (8, 6),
    (8, 7),
];

fn hash3(p: &[u32]) -> usize {
    let h = p[0]
        .wrapping_mul(0x9E37_79B1)
        .wrapping_add(p[1].wrapping_mul(0x85EB_CA6B))
        .wrapping_add(p[2].wrapping_mul(0xC2B2_AE35));
    (h >> (32 - HASH_BITS)) as usize
}

/// The distances of the first `count` entries of the distance map, which have the shortest codes; those in front.
pub(super) fn near_distances(width: usize, count: usize) -> Vec<usize> {
    let mut near: Vec<usize> = Vec::new();
    for &(dx, dy) in &DISTANCE_MAP[..count] {
        if let Ok(distance @ 1..) = usize::try_from(i64::from(dx) + i64::from(dy) * width as i64)
            && !near.contains(&distance)
        {
            near.push(distance);
        }
    }
    near
}

/// Codes of the distances by themselves, zero for those without a short code.
pub(super) struct DistanceCodes(Vec<u8>);

impl DistanceCodes {
    pub(super) fn new(width: usize) -> Self {
        let mut codes = Vec::new();
        for (&(dx, dy), code) in DISTANCE_MAP.iter().zip(1..) {
            let distance = i64::from(dx) + i64::from(dy) * width as i64;
            let Ok(distance @ 1..) = usize::try_from(distance) else {
                continue;
            };
            if codes.len() <= distance {
                codes.resize(distance + 1, 0);
            }
            if codes[distance] == 0 {
                codes[distance] = code;
            }
        }
        Self(codes)
    }

    #[inline]
    pub(super) fn code(&self, distance: usize) -> u32 {
        match self.0.get(distance) {
            Some(&code) if code > 0 => u32::from(code),
            _ => distance as u32 + DISTANCE_MAP.len() as u32,
        }
    }
}

/// For every pixel the last one before it where three pixels with the same hash start, `u32::MAX` without one.
pub(super) fn hash_chains(pixels: &[u32]) -> Vec<u32> {
    let mut head = vec![u32::MAX; 1 << HASH_BITS];
    let mut before = vec![u32::MAX; pixels.len()];
    for (i, (start, before)) in pixels.windows(MIN_MATCH).zip(&mut before).enumerate() {
        *before = core::mem::replace(&mut head[hash3(start)], i as u32);
    }
    before
}

/// How many pixels from `at` on are equal to those `distance` before, when the first `known` are.
#[inline(always)]
pub(super) fn match_length(pixels: &[u32], at: usize, distance: usize, known: usize, limit: usize) -> usize {
    let here = &pixels[at..at + limit];
    let there = &pixels[at - distance..][..limit];
    let mut len = known.min(limit);
    while let (Some(a), Some(b)) = (here[len..].first_chunk::<4>(), there[len..].first_chunk::<4>()) {
        if a != b {
            break;
        }
        len += 4;
    }
    while len < limit && here[len] == there[len] {
        len += 1;
    }
    len
}

/// Short far copies cost more bits than the literals they replace.
fn min_length(distance: usize) -> usize {
    match distance {
        0..=64 => MIN_MATCH,
        _ => MIN_MATCH + 1 + (usize::BITS - distance.leading_zeros()) as usize / 5,
    }
}

/// (length, distance) for each position where a copy is taken, 0 length otherwise.
pub(super) fn lz77(pixels: &[u32], width: usize, max_chain: usize, chains: &[u32]) -> Vec<(u32, u32)> {
    let n = pixels.len();
    let mut found = vec![(0u32, 0u32); n];
    if n < MIN_MATCH + 1 {
        return found;
    }
    let mut i = 0;
    while i + MIN_MATCH <= n {
        let mut best = (0usize, 0usize);
        let limit = MAX_LENGTH.min(n - i);
        let try_distance = |d: usize, best: &mut (usize, usize)| {
            if d == 0 || d > i || d > MAX_DISTANCE {
                return;
            }
            let len = match_length(pixels, i, d, 0, limit);
            if len > best.0 {
                *best = (len, d);
            }
        };
        try_distance(1, &mut best);
        try_distance(width, &mut best);
        let mut candidate = chains[i];
        let mut chain = 0;
        while candidate != u32::MAX && chain < max_chain && best.0 < limit {
            let d = i - candidate as usize;
            // a candidate that differs at the current best length cannot be longer
            if d <= MAX_DISTANCE && pixels[i + best.0] == pixels[i + best.0 - d] {
                try_distance(d, &mut best);
            }
            candidate = chains[candidate as usize];
            chain += 1;
        }
        if best.0 >= min_length(best.1) {
            found[i] = (best.0 as u32, best.1 as u32);
            i += best.0;
        } else {
            i += 1;
        }
    }
    found
}
