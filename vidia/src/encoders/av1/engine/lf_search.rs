//! Choice of the deblocking levels by the squared error of the filtered reconstruction.

use super::{
    grid::Grid,
    lf::{Direction, Edges, LEVELS, LfLevels},
    picture::{Plane, Planes},
    pixel::Pixel,
};

/// The level with the least error, the weakest of equals.
fn best(errors: impl Fn(usize) -> i64) -> u8 {
    (0..LEVELS).min_by_key(|&level| errors(level)).unwrap_or(0) as u8
}

/// Picks the levels for a reconstruction by every so many-th line of samples and filters it.
pub fn choose_and_apply<S: Pixel>(
    recon: &mut Planes<S>,
    source: &Planes<S>,
    grid: &Grid,
    size: (usize, usize),
    (distance, threads): (usize, usize),
) -> LfLevels {
    let mut levels = LfLevels::default();
    let [luma, u, v] = recon;
    for (level, direction) in levels.luma.iter_mut().zip([Direction::Vertical, Direction::Horizontal]) {
        let edges = Edges::new(grid, luma, false, direction, (size, threads));
        let errors = edges.errors(luma, &source[0], distance);
        *level = best(|level| errors[level]);
        edges.filter(luma, *level);
    }
    if levels.is_off() {
        return levels;
    }
    let edges = [Direction::Vertical, Direction::Horizontal]
        .map(|direction| Edges::new(grid, u, true, direction, (size, threads)));
    let of_plane = |plane: &mut Plane<S>, source: &Plane<S>| {
        // both directions have the same level, and what one does hardly changes what is best for the other
        let errors = edges.each_ref().map(|edges| edges.errors(plane, source, distance));
        let level = best(|level| errors[0][level] + errors[1][level]);
        for edges in &edges {
            edges.filter(plane, level);
        }
        level
    };
    levels.u = of_plane(u, &source[1]);
    levels.v = of_plane(v, &source[2]);
    levels
}
