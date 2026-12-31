//! Puts chains of MCUs where they belong: the last one ends with the picture, the others fit below what is there already.

use super::{
    super::Coefficients,
    Chain, Layout, Mcus, Offsets,
    edges::{Edges, SIDE},
    seams::{self, Contrast},
};
use crate::prelude::*;

/// A chain shorter than this tells too little about its place.
pub(super) const LEAST_MCUS: usize = 12;
/// Differences of samples count up to this much, so that a real edge in the picture does not outweigh the rest.
const MOST_DIFFERENCE: i32 = 40;
/// MCUs of a row that are compared to judge a place, and the places tried for one file: together a few seconds at most.
const MOST_COMPARED: usize = 256;
const MOST_FITS: usize = 1 << 17;
/// MCUs at a seam that are looked at for noise which was read as data.
const SEAM_MCUS: usize = 96;
/// How far above the usual difference to the row above an MCU has to be to count against its place in the picture.
const NOISE_FACTOR: i32 = 3;
const NOISE_FLOOR: i32 = 6;
/// A chain is only moved when that lowers the cost to this share.
const MOVE_GAIN: (i32, i32) = (4, 5);
/// The least change of brightness that tells of damage, and how many MCUs around a seam it is looked for.
const LEAST_JUMP: i32 = 8;
const JUMP_MCUS: usize = 8;
pub(super) const COST_SCALE: i32 = 16;

const fn gains(cost: i32, before: i32) -> bool {
    cost * MOVE_GAIN.1 <= before * MOVE_GAIN.0
}

#[derive(Clone, Copy)]
struct Slot {
    mcu: usize,
    /// Index into the offsets of the chains.
    chain: usize,
}

struct Canvas<'a> {
    layout: &'a Layout,
    edges: &'a Edges,
    slots: Vec<Option<Slot>>,
    /// What has to be added to the samples of every chain, by component.
    offsets: Vec<Offsets>,
}

struct Fit {
    offsets: Offsets,
    /// Mean difference between the samples on both sides of the border.
    cost: i32,
}

impl Canvas<'_> {
    /// The next MCU above `at` that is one of the first `valid` ones.
    fn above(&self, at: usize, valid: usize) -> Option<Slot> {
        let mut row = at;
        while row >= self.layout.mcus_x {
            row -= self.layout.mcus_x;
            if row < valid
                && let Some(slot) = self.slots[row]
            {
                return Some(slot);
            }
        }
        None
    }

    /// How well the first MCUs of `chain` fit below the picture when it begins at `at`, of which the first `valid` MCUs are right.
    fn fit(&self, chain: Chain, at: usize, valid: usize) -> Option<Fit> {
        let count = chain
            .count
            .min(self.layout.mcus_x)
            .min(self.slots.len().checked_sub(at)?);
        let pairs: Vec<(usize, Slot)> = (0..count)
            .step_by(count.div_ceil(MOST_COMPARED).max(1))
            .filter_map(|n| Some((chain.first + n, self.above(at + n, valid)?)))
            .collect();
        if pairs.len() < LEAST_MCUS {
            return None;
        }
        let mut offsets = Offsets::default();
        let mut sum = 0;
        let mut samples = 0;
        for (component, offset) in offsets.iter_mut().enumerate() {
            let groups: Vec<usize> = (0..self.edges.components.len())
                .filter(|&g| self.edges.components[g] == component)
                .map(|g| g * SIDE)
                .collect();
            if groups.is_empty() {
                continue;
            }
            let mut differences: Vec<i32> = Vec::with_capacity(pairs.len() * groups.len() * SIDE);
            for &(mcu, slot) in &pairs {
                let (top, bottom) = (self.edges.top(mcu), self.edges.bottom(slot.mcu));
                let base = self.offsets[slot.chain][component];
                for &group in &groups {
                    differences.extend(
                        top[group..group + SIDE]
                            .iter()
                            .zip(&bottom[group..group + SIDE])
                            .map(|(&t, &b)| i32::from(b) + base - i32::from(t)),
                    );
                }
            }
            let middle = differences.len() / 2;
            *offset = *differences.select_nth_unstable(middle).1;
            sum += differences
                .iter()
                .map(|&d| i64::from((d - *offset).abs().min(MOST_DIFFERENCE)))
                .sum::<i64>();
            samples += differences.len() as i64;
        }
        Some(Fit {
            offsets,
            cost: (sum * i64::from(COST_SCALE) / samples.max(1)) as i32,
        })
    }

    /// Mean difference of one MCU to the one above it, its offsets known.
    fn difference(&self, mcu: usize, offsets: &Offsets, at: usize) -> Option<i32> {
        let slot = self.above(at, at)?;
        let (top, bottom) = (self.edges.top(mcu), self.edges.bottom(slot.mcu));
        let upper = &self.offsets[slot.chain];
        let sum: i32 = top
            .iter()
            .zip(bottom)
            .enumerate()
            .map(|(n, (&t, &b))| {
                let component = self.edges.components[n / SIDE];
                (i32::from(t) + offsets[component] - i32::from(b) - upper[component])
                    .abs()
                    .min(MOST_DIFFERENCE * NOISE_FACTOR)
            })
            .sum();
        Some(sum * COST_SCALE / self.edges.width as i32)
    }

    fn put(&mut self, chain: Chain, at: usize, offsets: Offsets) {
        let index = self.offsets.len();
        self.offsets.push(offsets);
        for (n, slot) in self.slots.iter_mut().skip(at).take(chain.count).enumerate() {
            *slot = Some(Slot {
                mcu: chain.first + n,
                chain: index,
            });
        }
    }
}

/// The largest difference that still counts as that of neighbours.
pub(super) const fn noise_bound(usual: i32) -> i32 {
    usual * NOISE_FACTOR + NOISE_FLOOR * COST_SCALE
}

/// Where noise begins in a row of differences: the split with the largest excess over `usual` behind it.
fn noise_from(differences: impl DoubleEndedIterator<Item = i32> + ExactSizeIterator, usual: i32) -> usize {
    let bound = noise_bound(usual);
    let len = differences.len();
    let (mut best, mut from, mut sum) = (0, len, 0);
    for (behind, difference) in differences.rev().enumerate() {
        sum += difference - bound;
        if sum > best {
            (best, from) = (sum, len - 1 - behind);
        }
    }
    from
}

pub(super) fn median(values: &mut [i32]) -> i32 {
    let middle = values.len() / 2;
    if values.is_empty() {
        return 0;
    }
    *values.select_nth_unstable(middle).1
}

/// Writes the chains into `coefficients`; whether there was more than the undamaged start.
pub(super) fn place(
    layout: &Layout,
    mcus: &Mcus,
    chains: &[Chain],
    has_end: bool,
    coefficients: &mut Coefficients,
) -> bool {
    let total = layout.mcus_x * layout.mcus_y;
    if chains.first().is_none_or(|start| start.first != 0) {
        return false;
    }
    let edges = Edges::new(layout, mcus, coefficients);
    let mut canvas = Canvas {
        layout,
        edges: &edges,
        slots: vec![None; total],
        offsets: Vec::new(),
    };
    let is_mended = match chains {
        [whole] if !has_end || whole.count == total => false,
        [whole] => canvas.place_around_one_seam(*whole) || canvas.place_all(chains, has_end),
        _ => canvas.place_all(chains, has_end),
    };
    if is_mended {
        write(&canvas, mcus, coefficients);
    }
    is_mended
}

/// Puts the only chain there is at the end of the picture.
pub(super) fn place_at_end(layout: &Layout, mcus: &Mcus, chain: Chain, coefficients: &mut Coefficients) {
    let edges = Edges::new(layout, mcus, coefficients);
    let total = layout.mcus_x * layout.mcus_y;
    let mut canvas = Canvas {
        layout,
        edges: &edges,
        slots: vec![None; total],
        offsets: Vec::new(),
    };
    canvas.put(
        chain,
        total - chain.count,
        black_offsets(&edges, chain, coefficients.comps.len()),
    );
    write(&canvas, mcus, coefficients);
}

/// Nothing above the chain tells its brightness, but nearly every picture has something black: the darkest samples become that, and their colour gray.
fn black_offsets(edges: &Edges, chain: Chain, components: usize) -> Offsets {
    /// One MCU in so many counts as dark, and one in so many may be beyond the range.
    const DARK: usize = 50;
    const OUTLIERS: usize = 200;
    const BLACK: i32 = -126;
    const WHITE: i32 = 127;
    let of_component = |mcu: usize, component: usize| {
        let groups = edges.top(mcu).as_chunks::<SIDE>().0.iter().zip(&edges.components);
        groups
            .filter(move |&(_, &of)| of == component)
            .flat_map(|(samples, _)| samples.iter().map(|&sample| i32::from(sample)))
    };
    let mean = |mcu: usize, component: usize| {
        let (sum, count) = of_component(mcu, component).fold((0, 0), |(sum, count), sample| (sum + sample, count + 1));
        sum / count.max(1)
    };
    let mut mcus: Vec<usize> = (chain.first..chain.first + chain.count).collect();
    let mut offsets = Offsets::default();
    mcus.sort_by_cached_key(|&mcu| mean(mcu, 0));
    let lowest = |mcu: usize| of_component(mcu, 0).min().unwrap_or(0);
    let highest = |mcu: usize| of_component(mcu, 0).max().unwrap_or(0);
    let outliers = mcus.len() / OUTLIERS;
    let mut lows: Vec<i32> = mcus.iter().map(|&mcu| lowest(mcu)).collect();
    let mut highs: Vec<i32> = mcus.iter().map(|&mcu| highest(mcu)).collect();
    let (low, high) = (
        *lows.select_nth_unstable(outliers).1,
        *highs.select_nth_unstable(mcus.len() - 1 - outliers).1,
    );
    offsets[0] = if high - low > WHITE - BLACK {
        -i32::midpoint(low, high)
    } else {
        BLACK - low
    };
    let dark = &mcus[..mcus.len().div_ceil(DARK)];
    for (component, offset) in offsets.iter_mut().enumerate().take(components).skip(1) {
        let mut colours: Vec<i32> = dark.iter().map(|&mcu| mean(mcu, component)).collect();
        *offset = -median(&mut colours);
    }
    offsets
}

impl Canvas<'_> {
    fn total(&self) -> usize {
        self.slots.len()
    }

    /// The usual difference between MCUs of a chain that begins with the picture.
    fn put_start(&mut self, start: Chain) -> i32 {
        self.slots.fill(None);
        self.offsets.clear();
        let count = start.count.min(self.total());
        self.put(Chain { first: 0, count }, 0, Offsets::default());
        let mut usual: Vec<i32> = (0..count)
            .filter_map(|n| self.difference(n, &Offsets::default(), n))
            .collect();
        median(&mut usual)
    }

    /// Where the noise in front of `end` begins, which was read before the fault was noticed.
    fn trimmed_end(&self, end: usize, usual: i32) -> usize {
        let from = end.saturating_sub(SEAM_MCUS);
        let tail = (from..end).map(|at| {
            self.slots[at]
                .and_then(|slot| self.difference(slot.mcu, &self.offsets[slot.chain], at))
                .unwrap_or(usual)
        });
        from + noise_from(tail, usual)
    }

    fn trim_tail(&mut self, end: usize, usual: i32) {
        let clean = self.trimmed_end(end, usual);
        self.slots[clean..end].fill(None);
    }

    /// Puts a chain without the noise at its start that happened to be read.
    fn put_trimmed(&mut self, chain: Chain, at: usize, offsets: Offsets, usual: i32) {
        let head: Vec<i32> = (0..chain.count.min(SEAM_MCUS))
            .map(|n| self.difference(chain.first + n, &offsets, at + n).unwrap_or(usual))
            .collect();
        let skipped = head.len() - noise_from(head.into_iter().rev(), usual);
        let kept = Chain {
            first: chain.first + skipped,
            count: chain.count - skipped,
        };
        self.put(kept, at + skipped, offsets);
    }

    /// All was read as one chain, but not with the right number of MCUs: the end of the picture belongs to the end of the chain, so only the place of the damage has to be found, where the row behind it gains most from being moved.
    fn place_around_one_seam(&mut self, whole: Chain) -> bool {
        let total = self.total();
        let usual = self.put_start(whole);
        let Some(contrast) = Contrast::new(self.edges, whole, self.layout.mcus_x) else {
            return false;
        };
        let part = |seam: usize| Chain {
            first: seam,
            count: whole.count - seam,
        };
        let mut seams: Vec<usize> = contrast
            .faint()
            .filter(|&seam| seam < total && part(seam).count <= total)
            .collect();
        if seams.len() > MOST_FITS {
            seams.sort_unstable_by_key(|&seam| core::cmp::Reverse(contrast.of(seam)));
            seams.truncate(MOST_FITS);
        }
        let best = seams
            .into_iter()
            .filter_map(|seam| {
                let at = total - part(seam).count;
                let (stay, fit) = (self.stay(part(seam), seam)?, self.fit(part(seam), at, seam)?);
                gains(fit.cost, stay).then_some((seam, at, fit, stay))
            })
            .min_by_key(|(_, _, fit, stay)| fit.cost - stay);
        let Some((seam, at, fit, _)) = best else {
            return false;
        };
        let end = seam.min(total);
        self.slots[end..].fill(None);
        self.trim_tail(end, usual);
        self.put_trimmed(part(seam), at, fit.offsets, usual);
        true
    }

    /// The cost when `chain` goes on at `at` like the MCUs above it.
    fn stay(&self, chain: Chain, at: usize) -> Option<i32> {
        let count = chain.count.min(self.layout.mcus_x).min(self.total().checked_sub(at)?);
        let (mut sum, mut samples) = (0, 0);
        for n in 0..count {
            let Some(slot) = self.above(at + n, at) else { continue };
            let base = &self.offsets[slot.chain];
            let pairs = self.edges.top(chain.first + n).iter().zip(self.edges.bottom(slot.mcu));
            for ((&t, &b), component) in pairs.zip(self.edges.components.iter().flat_map(|&c| [c; SIDE])) {
                let previous = self.offsets.last().map_or(0, |offsets| offsets[component]);
                sum += (i32::from(t) + previous - i32::from(b) - base[component])
                    .abs()
                    .min(MOST_DIFFERENCE);
            }
            samples += self.edges.width as i32;
        }
        (samples > 0).then(|| (i64::from(sum) * i64::from(COST_SCALE) / i64::from(samples)) as i32)
    }

    /// Whether the brightness changes by `offsets` between two neighbours around the start of `chain`, which is at `at`. Without that the row behind it differs because the picture does.
    fn has_jump(&self, chain: Chain, at: usize, offsets: &Offsets) -> bool {
        let previous = self.offsets.last().copied().unwrap_or_default();
        let change: Offsets = core::array::from_fn(|component| offsets[component] - previous[component]);
        if change.iter().all(|change| change.abs() < LEAST_JUMP) {
            return false;
        }
        let near = JUMP_MCUS.min(chain.first - 1).min(at);
        (0..=2 * near).any(|n| {
            let (mcu, place) = (chain.first + n - near, at + n - near);
            if place.is_multiple_of(self.layout.mcus_x) || mcu >= chain.first + chain.count {
                return false;
            }
            let jump = self.edges.jump(mcu);
            (0..self.layout.quant.len()).all(|component| {
                (jump[component] + change[component]).abs() <= (change[component].abs() / 3).max(LEAST_JUMP)
            })
        })
    }

    fn place_all(&mut self, chains: &[Chain], has_end: bool) -> bool {
        let total = self.total();
        let least = LEAST_MCUS.max(self.layout.mcus_x / 2);
        let pieces: Vec<Chain> = chains
            .iter()
            .enumerate()
            .filter(|&(n, chain)| {
                n == 0 || chain.count >= least || (n + 1 == chains.len() && chain.count >= LEAST_MCUS)
            })
            .flat_map(|(_, &chain)| seams::split(self.edges, chain, self.layout.mcus_x))
            .collect();
        let [start, others @ ..] = &pieces[..] else {
            return false;
        };
        let usual = self.put_start(*start);
        let mut end = start.count.min(total);
        let mut before = *start;
        let mut is_mended = false;
        let mut fits_left = MOST_FITS;
        for (n, &chain) in others.iter().enumerate() {
            let is_last = n + 1 == others.len();
            let goes_on = before.first + before.count == chain.first && !chains.iter().any(|c| c.first == chain.first);
            before = chain;
            let anchor = (is_last && has_end).then(|| total.checked_sub(chain.count)).flatten();
            let rest: usize = others[n..].iter().map(|c| c.count).sum();
            let stay = goes_on.then(|| self.stay(chain, end)).flatten();
            let clean = self.trimmed_end(end, usual);
            let fit = if let Some(at) = anchor {
                self.fit(chain, at, clean).map(|fit| (at, fit))
            } else {
                let places = clean..=total.saturating_sub(rest).max(clean);
                let tried = places.clone().count().min(fits_left);
                fits_left -= tried;
                places
                    .take(tried)
                    .filter_map(|at| Some((at, self.fit(chain, at, at)?)))
                    .min_by_key(|(_, fit)| fit.cost)
            };
            if let Some(stay) = stay {
                let here = self.fit(chain, end, end);
                let is_moved = |(at, fit): &(usize, Fit)| {
                    *at != end
                        && here.as_ref().is_none_or(|here| gains(fit.cost, here.cost))
                        && self.has_jump(chain, end, &fit.offsets)
                };
                let is_seam = fit.as_ref().is_some_and(is_moved)
                    || here
                        .as_ref()
                        .is_some_and(|here| gains(here.cost, stay) && self.has_jump(chain, end, &here.offsets));
                if !is_seam {
                    let offsets = self.offsets.last().copied().unwrap_or_default();
                    self.put(chain, end, offsets);
                    end = (end + chain.count).min(total);
                    continue;
                }
            }
            let Some((at, fit)) = fit else { continue };
            self.trim_tail(end, usual);
            self.put_trimmed(chain, at, fit.offsets, usual);
            end = (at + chain.count).min(total);
            is_mended = true;
        }
        is_mended
    }
}

fn write(canvas: &Canvas<'_>, mcus: &Mcus, coefficients: &mut Coefficients) {
    let layout = canvas.layout;
    for (at, slot) in canvas.slots.iter().enumerate() {
        let (my, mx) = (at / layout.mcus_x, at % layout.mcus_x);
        for (n, kind) in layout.kinds.iter().enumerate() {
            let component = &mut coefficients.comps[kind.component];
            let place = (my * component.v + kind.at.1) * component.blocks_w + mx * component.h + kind.at.0;
            let Some(slot) = slot else {
                component.blocks[place] = [0; 64];
                continue;
            };
            let index = slot.mcu * layout.kinds.len() + n;
            let step = i32::from(layout.quant[kind.quant][0]).max(1);
            let offset = canvas.offsets[slot.chain][kind.component] * SIDE as i32;
            let steps = (offset + offset.signum() * step / 2) / step;
            let mut block = mcus.blocks[index];
            block[0] = (mcus.dc[index] + steps).clamp(-MOST_DC, MOST_DC) as i16;
            component.blocks[place] = block;
        }
    }
}

/// The largest DC value whose differences an encoder of 8 bits can write.
const MOST_DC: i32 = 1023;
