//! Single wrong bits of a frame put right.
//!
//! One makes noise of everything behind it, so it is the bit in front of the fault without which the data speaks for a picture again. The
//! exponential of that evidence is 1 on average for noise, so it gets as high as `e^x` by chance in one of `e^x` cases at most.

use super::{
    ArithmeticDecoder, PreviousMacroBlock, Vp8Decoder,
    arithmetic_decoder::Mark,
    faults::{LEAST_DOUBT_AT_GAP, Loss, MAX_PARTITIONS, Step},
};
use crate::prelude::*;

/// Evidence behind a changed bit with which it is the right one, next to the thousands that are tried.
const ACCEPTED: f32 = 25.0;
/// The same when the data ends with the picture as well.
const ACCEPTED_AT_END: f32 = 14.0;
/// How much more speaks for a bit than for the next best one when it is certain. Signs have even chances, so that evidence does not tell
/// bits apart that only change these.
const CERTAIN: f32 = 7.0;
/// With more bits that may be the wrong one, each is a mere guess.
const MAX_RIVALS: usize = 3;
/// How far the evidence for a bit may fall below its best, or below [`LEAST_SHARE`] of what the macroblocks in front of the fault had, before
/// its trial ends.
const REJECTED: f32 = 12.0;
const LEAST_SHARE: f32 = 0.1;
/// A fault can be at every place whose evidence is that much below the best one.
const PLACE_DOUBT: f32 = 10.0;
const MAX_WINDOW_BYTES: usize = 768;
const MAX_WINDOW_BLOCKS: usize = 512;
/// Macroblocks in front of the window, as the decoder loads some bytes ahead.
const LEAD: usize = 8;
const MAX_BITS: usize = 256;
/// Macroblocks that may be read in all, some seconds.
const MAX_STEPS: usize = 1 << 19;
/// The least evidence of a macroblock that the length of a comparison is taken from.
const LEAST_RATE: f32 = 0.05;
const FRAME_HEADER_LEN: usize = 10;
const PARTITION_SIZE_LEN: usize = 3;

/// The part of a frame that a wrong bit is searched for in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Modes,
    Tokens(usize),
}

struct Checkpoint {
    index: usize,
    modes: Mark,
    tokens: Vec<Mark>,
    top: Vec<PreviousMacroBlock>,
    left: PreviousMacroBlock,
}

type Decoder<'a> = Vp8Decoder<&'a [u8]>;

impl Decoder<'_> {
    fn checkpoint(&self, index: usize) -> Checkpoint {
        Checkpoint {
            index,
            modes: self.b.mark(),
            tokens: self.partitions[..usize::from(self.num_partitions)]
                .iter()
                .map(ArithmeticDecoder::mark)
                .collect(),
            top: self.top.clone(),
            left: self.left,
        }
    }

    fn return_to(&mut self, checkpoint: &Checkpoint) {
        self.b.return_to(&checkpoint.modes);
        for (partition, mark) in self.partitions.iter_mut().zip(&checkpoint.tokens) {
            partition.return_to(mark);
        }
        self.top.copy_from_slice(&checkpoint.top);
        self.left = checkpoint.left;
    }

    fn part(&mut self, part: Part) -> &mut ArithmeticDecoder {
        match part {
            Part::Modes => &mut self.b,
            Part::Tokens(p) => &mut self.partitions[p],
        }
    }

    /// How much the data speaks for a picture from `byte` of `part` on, when that is enough. `steps` counts down what may be read.
    fn evidence_behind(
        &mut self,
        part: Part,
        byte: usize,
        from: usize,
        trial: &Trial,
        steps: &mut usize,
    ) -> Option<f32> {
        let (mut sum, mut best) = (0.0_f32, 0.0_f32);
        let mut expected = 0.0;
        self.part(part).count_behind(byte);
        for index in from..self.count() {
            *steps = steps.checked_sub(1)?;
            let step = self.step(index, true)?;
            let gain = match (part, step.tokens) {
                (Part::Modes, Some(tokens)) => step.modes + tokens,
                (Part::Tokens(p), _) if p != self.partition_of(index) => continue,
                (Part::Tokens(_), Some(tokens)) => tokens,
                (_, None) => return None,
            };
            if self.part(part).consumed_bytes() <= byte {
                continue;
            }
            sum += gain;
            best = best.max(sum);
            expected += trial.rate;
            if sum >= ACCEPTED {
                return Some(sum);
            }
            if sum < best - REJECTED || sum < expected - REJECTED {
                return None;
            }
        }
        (sum >= ACCEPTED_AT_END && self.part(part).unused_bytes() <= trial.flush_bytes).then_some(sum)
    }

    /// The evidence of the macroblocks in `range`, of which the decoder is at the first one.
    fn total(&mut self, range: core::ops::Range<usize>) -> f32 {
        let mut sum = 0.0;
        for index in range {
            match self.step(index, true) {
                Some(Step {
                    modes,
                    tokens: Some(tokens),
                }) => sum += modes + tokens,
                _ => break,
            }
        }
        sum
    }
}

/// What ends the trial of a bit.
struct Trial {
    /// Evidence of a macroblock that is expected at least.
    rate: f32,
    flush_bytes: usize,
}

/// The macroblocks at whose data the fault can be, and the most likely one.
struct Places {
    first: usize,
    best: usize,
    last: usize,
    /// The evidence of a macroblock in front of them.
    rate: f32,
    /// What speaks against the data behind the most likely one.
    doubt: f32,
}

impl Places {
    fn new(evidence: impl Iterator<Item = f32>) -> Option<Self> {
        let sums: Vec<f32> = core::iter::once(0.0)
            .chain(evidence.scan(0.0, |sum, evidence| {
                *sum += evidence;
                Some(*sum)
            }))
            .collect();
        let best = (0..sums.len()).max_by(|&a, &b| sums[a].total_cmp(&sums[b]))?;
        let is_likely = |&place: &usize| sums[place] >= sums[best] - PLACE_DOUBT;
        let rate = sums[best] / best.max(1) as f32;
        Some(Self {
            rate,
            doubt: sums[best] - sums[sums.len() - 1],
            first: (0..=best).find(is_likely)?.max(best.saturating_sub(MAX_WINDOW_BLOCKS)),
            best,
            last: (best..sums.len()).rev().find(is_likely)?.min(best + MAX_WINDOW_BLOCKS),
        })
    }

    /// The same by the numbers that `index` gives the places.
    fn map(self, index: impl Fn(usize) -> usize) -> Self {
        Self {
            first: index(self.first),
            best: index(self.best),
            last: index(self.last),
            rate: self.rate,
            doubt: self.doubt,
        }
    }
}

/// A bit of a part that may be wrong.
#[derive(Debug, Clone, Copy)]
struct Candidate {
    /// What speaks for the picture that it gives.
    evidence: f32,
    byte: usize,
    mask: u8,
}

/// The bit of `part` that is wrong, and whether no other one can be.
fn wrong_bit(
    data: &[u8],
    part: Part,
    places: &Places,
    flush_bytes: usize,
    steps: &mut usize,
) -> Option<(Candidate, bool)> {
    let mut decoder = Decoder::traced(data).ok()?;
    let start = places.first.saturating_sub(LEAD);
    let mut checkpoints = Vec::new();
    let (mut first, mut best, mut last) = (None, None, 0);
    for index in 0..=places.last.min(decoder.count() - 1) {
        let consumed = decoder.part(part).consumed_bytes();
        if index >= start {
            checkpoints.push((decoder.part(part).loaded_bytes(), decoder.checkpoint(index)));
        }
        if index >= places.first {
            first = first.or(Some(consumed.saturating_sub(1)));
        }
        if index >= places.best {
            best = best.or(Some(consumed));
        }
        last = consumed;
        if decoder.step(index, true).is_none_or(|step| step.tokens.is_none()) {
            break;
        }
        last = last.max(decoder.part(part).consumed_bytes());
    }
    let (first, best) = (first?, best?);
    let mut bytes: Vec<usize> = (first..=last).collect();
    bytes.sort_by_key(|byte| byte.abs_diff(best));
    bytes.truncate(MAX_WINDOW_BYTES);
    let trial = Trial {
        rate: places.rate * LEAST_SHARE,
        flush_bytes,
    };
    let (_, common) = checkpoints.first()?;
    let end = places.last + (2.0 * ACCEPTED / places.rate.max(LEAST_RATE)) as usize;
    let mut found: Vec<Candidate> = Vec::new();
    for byte in bytes {
        let at = checkpoints.partition_point(|(loaded, _)| *loaded <= byte);
        let Some((_, checkpoint)) = at.checked_sub(1).and_then(|at| checkpoints.get(at)) else {
            continue;
        };
        for bit in 0..u8::BITS {
            let mask = 1 << bit;
            if !decoder.part(part).flip(byte, mask) {
                continue;
            }
            decoder.return_to(checkpoint);
            if decoder
                .evidence_behind(part, byte, checkpoint.index, &trial, steps)
                .is_some()
            {
                decoder.return_to(common);
                decoder.part(part).count_behind(0);
                found.push(Candidate {
                    evidence: decoder.total(common.index..end.min(decoder.count())),
                    byte,
                    mask,
                });
            }
            decoder.part(part).flip(byte, mask);
        }
    }
    found.sort_by(|a, b| b.evidence.total_cmp(&a.evidence));
    let &best = found.first()?;
    let rivals = found[1..]
        .iter()
        .take_while(|other| other.evidence > best.evidence - CERTAIN)
        .count();
    (rivals <= MAX_RIVALS).then_some((best, rivals == 0))
}

/// Where the data of `part` starts.
fn start_of(data: &[u8], part: Part, partitions: usize) -> Option<usize> {
    let size =
        |at: usize| Some(u32::from_le_bytes([*data.get(at)?, *data.get(at + 1)?, *data.get(at + 2)?, 0]) as usize);
    let Part::Tokens(p) = part else {
        return Some(FRAME_HEADER_LEN);
    };
    let sizes = FRAME_HEADER_LEN + (size(0)? >> 5);
    (0..p).try_fold(sizes + (partitions - 1) * PARTITION_SIZE_LEN, |at, p| {
        Some(at + size(sizes + p * PARTITION_SIZE_LEN)?)
    })
}

/// A frame without the wrong bits that were found.
pub(crate) struct Corrected {
    pub(crate) data: Vec<u8>,
    /// Whether another bit could have been the wrong one. The picture then differs in some blocks.
    pub(crate) is_certain: bool,
}

/// `None` when no wrong bit is found. The frame can have other faults behind those that are.
pub(crate) fn corrected(data: &[u8], flush_bytes: usize) -> Option<Corrected> {
    let mut data = data.to_vec();
    let mut is_certain = true;
    let mut last_place = None;
    let mut steps = MAX_STEPS;
    for _ in 0..MAX_BITS {
        let mut decoder = Decoder::traced(&data).ok()?;
        let evidence = decoder.walk();
        let loss = decoder.loss(&evidence, flush_bytes);
        let (columns, count) = (decoder.columns(), decoder.count());
        let partitions = evidence.tokens.len();
        let found = parts_by_loss(&loss, count, partitions).into_iter().find_map(|part| {
            let places = match part {
                Part::Modes => Places::new(evidence.with_coefficients())?,
                Part::Tokens(p) => Places::new(evidence.tokens[p].iter().copied())?
                    .map(|place| (p + place / columns * partitions) * columns + place % columns),
            };
            if decoder.part(part).has_gap() && places.doubt < LEAST_DOUBT_AT_GAP {
                return None;
            }
            // otherwise the last change was none for the better
            if last_place.is_some_and(|last| places.best <= last) {
                return None;
            }
            let (bit, is_certain) = wrong_bit(&data, part, &places, flush_bytes, &mut steps)?;
            Some((part, places.best, bit, is_certain))
        });
        let Some((part, place, bit, is_only)) = found else {
            break;
        };
        let at = start_of(&data, part, partitions)? + bit.byte;
        *data.get_mut(at)? ^= bit.mask;
        last_place = Some(place);
        is_certain &= is_only;
    }
    last_place.map(|_| Corrected { data, is_certain })
}

/// The damaged parts, that with the first fault in front. The coefficients end with the modes, so these come first when both end together.
fn parts_by_loss(loss: &Loss, count: usize, partitions: usize) -> Vec<Part> {
    const TOGETHER: usize = 16;
    let modes = (loss.modes.saturating_sub(TOGETHER), loss.modes < count, Part::Modes);
    let tokens = (0..partitions.min(MAX_PARTITIONS)).map(|p| (loss.tokens[p], loss.tokens[p] < count, Part::Tokens(p)));
    let mut parts: Vec<_> = core::iter::once(modes).chain(tokens).filter(|part| part.1).collect();
    parts.sort_by_key(|part| part.0);
    parts.into_iter().map(|part| part.2).collect()
}
