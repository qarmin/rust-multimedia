//! Factors of scaling lists in the order in which a stream has them, for drivers that want them that way.

/// Clause 6.5.3 of H.265: along diagonals, each from its lower left end.
pub(crate) fn diagonal<const COUNT: usize>(rows: &[u8; COUNT], side: usize) -> [u8; COUNT] {
    along_diagonals(rows, side, |_| false)
}

/// Clause 8.5.6 of H.264 for frames: along diagonals, every second one from its upper right end.
#[cfg(any(test, windows))]
pub(crate) fn zigzag<const COUNT: usize>(rows: &[u8; COUNT], side: usize) -> [u8; COUNT] {
    along_diagonals(rows, side, |sum| sum % 2 == 1)
}

/// `is_from_top` gets the sum of both coordinates, which is the same along a diagonal.
fn along_diagonals<const COUNT: usize>(
    rows: &[u8; COUNT],
    side: usize,
    is_from_top: impl Fn(usize) -> bool,
) -> [u8; COUNT] {
    let places = (0..2 * side - 1).flat_map(|sum| {
        let (first, last) = ((sum + 1).saturating_sub(side), sum.min(side - 1));
        let is_from_top = is_from_top(sum);
        (first..=last).map(move |column| {
            let x = if is_from_top { first + last - column } else { column };
            (sum - x) * side + x
        })
    });
    let mut factors = [0; COUNT];
    for (factor, place) in factors.iter_mut().zip(places) {
        *factor = rows.get(place).copied().unwrap_or_default();
    }
    factors
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn factors_follow_the_diagonals() {
        let rows = std::array::from_fn(|place| place as u8);
        let expected = [0, 4, 1, 8, 5, 2, 12, 9, 6, 3, 13, 10, 7, 14, 11, 15];
        assert_eq!(diagonal::<16>(&rows, 4), expected);
        let rows: [u8; 64] = std::array::from_fn(|place| place as u8);
        let factors = diagonal(&rows, 8);
        assert_eq!((factors[..3].to_vec(), factors[63]), (vec![0, 8, 1], 63));
    }

    #[test]
    fn every_second_diagonal_turns_around_in_a_zigzag() {
        let rows = std::array::from_fn(|place| place as u8);
        let expected = [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15];
        assert_eq!(zigzag::<16>(&rows, 4), expected);
        let rows: [u8; 64] = std::array::from_fn(|place| place as u8);
        assert_eq!(zigzag(&rows, 8)[..6], [0, 1, 8, 16, 9, 2]);
    }
}
