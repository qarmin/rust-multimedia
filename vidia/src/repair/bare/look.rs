//! Which of several sets of parameters is right when the pictures decode with all of them: some change nothing but the samples.

use super::{Source, decode_trial};
use crate::{
    decoders::common::roughness::{Component, distances, mean, roughness, share_cut_off, significance},
    error::Result,
    media::Frame,
    repair::RepairOptions,
};

/// Values by parts of the pictures, less of each is better.
#[derive(Default)]
struct Look {
    /// How badly blocks fit together.
    luma: Vec<f64>,
    chroma: Vec<f64>,
    /// Between pictures that follow each other: wrong samples add up until the next key picture.
    steps: Vec<f64>,
    /// Shares of the samples that are black or white, by pictures.
    cut_off: Vec<f64>,
}

/// The one whose pictures look best, the first one of those that look the same.
pub(super) fn best(sources: Vec<Source>, trial: &[u8], options: &RepairOptions) -> Result<Option<Source>> {
    if sources.len() < 2 {
        return Ok(sources.into_iter().next());
    }
    let mut best: Option<(Look, Source)> = None;
    for source in sources {
        let look = Look::of(trial, &source, options)?;
        let is_better = best.as_ref().is_none_or(|(best, _)| look.advantage(best) > 0.0);
        if is_better {
            best = Some((look, source));
        }
    }
    Ok(best.map(|(_, source)| source))
}

impl Look {
    fn of(trial: &[u8], source: &Source, options: &RepairOptions) -> Result<Self> {
        let mut look = Self::default();
        let mut before: Option<Frame> = None;
        let mut take = |frame: Frame| {
            // differences count in steps of 8 bits
            let scale = f64::from(1_u32 << frame.bit_depth.saturating_sub(8));
            look.luma.extend(roughness(&frame, Component::Luma));
            let chroma = roughness(&frame, Component::Chroma);
            look.chroma.extend(chroma.into_iter().map(|part| part / scale));
            look.cut_off.push(share_cut_off(&frame));
            if let Some(before) = &before {
                for plane in 0..frame.planes.len() {
                    let steps = distances(before, &frame, plane);
                    look.steps.extend(steps.into_iter().map(|step| step - scale.ln()));
                }
            }
            before = Some(frame);
        };
        decode_trial(trial, source, options, Some(&mut take))?;
        Ok(look)
    }

    /// By how many standard errors this one looks better than the other.
    fn advantage(&self, other: &Self) -> f64 {
        /// Standard errors for all samples that are cut off, as wrong ones have too much contrast.
        const CUT_OFF: f64 = 40.0;
        let measures = [
            (&self.luma, &other.luma),
            (&self.chroma, &other.chroma),
            (&self.steps, &other.steps),
        ];
        let measures = measures.map(|(own, other)| {
            let is_comparable = own.len() == other.len();
            let pairs = own.iter().zip(other).filter(|_| is_comparable);
            significance(pairs.map(|(own, other)| other - own))
        });
        measures.iter().sum::<f64>() + CUT_OFF * (mean(&other.cut_off) - mean(&self.cut_off))
    }
}
