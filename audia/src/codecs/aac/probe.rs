//! Finds out from the first frames what a stream of AAC sounds like, because HE-AAC often looks like AAC-LC from outside.

use alloc::boxed::Box;

use super::{AacDecoder, Decoder, Replicator, config::Extension};
use crate::{
    media::{Codec, Packet, Track},
    samples::{AudioBuffer, Channels},
};

pub(crate) struct Probe {
    /// The track as it would be with everything that may be added to the core.
    wanted: Track,
    decoder: AacDecoder,
    core_rate: u32,
    /// Rate of the output when it is already known.
    told_rate: Option<u32>,
    samples: AudioBuffer,
    /// Frames that were looked at.
    frames: usize,
    /// Those that are neither damaged nor silent.
    good: usize,
    /// Good ones that say something about high frequencies. One alone may be damaged without being noticed.
    replicated: usize,
    has_stereo: bool,
}

/// What is known before the first frame.
pub(crate) enum Start {
    /// The track is as it is described.
    Plain,
    Known(u32, Channels),
    Open(Box<Probe>),
}

impl Probe {
    /// Frames that show whether there is more than the core.
    const FRAMES: usize = 8;
    /// Frames until stereo has to begin. A stream of the conformance suite takes 109.
    const MOST_FRAMES: usize = 128;
    const LEAST_REPLICATED: usize = 2;

    /// `track` describes only the core.
    pub(crate) fn start(track: &Track) -> Start {
        if track.codec != Codec::Aac {
            return Start::Plain;
        }
        let wanted = Track {
            sample_rate: track.sample_rate.saturating_mul(2),
            channels: Channels::STEREO,
            ..track.clone()
        };
        let Ok(decoder) = AacDecoder::new_silent(&wanted) else {
            return Start::Plain;
        };
        let config = &decoder.layout.config;
        let mut told_rate = None;
        match config.extension {
            Extension::Absent => return Start::Plain,
            Extension::Untold => {}
            Extension::Replicated { sample_rate, is_stereo } => {
                // Nothing but these two is allowed.
                let doubled = config.sample_rate.saturating_mul(2);
                let rate = if sample_rate == config.sample_rate {
                    sample_rate
                } else {
                    doubled
                };
                told_rate = Some(rate);
                match is_stereo {
                    Some(true) if config.is_mono() => return Start::Known(rate, Channels::STEREO),
                    None if config.is_mono() => {}
                    _ => return Start::Known(rate, track.channels),
                }
            }
        }
        Start::Open(Box::new(Self {
            wanted,
            core_rate: decoder.layout.config.sample_rate,
            decoder,
            told_rate,
            samples: AudioBuffer::default(),
            frames: 0,
            good: 0,
            replicated: 0,
            has_stereo: false,
        }))
    }

    /// Looks at the next frame and returns whether more are needed.
    pub(crate) fn look(&mut self, packet: &Packet<'_>) -> bool {
        self.frames += 1;
        if self.decoder.decode(packet, &mut self.samples).is_err() {
            // What a damaged frame says about stereo must not stay.
            if let Ok(decoder) = AacDecoder::new_silent(&self.wanted) {
                self.decoder = decoder;
            }
            return self.frames < Self::MOST_FRAMES;
        }
        self.core_rate = self.decoder.layout.config.sample_rate;
        let is_mono = self.decoder.layout.config.is_mono();
        let is_replicated = self.replicators().any(Replicator::has_data);
        let has_stereo = is_mono && self.replicators().any(Replicator::has_stereo);
        if !is_replicated && self.decoder.layout.is_silent() {
            // Repairs put such frames in place of damaged ones, so they tell nothing.
            return self.frames < Self::MOST_FRAMES;
        }
        self.good += 1;
        self.replicated += usize::from(is_replicated);
        self.has_stereo |= has_stereo;
        if self.replicated == 0 && self.good >= Self::FRAMES {
            return false;
        }
        let has_seen_enough = self.has_stereo || !is_mono;
        let is_sure = self.replicated >= Self::LEAST_REPLICATED && self.is_replicated() && has_seen_enough;
        !is_sure && self.frames < Self::MOST_FRAMES
    }

    pub(crate) const fn has_seen_sound(&self) -> bool {
        self.good > 0
    }

    const fn is_replicated(&self) -> bool {
        self.replicated > 0 && 2 * self.replicated >= self.good
    }

    /// Sample rate and channels of the output when they differ from those of the core.
    pub(crate) fn finish(&self, track: &Track) -> Option<(u32, Channels)> {
        let doubled = self.core_rate.saturating_mul(2);
        let rate = self.told_rate.or(self.is_replicated().then_some(doubled))?;
        let channels = if self.has_stereo {
            Channels::STEREO
        } else {
            track.channels
        };
        Some((rate, channels))
    }

    fn replicators(&self) -> impl Iterator<Item = &Replicator> {
        let states = self.decoder.layout.states.iter();
        states.filter_map(|state| state.replicator.as_ref())
    }
}
