//! Differences of blocks of up to 64x64 samples.

/// Rows between two looks at the limit.
const ROWS_AT_ONCE: usize = 8;

#[inline]
fn row_difference<const W: usize>(a: &[u8], b: &[u8]) -> u32 {
    let (a, b) = (a.first_chunk::<W>(), b.first_chunk::<W>());
    a.zip(b).map_or(0, |(a, b)| {
        a.iter().zip(b).map(|(&a, &b)| u32::from(a.abs_diff(b))).sum()
    })
}

fn sad_of_width<const W: usize>(a: (&[u8], usize), b: (&[u8], usize), height: usize, limit: u32) -> u32 {
    let mut sum = 0;
    for (a_rows, b_rows) in
        a.0.chunks(a.1 * ROWS_AT_ONCE)
            .zip(b.0.chunks(b.1 * ROWS_AT_ONCE))
            .take(height / ROWS_AT_ONCE)
    {
        for (a, b) in a_rows.chunks(a.1).zip(b_rows.chunks(b.1)) {
            sum += row_difference::<W>(a, b);
        }
        if sum >= limit {
            break;
        }
    }
    sum
}

/// `sad` in ordinary code.
pub fn sad(a: (&[u8], usize), b: (&[u8], usize), (width, height): (usize, usize), limit: u32) -> u32 {
    match width {
        8 => sad_of_width::<8>(a, b, height, limit),
        16 => sad_of_width::<16>(a, b, height, limit),
        32 => sad_of_width::<32>(a, b, height, limit),
        _ => sad_of_width::<64>(a, b, height, limit),
    }
}

/// `a - b` for a block, written without gaps, and the sum of its squares.
pub fn residual(a: (&[u8], usize), b: (&[u8], usize), (width, height): (usize, usize), out: &mut [i16]) -> u32 {
    let mut energy = 0;
    for ((to, a), b) in out
        .chunks_exact_mut(width)
        .take(height)
        .zip(a.0.chunks(a.1))
        .zip(b.0.chunks(b.1))
    {
        for ((to, &a), &b) in to.iter_mut().zip(&a[..width]).zip(&b[..width]) {
            *to = i16::from(a) - i16::from(b);
        }
        energy += to
            .iter()
            .map(|&value| (i32::from(value) * i32::from(value)) as u32)
            .sum::<u32>();
    }
    energy
}
