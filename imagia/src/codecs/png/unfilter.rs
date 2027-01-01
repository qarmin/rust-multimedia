//! Inverse PNG scanline filters.

#[cfg(any(test, feature = "fuzzing"))]
use super::filter::filter;
use super::filter::paeth_select;
#[cfg(any(test, feature = "fuzzing"))]
use crate::prelude::*;

/// Runs `$run!(bytes per pixel)`, or leaves the function with false for a size that PNG does not have.
#[cfg(target_arch = "x86_64")]
macro_rules! per_pixel_size {
    ($bpp:expr, $run:ident) => {
        match $bpp {
            1 => $run!(1),
            2 => $run!(2),
            3 => $run!(3),
            4 => $run!(4),
            6 => $run!(6),
            8 => $run!(8),
            _ => return false,
        }
    };
}
pub(super) fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (ia, ib, ic) = (i16::from(a), i16::from(b), i16::from(c));
    let p = ia + ib - ic;
    let (pa, pb, pc) = ((p - ia).abs(), (p - ib).abs(), (p - ic).abs());
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

/// What filter `kind` expects of a sample, from those to the left, above and above to the left.
pub(super) fn predicted(kind: u8, left: u8, up: u8, corner: u8) -> u8 {
    match kind {
        1 => left,
        2 => up,
        3 => left.midpoint(up),
        4 => paeth(left, up, corner),
        _ => 0,
    }
}

/// Reverses filter `kind` in place; `prev` is the previous unfiltered row (zeros for the first). False for an unknown filter.
pub(super) fn unfilter(kind: u8, bpp: usize, cur: &mut [u8], prev: &[u8]) -> bool {
    #[cfg(target_arch = "x86_64")]
    if unfilter_x86(kind, bpp, cur, prev) {
        return true;
    }
    if kind == 3 && matches!(bpp, 1 | 2) {
        average_narrow(bpp, cur, prev);
        return true;
    }
    if matches!(kind, 1 | 3 | 4) && cur.len().is_multiple_of(bpp) && prev.len() >= cur.len() {
        match bpp {
            1 => return unfilter_pixels::<1>(kind, cur, prev),
            2 => return unfilter_pixels::<2>(kind, cur, prev),
            3 => return unfilter_pixels::<3>(kind, cur, prev),
            4 => return unfilter_pixels::<4>(kind, cur, prev),
            6 => return unfilter_pixels::<6>(kind, cur, prev),
            8 => return unfilter_pixels::<8>(kind, cur, prev),
            _ => {}
        }
    }
    unfilter_scalar(kind, bpp, cur, prev)
}

/// False when there is no kernel for this filter and nothing was done.
#[cfg(target_arch = "x86_64")]
fn unfilter_x86(kind: u8, bpp: usize, cur: &mut [u8], prev: &[u8]) -> bool {
    use super::{unfilter_sse2, unfilter_x86::Row};
    if !matches!(kind, 1 | 3 | 4) || !cur.len().is_multiple_of(bpp) || prev.len() < cur.len() {
        return false;
    }
    if kind == 1 && matches!(bpp, 1 | 2) {
        unfilter_sse2::sub_narrow(bpp, cur);
        return true;
    }
    if kind != 3 && !crate::cpu::cpu_has!("sse4.1") {
        macro_rules! run {
            ($bpp:literal) => {
                match kind {
                    1 => unfilter_sse2::sub::<$bpp>(cur),
                    _ => unfilter_sse2::paeth::<$bpp>(cur, prev),
                }
            };
        }
        per_pixel_size!(bpp, run);
        return true;
    }
    run_row(kind, bpp, &Row::in_place(cur, prev))
}

/// Sub (not for one and two bytes per pixel), Average or Paeth; the first and the last need SSE4.1.
#[cfg(target_arch = "x86_64")]
#[allow(unsafe_code)]
fn run_row(kind: u8, bpp: usize, row: &super::unfilter_x86::Row) -> bool {
    use super::unfilter_x86::{average, paeth, sub};
    macro_rules! run {
        ($bpp:literal) => {
            // SAFETY: the callers detected SSE4.1.
            unsafe {
                match kind {
                    1 => sub::<$bpp>(row),
                    3 => average::<$bpp>(row),
                    _ => paeth::<$bpp>(row),
                }
            }
        };
    }
    per_pixel_size!(bpp, run);
    true
}

/// Reverses the filters of whole rows, each a filter byte and as many bytes as a row of `out` has. `above` is the unfiltered
/// row in front of them. False for an unknown filter.
pub(super) fn unfilter_rows(bpp: usize, filtered: &[u8], above: &[u8], out: &mut [u8]) -> bool {
    let stride = above.len();
    let count = filtered.len() / (1 + stride);
    let mut at = 0;
    while at < count {
        let (done, rest) = out.split_at_mut(at * stride);
        let above = if at == 0 { above } else { &done[(at - 1) * stride..] };
        let filtered = &filtered[at * (1 + stride)..];
        #[cfg(target_arch = "x86_64")]
        {
            let together = unfilter_together(bpp, filtered, above, rest);
            if together > 0 {
                at += together;
                continue;
            }
        }
        if !unfilter_apart(filtered[0], bpp, &filtered[1..=stride], above, &mut rest[..stride]) {
            return false;
        }
        at += 1;
    }
    true
}

/// [`unfilter`] from one row into another.
fn unfilter_apart(kind: u8, bpp: usize, filtered: &[u8], above: &[u8], out: &mut [u8]) -> bool {
    if kind == 2 {
        for ((out, &x), &up) in out.iter_mut().zip(filtered).zip(above) {
            *out = x.wrapping_add(up);
        }
        return true;
    }
    #[cfg(target_arch = "x86_64")]
    if (matches!(kind, 1 | 4) && crate::cpu::cpu_has!("sse4.1") || kind == 3)
        && !(kind == 1 && bpp < 3)
        && out.len().is_multiple_of(bpp)
        && run_row(kind, bpp, &super::unfilter_x86::Row::apart(filtered, above, out))
    {
        return true;
    }
    out.copy_from_slice(filtered);
    unfilter(kind, bpp, out, above)
}

/// Restores the rows of Average and Paeth at the beginning of `filtered` that one kernel takes at once and returns how many they
/// were; 0 when it is not worth it.
#[cfg(target_arch = "x86_64")]
#[allow(unsafe_code)]
fn unfilter_together(bpp: usize, filtered: &[u8], above: &[u8], out: &mut [u8]) -> usize {
    use super::{
        unfilter_rows_x86::{NARROW_ROWS, WIDE_ROWS, average_rows, narrow, paeth_pair},
        unfilter_x86::Row,
    };
    /// The rows begin and end one after the other, which takes longer than it saves when they are short.
    const SHORTEST: usize = 64;
    let stride = above.len();
    let kind = filtered[0];
    let most = match (bpp, kind) {
        (1, 3 | 4) => NARROW_ROWS,
        (3 | 4, 3) => WIDE_ROWS,
        (3 | 4, 4) => 2,
        _ => return 0,
    };
    if stride < SHORTEST || !stride.is_multiple_of(bpp) || !crate::cpu::cpu_has!("sse4.1") {
        return 0;
    }
    let mut count = 0;
    let mut is_average = [false; NARROW_ROWS];
    let kinds = filtered.chunks_exact(1 + stride).map(|line| line[0]).take(most);
    for (is_average, next) in is_average.iter_mut().zip(kinds) {
        if next != kind && !(bpp == 1 && matches!(next, 3 | 4)) {
            break;
        }
        *is_average = next == 3;
        count += 1;
    }
    if count < 2 {
        return 0;
    }
    // only the first row reads the one above it here, the later ones take it from the register
    let mut rows = [const { Row::EMPTY }; NARROW_ROWS];
    let lines = filtered.chunks_exact(1 + stride).zip(out.chunks_exact_mut(stride));
    for (row, (line, out)) in rows.iter_mut().zip(lines) {
        *row = Row::apart(&line[1..], above, out);
    }
    let rows = &rows[..count];
    // SAFETY: SSE4.1 was just detected.
    unsafe {
        match (bpp, kind) {
            (1, _) if is_average.contains(&true) => narrow::<true>(rows, is_average),
            (1, _) => narrow::<false>(rows, is_average),
            (3, 3) => average_rows::<3>(rows),
            (_, 3) => average_rows::<4>(rows),
            (3, _) => paeth_pair::<3>(&rows[0], &rows[1]),
            _ => paeth_pair::<4>(&rows[0], &rows[1]),
        }
    }
    count
}

/// Inverse Average for one and two bytes per pixel with the left pixel in registers (a store-to-load round trip per pixel
/// would dominate the dependency chain).
fn average_narrow(bpp: usize, cur: &mut [u8], prev: &[u8]) {
    let prev = &prev[..cur.len()];
    let avg = |left: u8, up: u8| u16::midpoint(u16::from(left), u16::from(up)) as u8;
    if bpp == 1 {
        let mut left = 0u8;
        for (c, &up) in cur.iter_mut().zip(prev) {
            left = c.wrapping_add(avg(left, up));
            *c = left;
        }
    } else {
        let (mut l0, mut l1) = (0u8, 0u8);
        let (pairs, tail) = cur.as_chunks_mut::<2>();
        let (up_pairs, _) = prev.as_chunks::<2>();
        for (c, up) in pairs.iter_mut().zip(up_pairs) {
            l0 = c[0].wrapping_add(avg(l0, up[0]));
            l1 = c[1].wrapping_add(avg(l1, up[1]));
            *c = [l0, l1];
        }
        if let Some(c) = tail.first_mut() {
            *c = c.wrapping_add(avg(l0, prev[prev.len() - 1]));
        }
    }
}

/// Sub, Average and Paeth a pixel at a time with the left and upper-left pixels in locals: no bounds checks, and the
/// bytes of a pixel go in parallel.
#[inline(always)]
fn unfilter_pixels<const B: usize>(kind: u8, cur: &mut [u8], prev: &[u8]) -> bool {
    let pixels = cur.as_chunks_mut::<B>().0.iter_mut().zip(prev.as_chunks::<B>().0);
    let (mut left, mut upleft) = ([0_u8; B], [0_u8; B]);
    match kind {
        1 => {
            for (px, _) in pixels {
                for k in 0..B {
                    left[k] = px[k].wrapping_add(left[k]);
                }
                *px = left;
            }
        }
        3 => {
            for (px, up) in pixels {
                for k in 0..B {
                    left[k] = px[k].wrapping_add(left[k].midpoint(up[k]));
                }
                *px = left;
            }
        }
        4 => {
            for (px, up) in pixels {
                for k in 0..B {
                    left[k] = px[k].wrapping_add(paeth_select(left[k], up[k], upleft[k]));
                }
                *px = left;
                upleft = *up;
            }
        }
        _ => return false,
    }
    true
}

fn unfilter_scalar(kind: u8, bpp: usize, cur: &mut [u8], prev: &[u8]) -> bool {
    match kind {
        0 => {}
        1 => {
            for i in bpp..cur.len() {
                cur[i] = cur[i].wrapping_add(cur[i - bpp]);
            }
        }
        2 => {
            for (c, &p) in cur.iter_mut().zip(prev) {
                *c = c.wrapping_add(p);
            }
        }
        3 => {
            let head = bpp.min(cur.len());
            for i in 0..head {
                cur[i] = cur[i].wrapping_add(prev[i] / 2);
            }
            for i in head..cur.len() {
                cur[i] = cur[i].wrapping_add(cur[i - bpp].midpoint(prev[i]));
            }
        }
        4 => {
            let head = bpp.min(cur.len());
            for i in 0..head {
                cur[i] = cur[i].wrapping_add(prev[i]);
            }
            for i in head..cur.len() {
                cur[i] = cur[i].wrapping_add(paeth(cur[i - bpp], prev[i], prev[i - bpp]));
            }
        }
        _ => return false,
    }
    true
}

/// Dispatched (SIMD) inverse filters against the scalar ones, and every forward filter against its inverse.
#[cfg(feature = "fuzzing")]
pub fn fuzz_filters_match_scalar(data: &[u8]) {
    let [kind, bpp, pixels, rest @ ..] = data else { return };
    let kind = *kind % 5;
    let bpp = [1usize, 2, 3, 4, 6, 8][usize::from(*bpp) % 6];
    let len = usize::from(*pixels) * bpp;
    if rest.is_empty() {
        return;
    }
    let byte = |i: usize| rest[i % rest.len()].wrapping_add((i / rest.len()) as u8);
    let prev: Vec<u8> = (0..len).map(|i| byte(i * 7 + 1)).collect();
    let cur: Vec<u8> = (0..len).map(byte).collect();
    let mut fast = cur.clone();
    let mut slow = cur.clone();
    assert_eq!(
        unfilter(kind, bpp, &mut fast, &prev),
        unfilter_scalar(kind, bpp, &mut slow, &prev)
    );
    assert_eq!(fast, slow, "unfilter kind {kind} bpp {bpp} len {len}");
    let rows = 1 + rest.len() % 11;
    let filtered: Vec<u8> = (0..rows * (1 + len))
        .map(|i| {
            if i % (1 + len) == 0 {
                // mostly Average and Paeth, whose rows go together
                let other = byte(i);
                match (other, rest[0] % 3) {
                    (..64, _) => other % 5,
                    (_, 0) => 3,
                    (_, 1) => 4,
                    _ => 3 + other % 2,
                }
            } else {
                byte(i * 3)
            }
        })
        .collect();
    assert_rows_match(bpp, &filtered, &prev);
    let mut filtered = vec![0; len];
    filter(kind, bpp, &cur, &prev, &mut filtered);
    assert!(unfilter(kind, bpp, &mut filtered, &prev));
    assert_eq!(filtered, cur, "round trip kind {kind} bpp {bpp} len {len}");
}

/// Many rows at once against one after the other.
#[cfg(any(test, feature = "fuzzing"))]
fn assert_rows_match(bpp: usize, filtered: &[u8], above: &[u8]) {
    let stride = above.len();
    let count = filtered.len() / (1 + stride);
    let mut out = vec![0; count * stride];
    assert!(unfilter_rows(bpp, filtered, above, &mut out));
    let mut above = above.to_vec();
    for (number, line) in filtered.chunks_exact(1 + stride).enumerate() {
        let mut row = line[1..].to_vec();
        assert!(unfilter_scalar(line[0], bpp, &mut row, &above));
        assert_eq!(
            out[number * stride..][..stride],
            row,
            "row {number} of {count}, kind {} bpp {bpp} len {stride}",
            line[0]
        );
        above = row;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_together_match_rows_one_by_one() {
        let mut state = 0x0BAD_CAFE_u32;
        let mut next = move || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        };
        for bpp in [1usize, 2, 3, 4, 6, 8] {
            for pixels in [1usize, 2, 3, 15, 16, 17, 22, 31, 64, 65, 66, 67, 71, 131] {
                for rows in [1usize, 2, 3, 7, 8, 9, 21] {
                    if cfg!(miri) && (pixels * rows > 200 || rows == 7) {
                        continue;
                    }
                    for (others, paeth) in [(0u8, 0u8), (0, 255), (0, 128), (30, 200), (255, 0)] {
                        let len = pixels * bpp;
                        let above: Vec<u8> = (0..len).map(|_| next()).collect();
                        let flat = next() & 1 == 1;
                        let mut filtered: Vec<u8> = (0..rows * (1 + len))
                            .map(|_| if flat { next() % 3 } else { next() })
                            .collect();
                        for line in filtered.chunks_exact_mut(1 + len) {
                            line[0] = if next() < others {
                                next() % 5
                            } else {
                                3 + u8::from(next() < paeth)
                            };
                        }
                        assert_rows_match(bpp, &filtered, &above);
                    }
                }
            }
        }
    }

    #[test]
    fn unknown_filter_is_refused() {
        let mut out = [0; 6];
        assert!(!unfilter_rows(3, &[0, 1, 2, 3, 5, 1, 2, 3], &[0; 3], &mut out));
    }
    #[test]
    fn dispatched_unfilter_matches_the_scalar_one() {
        let mut state = 0x1234_5678u32;
        let mut next = move || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        };
        for bpp in [1usize, 2, 3, 4, 6, 8] {
            for pixels in [0usize, 1, 2, 7, 17, 64, 333] {
                let len = pixels * bpp;
                let prev: Vec<u8> = (0..len).map(|_| next()).collect();
                let cur: Vec<u8> = (0..len).map(|_| next()).collect();
                for kind in 1..5u8 {
                    let mut fast = cur.clone();
                    let mut slow = cur.clone();
                    let mut pixelwise = cur.clone();
                    assert!(unfilter(kind, bpp, &mut fast, &prev));
                    assert!(unfilter_scalar(kind, bpp, &mut slow, &prev));
                    assert!(
                        match bpp {
                            1 => unfilter_pixels::<1>(kind, &mut pixelwise, &prev),
                            2 => unfilter_pixels::<2>(kind, &mut pixelwise, &prev),
                            3 => unfilter_pixels::<3>(kind, &mut pixelwise, &prev),
                            4 => unfilter_pixels::<4>(kind, &mut pixelwise, &prev),
                            6 => unfilter_pixels::<6>(kind, &mut pixelwise, &prev),
                            _ => unfilter_pixels::<8>(kind, &mut pixelwise, &prev),
                        } || kind == 2
                    );
                    assert_eq!(fast, slow, "kind {kind} bpp {bpp} pixels {pixels}");
                    if kind != 2 {
                        assert_eq!(pixelwise, slow, "pixelwise kind {kind} bpp {bpp} pixels {pixels}");
                    }
                }
            }
        }
    }
}
