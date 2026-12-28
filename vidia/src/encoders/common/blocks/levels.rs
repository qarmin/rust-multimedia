//! The choice of the levels of a block by rate and distortion, for codes that count the zeros before a level.

use super::Block;

/// The levels of a block in the order of the scan, as a decoder reads them.
#[derive(Clone, Copy)]
pub struct Event {
    /// Position in the scan.
    pub index: usize,
    /// Zeros before it.
    pub run: usize,
    pub level: i32,
    pub is_last: bool,
}

/// How a codec writes and rebuilds the levels of a block.
pub trait LevelCoding {
    /// Positions of the scan before this one are coded apart.
    fn start(&self) -> usize;
    fn scan(&self) -> &[u8; 64];
    /// The level whose rebuilt value is the nearest to a coefficient.
    fn nearest(&self, coefficient: i32) -> i32;
    fn rebuilt(&self, level: i32) -> i32;
    /// What a decoder adds to the level of a coefficient, given by its place in the block.
    fn expected(&self, _place: usize) -> i32 {
        0
    }
    /// What the squared error of a coefficient counts, given by its place in the block.
    fn error_weight(&self, _place: usize) -> f64 {
        1.0
    }
    /// Length of the code, for the last one with all that ends the block.
    fn bits(&self, event: Event) -> u32;
}

#[derive(Clone, Copy)]
struct Step {
    index: usize,
    level: i32,
    /// Squared error and weighted bits against a block without levels.
    cost: f64,
    before: Option<usize>,
}

/// The levels, less those that a decoder expects, with the smallest sum of the squared error and `lambda` for every bit. Every coefficient takes its nearest level, the next smaller
/// one or zero.
pub fn choose_levels(coefficients: &Block, coding: &impl LevelCoding, lambda: f64) -> Block {
    let mut steps: Vec<Step> = Vec::with_capacity(64);
    // steps that a later level may follow
    let mut open: Vec<Option<usize>> = Vec::with_capacity(64);
    open.push(None);
    let mut best: (f64, Option<usize>) = (0.0, None);
    for index in coding.start()..64 {
        let place = usize::from(coding.scan()[index]);
        let coefficient = coefficients[place];
        let expected = coding.expected(place);
        let nearest = coding.nearest(coefficient) - expected;
        if nearest == 0 {
            continue;
        }
        let smaller = nearest - nearest.signum();
        let weight = coding.error_weight(place);
        let error_of = |level: i32| weight * f64::from(coefficient - coding.rebuilt(level + expected)).powi(2);
        let mut found: Option<Step> = None;
        let mut ending: Option<Step> = None;
        for level in [nearest, smaller] {
            if level == 0 {
                continue;
            }
            let error = error_of(level) - error_of(0);
            for &before in &open {
                let (cost, run) = before.map_or((0.0, index - coding.start()), |step: usize| {
                    (steps[step].cost, index - steps[step].index - 1)
                });
                for (is_last, best) in [(false, &mut found), (true, &mut ending)] {
                    let bits = coding.bits(Event {
                        index,
                        run,
                        level,
                        is_last,
                    });
                    let cost = cost + error + lambda * f64::from(bits);
                    if best.is_none_or(|best| cost < best.cost) {
                        *best = Some(Step {
                            index,
                            level,
                            cost,
                            before,
                        });
                    }
                }
            }
        }
        if let Some(step) = ending
            && step.cost < best.0
        {
            best = (step.cost, Some(steps.len()));
            steps.push(step);
        }
        if let Some(step) = found {
            // a longer run never has a shorter code, so what costs more now stays behind
            open.retain(|before| before.map_or(0.0, |before| steps[before].cost) < step.cost);
            open.push(Some(steps.len()));
            steps.push(step);
        }
    }
    let mut levels = [0; 64];
    let mut next = best.1;
    while let Some(step) = next {
        let step = steps[step];
        levels[usize::from(coding.scan()[step.index])] = step.level;
        next = step.before;
    }
    levels
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAMBDA: f64 = 30.0;

    struct Simple([u8; 64]);

    impl LevelCoding for Simple {
        fn start(&self) -> usize {
            1
        }

        fn scan(&self) -> &[u8; 64] {
            &self.0
        }

        fn nearest(&self, coefficient: i32) -> i32 {
            (coefficient.abs() + 5) / 10 * coefficient.signum()
        }

        fn rebuilt(&self, level: i32) -> i32 {
            10 * level
        }

        fn bits(&self, event: Event) -> u32 {
            2 + event.run as u32 / 2 + 2 * event.level.unsigned_abs() + u32::from(event.is_last)
        }
    }

    fn cost(coefficients: &Block, levels: &Block, coding: &Simple) -> f64 {
        let error: i32 = (1..64)
            .map(|at| (coefficients[at] - coding.rebuilt(levels[at])).pow(2))
            .sum();
        let places: Vec<usize> = (1..64).filter(|&at| levels[at] != 0).collect();
        let mut next = 1;
        let mut bits = 0;
        for (number, &index) in places.iter().enumerate() {
            bits += coding.bits(Event {
                index,
                run: index - next,
                level: levels[index],
                is_last: number + 1 == places.len(),
            });
            next = index + 1;
        }
        f64::from(error) + LAMBDA * f64::from(bits)
    }

    #[test]
    fn nothing_among_all_combinations_is_cheaper() {
        const PLACES: [usize; 6] = [1, 2, 5, 9, 30, 63];
        let coding = Simple(std::array::from_fn(|at| at as u8));
        for sizes in [
            [25, -12, 9, 14, -8, 11],
            [6, 6, -6, 40, 7, -90],
            [5, 5, 5, 5, 5, 5],
            [99, 15, -14, 13, 12, 28],
        ] {
            let mut coefficients = [0; 64];
            for (place, size) in PLACES.into_iter().zip(sizes) {
                coefficients[place] = size;
            }
            let mut least = f64::MAX;
            for combination in 0..3_usize.pow(PLACES.len() as u32) {
                let mut levels = [0; 64];
                for (digit, place) in PLACES.into_iter().enumerate() {
                    let nearest = coding.nearest(coefficients[place]);
                    levels[place] = match combination / 3_usize.pow(digit as u32) % 3 {
                        0 => 0,
                        1 => nearest,
                        _ => nearest - nearest.signum(),
                    };
                }
                least = least.min(cost(&coefficients, &levels, &coding));
            }
            let chosen = choose_levels(&coefficients, &coding, LAMBDA);
            assert!(cost(&coefficients, &chosen, &coding) <= least, "{sizes:?}");
        }
    }
}
