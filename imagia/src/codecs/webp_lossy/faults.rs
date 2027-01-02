//! Where a damaged frame is read wrongly from: no decoder of VP8 notices it, and all show noise from there on, see [`crate::desync`].

use super::{
    ArithmeticDecoder, PreviousMacroBlock, Vp8Decoder,
    support::{DecodingError, Read},
};
use crate::{desync::intact_parts, prelude::*};

/// Of 1 to 3, measured on photographs with single wrong bits: with more, rows in front of the fault are lost.
const HABIT_STRENGTH: f32 = 1.0;
/// Evidence with which a partition that has all of its macroblocks counts as damaged, as other data may only follow it.
const LEAST_DOUBT: f32 = 8.0;
/// The same for what was read in front of data that is known to be overwritten, as a second fault is unlikely.
pub(super) const LEAST_DOUBT_AT_GAP: f32 = 20.0;
pub(super) const MAX_PARTITIONS: usize = 8;

/// The first macroblocks whose data is lost. Modes and coefficients lie apart, and the coefficients in up to eight partitions.
#[derive(Debug, Clone, Copy)]
pub(super) struct Loss {
    pub(super) modes: usize,
    pub(super) tokens: [usize; MAX_PARTITIONS],
}

/// What the data of a frame tells about its macroblocks, above zero where it speaks for a picture.
pub(super) struct Evidence {
    pub(super) modes: Vec<f32>,
    /// Of the macroblocks of each partition, which has every row whose number leaves its own.
    pub(super) tokens: Vec<Vec<f32>>,
    /// The same by macroblock.
    all_tokens: Vec<f32>,
}

/// What a macroblock tells.
#[derive(Clone, Copy)]
pub(super) struct Step {
    pub(super) modes: f32,
    /// `None` when its data is missing.
    pub(super) tokens: Option<f32>,
}

impl<R: Read> Vp8Decoder<R> {
    /// For a frame that is only read, without its picture.
    pub(super) fn traced(r: R) -> Result<Self, DecodingError> {
        let mut decoder = Self::new(r);
        decoder.partial = true;
        decoder.read_frame_header()?;
        decoder.b.trace(HABIT_STRENGTH);
        for partition in &mut decoder.partitions[..usize::from(decoder.num_partitions)] {
            partition.trace(HABIT_STRENGTH);
        }
        Ok(decoder)
    }

    pub(super) fn columns(&self) -> usize {
        usize::from(self.mbwidth)
    }

    pub(super) fn count(&self) -> usize {
        self.columns() * usize::from(self.mbheight)
    }

    pub(super) fn partition_of(&self, index: usize) -> usize {
        index / self.columns() % usize::from(self.num_partitions)
    }

    /// Reads the next macroblock; `None` when its modes are missing.
    pub(super) fn step(&mut self, index: usize, has_tokens: bool) -> Option<Step> {
        let (column, p) = (index % self.columns(), self.partition_of(index));
        if column == 0 {
            self.left = PreviousMacroBlock::default();
        }
        let mut block = self.read_macroblock_header(column).ok()?;
        if !self.b.is_within_data() {
            return None;
        }
        let modes = self.b.take_evidence();
        let mut is_read = has_tokens;
        if block.coeffs_skipped || !has_tokens {
            self.clear_complexity(&block, column);
        } else {
            is_read = self.read_residual_data(&mut block, column, p).is_ok() && self.partitions[p].is_within_data();
        }
        let tokens = is_read.then(|| self.partitions[p].take_evidence());
        Some(Step { modes, tokens })
    }

    pub(super) fn walk(&mut self) -> Evidence {
        let mut evidence = Evidence {
            modes: Vec::new(),
            tokens: vec![Vec::new(); usize::from(self.num_partitions)],
            all_tokens: Vec::new(),
        };
        let mut has_tokens = [true; MAX_PARTITIONS];
        let mut certain = [None; MAX_PARTITIONS];
        for index in 0..self.count() {
            let p = self.partition_of(index);
            let Some(step) = self.step(index, has_tokens[p]) else {
                break;
            };
            evidence.modes.push(step.modes);
            evidence.all_tokens.push(step.tokens.unwrap_or(0.0));
            has_tokens[p] = step.tokens.is_some();
            if certain[p].is_none() && self.partitions[p].is_behind_data() {
                certain[p] = Some(evidence.tokens[p].len());
            }
            evidence.tokens[p].extend(step.tokens);
        }
        for (p, tokens) in evidence.tokens.iter_mut().enumerate() {
            if !has_tokens[p] {
                tokens.truncate(certain[p].unwrap_or(tokens.len()));
            }
        }
        evidence
    }

    /// What is lost by the evidence of [`Self::walk`], after it.
    pub(super) fn loss(&self, evidence: &Evidence, flush_bytes: usize) -> Loss {
        let (columns, count) = (self.columns(), self.count());
        let partitions = usize::from(self.num_partitions);
        let fits = |bits: &ArithmeticDecoder| bits.unused_bytes() <= flush_bytes;
        let modes = if evidence.modes.len() == count && fits(&self.b) {
            count
        } else {
            let (read, doubt) = intact_parts(evidence.with_coefficients());
            let ends_at_gap = self.b.has_gap() && doubt < LEAST_DOUBT_AT_GAP;
            if ends_at_gap { evidence.modes.len() } else { read }
        };
        let mut tokens = [count; MAX_PARTITIONS];
        for (p, (lost, evidence)) in tokens.iter_mut().zip(&evidence.tokens).enumerate() {
            let (read, doubt) = intact_parts(evidence.iter().copied());
            let bits = &self.partitions[p];
            let total = (p..count / columns).step_by(partitions).count() * columns;
            if total == 0 {
                continue;
            }
            // the end of data that is read wrongly is hit by chance, and much more data may follow when something was added
            let may_be_whole = evidence.len() == total && (fits(bits) || bits.unused_bytes() > bits.len() / 2);
            let least_doubt = if bits.has_gap() { LEAST_DOUBT_AT_GAP } else { LEAST_DOUBT };
            if !may_be_whole || doubt >= least_doubt {
                let read = if evidence.len() < total && doubt < least_doubt {
                    // a cut or erased end tells the place by itself
                    evidence.len()
                } else {
                    // with data left over at least the last one is wrong
                    read.min(total - 1)
                };
                *lost = (p + read / columns * partitions) * columns + read % columns;
            }
        }
        Loss { modes, tokens }
    }

    pub(super) fn find_loss(r: R, flush_bytes: usize) -> Result<Loss, DecodingError> {
        let mut decoder = Self::traced(r)?;
        let evidence = decoder.walk();
        Ok(decoder.loss(&evidence, flush_bytes))
    }
}

impl Evidence {
    /// That of the modes together with that of all coefficients that can have been read with them.
    pub(super) fn with_coefficients(&self) -> impl Iterator<Item = f32> {
        let gains = self.all_tokens.iter().scan((0.0, 0.0), |(sum, best), evidence| {
            *sum += evidence;
            let gain = f32::max(*sum - *best, 0.0);
            *best += gain;
            Some(gain)
        });
        self.modes.iter().zip(gains).map(|(modes, gain)| modes + gain)
    }
}
