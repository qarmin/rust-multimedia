//! How the bits of a block are shared out among the lines of the spectrum. Encoder and decoder have to come to the same result, so the search is part of the format, also where it stops too early.

use super::{CODE_BITS, LINES};

const MOST_LINE_BITS: i32 = 6;
/// Looks of the search.
const MOST_LOOKS: u32 = 19;
/// Turns too many bits into a first guess how far the limit has to move, with `FACTOR_SHIFT` more places.
const FACTOR: i32 = 4228;
const FACTOR_SHIFT: i32 = 19;

/// Shifts until the highest bit of an `i32` below the sign is used.
const fn headroom(value: i32) -> i32 {
    if value == 0 {
        31
    } else {
        value.unsigned_abs().leading_zeros() as i32 - 1
    }
}

/// Multiplied by a power of two, rounded down.
const fn scaled(value: i32, power: i32) -> i32 {
    if power > 0 { value << power } else { value >> -power }
}

struct Loudness {
    lines: [i32; LINES],
    /// Places below the point.
    places: i32,
}

impl Loudness {
    fn new(levels: &[i32; LINES]) -> Self {
        let highest = levels.iter().copied().fold(0, i32::max);
        let power = headroom(highest) - 16;
        Self {
            lines: levels.map(|level| (3 * i32::from(scaled(level, power) as i16)) >> 2),
            places: power + 11,
        }
    }

    fn bits(&self, line: i32, limit: i32) -> i32 {
        let rounded = (((line - limit) >> (self.places - 1)) + 1) >> 1;
        rounded.clamp(0, MOST_LINE_BITS)
    }

    fn sum(&self, limit: i32) -> i32 {
        self.lines
            .iter()
            .map(|&line| self.bits(line, i32::from(limit as i16)))
            .sum()
    }

    /// Lines above it get bits; the distance tells how many.
    fn find_limit(&self) -> (i32, i32) {
        let too_many = self.lines.iter().sum::<i32>() - (CODE_BITS << self.places);
        let room = headroom(too_many);
        let guess = (FACTOR * ((too_many << room) >> 16)) >> 15;
        let start = scaled(guess, 31 - FACTOR_SHIFT - room);
        let found = self.sum(start);
        if found == CODE_BITS {
            return (start, found);
        }

        let mut excess = found - CODE_BITS;
        let mut room = 0;
        while excess.abs() <= i32::from(i16::MAX) / 2 {
            excess *= 2;
            room += 1;
        }
        let step = scaled((excess * FACTOR) >> 15, self.places - (FACTOR_SHIFT + room - 15));
        let (mut last, mut next) = ((start, found), (start, found));
        let mut looks = 0;
        while looks < MOST_LOOKS {
            looks += 1;
            last = next;
            let limit = last.0 + step;
            next = (limit, self.sum(limit));
            if (next.1 - CODE_BITS) * (last.1 - CODE_BITS) <= 0 {
                break;
            }
        }

        let (mut above, mut below) = if next.1 > CODE_BITS { (next, last) } else { (last, next) };
        let mut found = next.1;
        while found != CODE_BITS && looks <= MOST_LOOKS {
            looks += 1;
            let limit = (above.0 + below.0) >> 1;
            found = self.sum(limit);
            *(if found > CODE_BITS { &mut above } else { &mut below }) = (limit, found);
        }
        if (above.1 - CODE_BITS).abs() >= (below.1 - CODE_BITS).abs() {
            below
        } else {
            above
        }
    }
}

/// The bits of every line for its level.
pub(super) fn share_out(levels: &[i32; LINES]) -> [u32; LINES] {
    let loudness = Loudness::new(levels);
    let (limit, sum) = loudness.find_limit();
    let mut left = if sum > CODE_BITS { CODE_BITS } else { i32::MAX };
    loudness.lines.map(|line| {
        let bits = loudness.bits(line, limit).min(left);
        left -= bits;
        bits as u32
    })
}
