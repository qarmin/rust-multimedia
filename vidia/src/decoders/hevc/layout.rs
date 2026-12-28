//! The order of coding tree blocks in a picture, ITU-T H.265 clause 6.5.1.

use crate::decoders::hevc::{
    fault::{Outcome, ensure},
    picture_set::Tiles,
};

const WHAT: &str = "HEVC tiles larger than the picture";

pub struct Layout {
    pub columns: usize,
    pub rows: usize,
    /// First column of every tile, and the end of the last one.
    pub column_bounds: Vec<usize>,
    pub row_bounds: Vec<usize>,
    /// Raster address for every place in the order of decoding.
    pub raster: Vec<u32>,
    /// Place in the order of decoding for every raster address.
    pub order: Vec<u32>,
    /// By raster address.
    pub tile: Vec<u16>,
}

impl Layout {
    pub fn new(columns: usize, rows: usize, tiles: Option<&Tiles>) -> Outcome<Self> {
        let (column_bounds, row_bounds) = match tiles {
            None => (vec![0, columns], vec![0, rows]),
            Some(tiles) => {
                let (widths, heights) = match &tiles.explicit {
                    Some((widths, heights)) => (Some(widths), Some(heights)),
                    None => (None, None),
                };
                (
                    bounds(columns, tiles.columns as usize, widths)?,
                    bounds(rows, tiles.rows as usize, heights)?,
                )
            }
        };
        let count = columns * rows;
        let mut layout = Self {
            columns,
            rows,
            column_bounds,
            row_bounds,
            raster: Vec::with_capacity(count),
            order: vec![0; count],
            tile: vec![0; count],
        };
        let mut tile = 0;
        for row_bounds in layout.row_bounds.windows(2) {
            for column_bounds in layout.column_bounds.windows(2) {
                for row in row_bounds[0]..row_bounds[1] {
                    for column in column_bounds[0]..column_bounds[1] {
                        let address = row * columns + column;
                        layout.order[address] = layout.raster.len() as u32;
                        layout.raster.push(address as u32);
                        layout.tile[address] = tile;
                    }
                }
                tile += 1;
            }
        }
        Ok(layout)
    }

    pub fn starts_column(&self, column: usize) -> bool {
        self.column_bounds.contains(&column)
    }
}

fn bounds(whole: usize, parts: usize, explicit: Option<&Vec<u32>>) -> Outcome<Vec<usize>> {
    ensure(parts <= whole, WHAT)?;
    let Some(sizes) = explicit else {
        return Ok((0..=parts).map(|index| index * whole / parts).collect());
    };
    let mut end = 0;
    let mut bounds = vec![0];
    for &size in sizes {
        end += size as usize;
        bounds.push(end);
    }
    ensure(end < whole, WHAT)?;
    bounds.push(whole);
    Ok(bounds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_change_the_order() {
        let tiles = Tiles {
            columns: 2,
            rows: 1,
            explicit: Some((vec![1], vec![])),
            filters_across: true,
        };
        let layout = Layout::new(3, 2, Some(&tiles)).expect("fits");
        assert_eq!(layout.raster, [0, 3, 1, 2, 4, 5]);
        assert_eq!(layout.order, [0, 2, 3, 1, 4, 5]);
        assert_eq!(layout.tile, [0, 1, 1, 0, 1, 1]);
        assert!(layout.starts_column(1) && !layout.starts_column(2));
        assert!(Layout::new(1, 2, Some(&tiles)).is_err());
    }
}
