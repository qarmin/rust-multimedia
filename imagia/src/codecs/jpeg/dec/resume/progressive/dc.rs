//! The first DC scan of a damaged file. The slopes inside of the blocks, which other scans hold, tell how the levels of neighbours differ: that shows which levels belong to which place, how much brighter the part behind the damage is, and what was in between.

use super::{
    super::{
        super::{Frame, Geometry, Huffman, Plane, Scan as Header},
        Scan,
        edges::{SIDE, SIDE_SCALE, Sides},
        extra,
        place::median,
        symbol,
    },
    BITS_OF_PADDING, natural,
    places::{MOST_TIMES, best_parts},
};
use crate::prelude::*;

/// Steps are bounded by this, so that a real edge does not outweigh the rest.
const MOST_STEP: i32 = 40 * SIDE_SCALE;
/// Smaller slopes between two blocks can be noise.
const LEAST_SLOPE: i32 = 2 * SIDE_SCALE;
/// The share of a step that the slopes explain; they always tell a little too much.
const EXPLAINED: (i32, i32) = (3, 4);
/// The least change of brightness that tells of damage where no block is missing.
const LEAST_JUMP: i32 = 6 * SIDE_SCALE;
/// Places of a changed brightness that are corrected one after the other.
const MOST_JUMPS: usize = 64;
const MOST_CATEGORY: u8 = 11;
const MOST_DC: i32 = 1 << 13;
const MOST_LEVEL: i32 = 1 << 26;
/// Rounds in which the levels between the two parts settle.
const ROUNDS: usize = 60;
const MOST_SETTLED: usize = 2_000_000;

struct Kind {
    component: usize,
    /// Place of the block in the MCU.
    at: (usize, usize),
}

/// The levels of the blocks in the order of the scan, as far as it was read.
struct Levels {
    dc: Vec<i32>,
    per_mcu: usize,
}

impl Levels {
    fn mcus(&self) -> usize {
        self.dc.len() / self.per_mcu
    }
}

pub(super) struct Dc<'a> {
    frame: &'a Frame,
    geo: &'a Geometry,
    widths: &'a [usize],
    components: Vec<usize>,
    kinds: Vec<Kind>,
    /// MCUs of a row and rows.
    mcus: (usize, usize),
    has_end: bool,
    levels: Levels,
}

impl<'a> Dc<'a> {
    /// `scans` are readings of the same scan, of which the one with the right number of blocks counts.
    pub(super) fn read(
        frame: &'a Frame,
        geo: &'a Geometry,
        widths: &'a [usize],
        header: &Header,
        scans: &[Scan],
        tables: &[Huffman],
    ) -> Option<Self> {
        let is_alone = header.comps.len() == 1;
        let kinds = header
            .comps
            .iter()
            .flat_map(|&component| {
                let (across, down) = if is_alone {
                    (1, 1)
                } else {
                    geo.mcu_blocks(&frame.comps[component])
                };
                (0..across * down).map(move |n| Kind {
                    component,
                    at: (n % across, n / across),
                })
            })
            .collect();
        let mcus = if is_alone {
            let c = &frame.comps[header.comps[0]];
            (
                (frame.width * c.h).div_ceil(geo.max_h * 8),
                (frame.height * c.v).div_ceil(geo.max_v * 8),
            )
        } else {
            (geo.mcus_x, geo.mcus_y)
        };
        let mut dc = Self {
            frame,
            geo,
            widths,
            components: header.comps.clone(),
            kinds,
            mcus,
            has_end: scans.first()?.has_end,
            levels: Levels {
                dc: Vec::new(),
                per_mcu: 1,
            },
        };
        dc.levels = scans
            .iter()
            .map(|scan| dc.read_levels(scan, tables, header.al))
            .min_by_key(|levels| levels.mcus().abs_diff(dc.total()))?;
        Some(dc)
    }

    fn total(&self) -> usize {
        self.mcus.0 * self.mcus.1
    }

    fn place(&self, mcu: usize, kind: &Kind) -> usize {
        let (mx, my) = (mcu % self.mcus.0, mcu / self.mcus.0);
        let (across, down) = self.size(kind.component);
        (my * down + kind.at.1) * self.widths[kind.component] + mx * across + kind.at.0
    }

    /// Blocks of an MCU over its width and height.
    fn size(&self, component: usize) -> (usize, usize) {
        if self.components.len() == 1 {
            (1, 1)
        } else {
            self.geo.mcu_blocks(&self.frame.comps[component])
        }
    }

    /// The blocks up to the end of the scan; at a fault the next readable one follows.
    fn read_levels(&self, scan: &Scan, tables: &[Huffman], low_bit: u32) -> Levels {
        let end = scan.bytes.len() * 8;
        let slots: Vec<(usize, &Huffman)> = self
            .kinds
            .iter()
            .filter_map(|kind| {
                let k = self.components.iter().position(|&c| c == kind.component)?;
                Some((k, tables.get(k)?))
            })
            .collect();
        let most = MOST_TIMES * self.total() * slots.len();
        let mut levels = vec![0; tables.len()];
        let mut dc = Vec::new();
        let mut at = 0;
        while at + BITS_OF_PADDING < end && dc.len() < most && !slots.is_empty() {
            let (k, table) = slots[dc.len() % slots.len()];
            let window = scan.window(at);
            let Some((size, len)) = symbol(table, window).filter(|&(size, _)| size <= MOST_CATEGORY) else {
                at += 1;
                continue;
            };
            let next = at + len as usize + usize::from(size);
            if next > end {
                break;
            }
            levels[k] += extra(window, len, size.into()) << low_bit;
            if levels[k].abs() > MOST_DC {
                levels[k] = 0;
            }
            dc.push(levels[k]);
            at = next;
        }
        Levels {
            dc,
            per_mcu: slots.len().max(1),
        }
    }

    /// Adds the levels to what later scans refined in `planes`.
    pub(super) fn write(&self, planes: &mut [Plane], quant: &[Option<[u16; 64]>]) {
        let sides: Vec<Vec<Sides>> = planes
            .iter()
            .zip(quant)
            .enumerate()
            .map(|(component, (plane, quant))| match quant {
                Some(quant) if self.components.contains(&component) => (0..plane.blocks.len())
                    .map(|place| Sides::of(&natural(plane, place), quant))
                    .collect(),
                _ => Vec::new(),
            })
            .collect();
        let steps = quant
            .iter()
            .map(|q| q.map_or(1, |q| i32::from(q[0]).max(1)) * SIDE_SCALE / SIDE as i32)
            .map(|step| step.max(1))
            .collect();
        let mut canvas = Canvas {
            dc: self,
            sides,
            steps,
            levels: planes.iter().map(|plane| vec![0; plane.blocks.len()]).collect(),
        };
        let (front_end, tail) = canvas.parts();
        canvas.put(0, 0, front_end);
        let total = self.total();
        canvas.put(
            tail + self.levels.mcus() - total.min(tail + self.levels.mcus()),
            tail,
            total - tail,
        );
        canvas.fill(front_end, tail);
        for _ in 0..MOST_JUMPS {
            let Some((from, offsets)) = canvas.jump() else { break };
            canvas.shift(from, &offsets);
        }
        for ((plane, levels), &step) in planes.iter_mut().zip(&canvas.levels).zip(&canvas.steps) {
            for (block, level) in plane.blocks.iter_mut().zip(levels) {
                block[0] = (i32::from(block[0]) + level / step).clamp(-MOST_DC, MOST_DC) as i16;
            }
        }
    }
}

struct Canvas<'a> {
    dc: &'a Dc<'a>,
    /// Of every block of a component.
    sides: Vec<Vec<Sides>>,
    /// What a step of the DC value adds to a sample, in the unit of [`Sides`].
    steps: Vec<i32>,
    /// Means of the blocks in the same unit.
    levels: Vec<Vec<i32>>,
}

impl Canvas<'_> {
    /// How much better the slopes of the blocks at `place` explain the step from the MCU before `n` in the scan to that one than no slopes do.
    fn score(&self, n: usize, place: usize) -> i64 {
        let dc = self.dc;
        let per_mcu = dc.levels.per_mcu;
        if n == 0 || place.is_multiple_of(dc.mcus.0) {
            return 0;
        }
        let mcu = |n: usize| &dc.levels.dc[n * per_mcu..][..per_mcu];
        let (own, before) = (mcu(n), mcu(n - 1));
        let mut score = 0;
        for (kind, &level) in dc.kinds.iter().zip(own) {
            let (across, _) = dc.size(kind.component);
            let (mcu, column) = if kind.at.0 > 0 {
                (own, kind.at.0 - 1)
            } else {
                (before, across - 1)
            };
            let left = dc
                .kinds
                .iter()
                .zip(mcu)
                .find(|(other, _)| other.component == kind.component && other.at == (column, kind.at.1));
            let Some((_, &left)) = left else { continue };
            let at = dc.place(place, kind);
            let sides = &self.sides[kind.component];
            let step = (level - left) * self.steps[kind.component];
            let foretold = sides[at - 1].right - sides[at].left;
            if foretold.abs() >= LEAST_SLOPE {
                let rest = step - foretold * EXPLAINED.0 / EXPLAINED.1;
                score += i64::from(step.abs().min(MOST_STEP) - rest.abs().min(MOST_STEP));
            }
        }
        score
    }

    /// Where the MCUs that count from the start end, and the first place of those that count from the end.
    fn parts(&self) -> (usize, usize) {
        let (total, count) = (self.dc.total(), self.dc.levels.mcus());
        if !self.dc.has_end && count <= total {
            return (count, total);
        }
        if count == total {
            return (total, total);
        }
        best_parts(count, total, |n, place| self.score(n, place))
    }

    fn put(&mut self, from: usize, to: usize, len: usize) {
        let levels = &self.dc.levels;
        for n in 0..len {
            for (kind, level) in self.dc.kinds.iter().zip(&levels.dc[(from + n) * levels.per_mcu..]) {
                let at = self.dc.place(to + n, kind);
                self.levels[kind.component][at] = level * self.steps[kind.component];
            }
        }
    }

    fn shift(&mut self, from: usize, offsets: &[i32]) {
        for mcu in from..self.dc.total() {
            for kind in &self.dc.kinds {
                let at = self.dc.place(mcu, kind);
                let level = &mut self.levels[kind.component][at];
                *level = (*level + offsets[kind.component]).clamp(-MOST_LEVEL, MOST_LEVEL);
            }
        }
    }

    /// How much darker than foretold by the block above a block of the first row of an MCU is.
    fn step_down(&self, mcu: usize, kind: &Kind) -> i32 {
        let component = kind.component;
        let at = self.dc.place(mcu, kind);
        let above = at - self.dc.widths[component];
        let (sides, levels) = (&self.sides[component], &self.levels[component]);
        levels[above] + sides[above].bottom - levels[at] - sides[at].top
    }

    /// The change of brightness of the row of MCUs from `from` on against the one above, by component.
    fn offsets(&self, from: usize) -> Vec<i32> {
        let (across, total) = (self.dc.mcus.0, self.dc.total());
        let mut offsets = vec![0; self.levels.len()];
        for &component in &self.dc.components {
            let kinds = self
                .dc
                .kinds
                .iter()
                .filter(|kind| kind.component == component && kind.at.1 == 0);
            let mut steps: Vec<i32> = kinds
                .flat_map(|kind| {
                    (from.max(across)..(from + across).min(total)).map(move |mcu| self.step_down(mcu, kind))
                })
                .collect();
            offsets[component] = median(&mut steps);
        }
        offsets
    }

    /// The place from which on everything has another brightness than what is above and in front of it.
    fn jump(&self) -> Option<(usize, Vec<i32>)> {
        /// Places with the largest steps to the block before them that are looked at closely.
        const LOOKED_AT: usize = 256;
        let dc = self.dc;
        let (across, total) = (dc.mcus.0, dc.total());
        let first = &dc.kinds.first()?;
        let step_right = |mcu: usize, kind: &Kind| {
            let at = dc.place(mcu, kind);
            let (sides, levels) = (&self.sides[kind.component], &self.levels[kind.component]);
            levels[at - 1] + sides[at - 1].right - levels[at] - sides[at].left
        };
        let mut steps: Vec<(i32, usize)> = (across..total)
            .filter(|mcu| !mcu.is_multiple_of(across))
            .map(|mcu| (-step_right(mcu, first).abs(), mcu))
            .filter(|&(step, _)| -step >= LEAST_JUMP / 2)
            .collect();
        if steps.len() > LOOKED_AT {
            steps.select_nth_unstable(LOOKED_AT);
            steps.truncate(LOOKED_AT);
        }
        steps
            .into_iter()
            .filter_map(|(_, mcu)| {
                let offsets = self.offsets(mcu);
                let largest = offsets.iter().map(|offset| offset.abs()).max()?;
                let agrees = dc.kinds.iter().filter(|kind| kind.at == (0, 0)).all(|kind| {
                    let offset = offsets[kind.component];
                    (step_right(mcu, kind) - offset).abs() <= (offset.abs() / 2).max(LEAST_JUMP)
                });
                let in_front = self.offsets(mcu - across);
                let was_even = in_front
                    .iter()
                    .zip(&offsets)
                    .all(|(before, _)| before.abs() <= LEAST_JUMP.min(largest / 2));
                (largest >= LEAST_JUMP && agrees && was_even).then_some((largest, mcu, offsets))
            })
            .max_by_key(|&(largest, ..)| largest)
            .map(|(_, mcu, offsets)| (mcu, offsets))
    }

    /// Goes on with the slopes of the blocks from `front_end` to `tail`, moves what follows to the brightness they lead to, and evens out the rest.
    fn fill(&mut self, front_end: usize, tail: usize) {
        let (across, total) = (self.dc.mcus.0, self.dc.total());
        if front_end >= tail && tail >= total {
            return;
        }
        if front_end == 0 {
            return;
        }
        for mcu in front_end..tail {
            for kind in &self.dc.kinds {
                let level = self.foretold(mcu, kind, |other| other < mcu);
                let at = self.dc.place(mcu, kind);
                self.levels[kind.component][at] = level;
            }
        }
        if tail < total && tail >= across {
            let offsets = self.offsets(tail);
            self.shift(tail, &offsets);
        }
        for _ in 0..ROUNDS.min(MOST_SETTLED / (tail - front_end).max(1)) {
            for mcu in (front_end..tail).rev().chain(front_end..tail) {
                for kind in &self.dc.kinds {
                    let level = self.foretold(mcu, kind, |_| true);
                    let at = self.dc.place(mcu, kind);
                    self.levels[kind.component][at] = level;
                }
            }
        }
    }

    /// The mean level that the neighbours lead to, of those that are known.
    fn foretold(&self, mcu: usize, kind: &Kind, is_known: impl Fn(usize) -> bool) -> i32 {
        let dc = self.dc;
        let component = kind.component;
        let (across, down) = dc.size(component);
        let (sides, levels) = (&self.sides[component], &self.levels[component]);
        let at = dc.place(mcu, kind);
        let stride = dc.widths[component];
        let (mut sum, mut count) = (0, 0);
        let mut add = |level: i32| {
            sum += level;
            count += 1;
        };
        // blocks of the same MCU come one after the other
        let is_first = !is_known(mcu);
        if kind.at.1 > 0 || (mcu >= dc.mcus.0 && is_known(mcu - dc.mcus.0)) {
            add(levels[at - stride] + sides[at - stride].bottom - sides[at].top);
        }
        if kind.at.0 > 0 || (!mcu.is_multiple_of(dc.mcus.0) && is_known(mcu - 1)) {
            add(levels[at - 1] + sides[at - 1].right - sides[at].left);
        }
        if !is_first && (kind.at.1 + 1 < down || mcu + dc.mcus.0 < dc.total()) {
            add(levels[at + stride] + sides[at + stride].top - sides[at].bottom);
        }
        if !is_first && (kind.at.0 + 1 < across || !(mcu + 1).is_multiple_of(dc.mcus.0)) {
            add(levels[at + 1] + sides[at + 1].left - sides[at].right);
        }
        if count == 0 { 0 } else { sum / count }
    }
}
