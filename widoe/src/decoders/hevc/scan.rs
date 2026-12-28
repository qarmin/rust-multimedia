//! Orders of coefficients, ITU-T H.265 clauses 6.5.3 to 6.5.5. A place is `y << log2_side | x`.

/// Up-right diagonal scan of a block of 1x1 to 8x8.
pub const fn diagonal_scan<const PLACES: usize>(log2_side: usize) -> [u8; PLACES] {
    let side = 1 << log2_side;
    let mut scan = [0; PLACES];
    let mut count = 0;
    let mut sum = 0;
    while count < PLACES {
        let mut x = 0;
        while x <= sum {
            let y = sum - x;
            if x < side && y < side {
                scan[count] = (y << log2_side | x) as u8;
                count += 1;
            }
            x += 1;
        }
        sum += 1;
    }
    scan
}

pub static DIAGONAL_1: [u8; 1] = [0];
pub static DIAGONAL_2: [u8; 4] = diagonal_scan(1);
pub static DIAGONAL_4: [u8; 16] = diagonal_scan(2);
pub static DIAGONAL_8: [u8; 64] = diagonal_scan(3);

pub fn diagonal(log2_side: usize) -> &'static [u8] {
    match log2_side {
        0 => &DIAGONAL_1,
        1 => &DIAGONAL_2,
        2 => &DIAGONAL_4,
        _ => &DIAGONAL_8,
    }
}

pub static HORIZONTAL_4: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
pub static VERTICAL_4: [u8; 16] = [0, 4, 8, 12, 1, 5, 9, 13, 2, 6, 10, 14, 3, 7, 11, 15];
/// Of the 4x4 groups in a block of 8x8, places as in [`DIAGONAL_2`].
pub static HORIZONTAL_2: [u8; 4] = [0, 1, 2, 3];
pub static VERTICAL_2: [u8; 4] = [0, 2, 1, 3];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagonal_goes_up_and_right() {
        assert_eq!(DIAGONAL_2, [0, 2, 1, 3]);
        assert_eq!(DIAGONAL_4[..6], [0, 4, 1, 8, 5, 2]);
        assert_eq!(DIAGONAL_4[15], 15);
        assert_eq!(DIAGONAL_8[35], 7);
    }
}
