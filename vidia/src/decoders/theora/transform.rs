//! The inverse transform, whose every rounding the specification prescribes (section 7.9.3).

use wide::i16x8;

pub(super) type Block = [i16; 64];

/// Eight numbers of a block next to each other. All of the arithmetic keeps the lower 16 bits.
type Lanes = i16x8;

/// Cosines of multiples of a sixteenth of a half turn, in 16 bits.
const C1: u16 = 64277;
const C2: u16 = 60547;
const C3: u16 = 54491;
const C4: u16 = 46341;
const C5: u16 = 36410;
const C6: u16 = 25080;
const C7: u16 = 12785;

/// The upper 16 bits of the product.
#[inline]
fn scale(factor: u16, value: Lanes) -> Lanes {
    // a factor above 32767 counts as one that is 65536 less, which the value itself makes up for
    let product = value.mul_keep_high(Lanes::splat(factor.cast_signed()));
    if factor.cast_signed() < 0 {
        product + value
    } else {
        product
    }
}

#[inline]
fn transform(y: [Lanes; 8]) -> [Lanes; 8] {
    let even = scale(C4, y[0] + y[4]);
    let odd = scale(C4, y[0] - y[4]);
    let inner = scale(C6, y[2]) - scale(C2, y[6]);
    let outer = scale(C2, y[2]) + scale(C6, y[6]);
    let (t4, t5) = (scale(C7, y[1]) - scale(C1, y[7]), scale(C3, y[5]) - scale(C5, y[3]));
    let (t6, t7) = (scale(C5, y[5]) + scale(C3, y[3]), scale(C1, y[1]) + scale(C7, y[7]));
    let (last, turned) = (t4 + t5, scale(C4, t4 - t5));
    let (first, straight) = (t7 + t6, scale(C4, t7 - t6));
    let sums = [even + outer, odd + inner, odd - inner, even - outer];
    let parts = [first, straight + turned, straight - turned, last];
    [
        sums[0] + parts[0],
        sums[1] + parts[1],
        sums[2] + parts[2],
        sums[3] + parts[3],
        sums[3] - parts[3],
        sums[2] - parts[2],
        sums[1] - parts[1],
        sums[0] - parts[0],
    ]
}

pub(super) fn inverse(block: &mut Block) {
    let (rows, _) = block.as_chunks_mut::<8>();
    let mut lanes = [Lanes::ZERO; 8];
    for (lanes, row) in lanes.iter_mut().zip(rows.iter()) {
        *lanes = Lanes::from(*row);
    }
    let lanes = transform(Lanes::transpose(transform(Lanes::transpose(lanes))));
    for (row, lanes) in rows.iter_mut().zip(lanes) {
        // the largest numbers come out one too small, which is far more than a sample can change
        *row = (lanes.saturating_add(Lanes::splat(8)) >> 4_u32).to_array();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extreme_values_do_not_overflow() {
        for value in [i16::MIN, i16::MAX] {
            inverse(&mut [value; 64]);
        }
        let mut block = [0; 64];
        block[0] = 1024;
        inverse(&mut block);
        assert_eq!(block, [32; 64]);
    }
}
