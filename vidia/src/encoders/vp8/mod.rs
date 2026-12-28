//! VP8, written from RFC 6386: key frames, and behind them frames predicted from the one before and from a golden one.
//! What a decoder shows is rebuilt with the transforms and the loop filter of `src/decoders/vp8`.

#![allow(
    clippy::indexing_slicing,
    clippy::many_single_char_names,
    clippy::allow_attributes,
    reason = "blocks of fixed sizes are indexed by positions computed from the picture size, which the encoder checks, and never from the data of a file"
)]

mod canvas;
mod filter;
mod frame;
mod halves;
mod intra;
mod macroblock;
mod modes;
mod motion;
mod reference;
mod residual;
mod tokens;
mod transform;
mod vectors;

use std::{collections::VecDeque, sync::Arc};

use self::{
    frame::{Coded, FrameKind, Habits},
    macroblock::{Effort, References},
    reference::{Picture, Refinement},
    residual::index_of_qp,
};
use crate::encoders::common::{
    Codec, EncodedPacket, EncoderConfig, Error, Frame, RateControl, Result, Speed, VideoEncoder, check_frame,
    code_near_share,
};

/// Key frames are coded this many steps of the H.264 quantiser finer than the others, which inherit their quality.
const KEY_QP_DROP: f64 = 10.0;
/// Every frame of this distance is coded finer and becomes the golden one, which later frames can refer to besides the last.
const GOLDEN_DISTANCE: u32 = 12;
const GOLDEN_QP_DROP: f64 = 4.0;
/// How many times as large as another a key frame is expected to be.
const KEY_WEIGHT: f64 = 5.0;

/// What the next frame can be predicted from.
struct Before {
    picture: Arc<Picture>,
    golden: Arc<Picture>,
    habits: Habits,
}

pub struct Vp8Encoder {
    before: Option<Before>,
    since_key: u32,
    config: EncoderConfig,
    ready: VecDeque<EncodedPacket>,
    count: i64,
    rate: Option<RateControl>,
}

impl Vp8Encoder {
    pub fn new(config: EncoderConfig) -> Self {
        Self {
            before: None,
            since_key: 0,
            config,
            ready: VecDeque::new(),
            count: 0,
            rate: RateControl::of(&config, KEY_WEIGHT),
        }
    }
}

impl Vp8Encoder {
    const fn effort(&self) -> Effort {
        const FAR_OFF: f32 = 3.0;
        match self.config.speed {
            Speed::Fast => Effort {
                block_modes: 2,
                refinement: Refinement::Quick,
                divisions: 1,
                far_off: FAR_OFF,
            },
            Speed::Balanced => Effort {
                block_modes: 4,
                refinement: Refinement::Thorough,
                divisions: 2,
                far_off: FAR_OFF,
            },
            Speed::Slow => Effort {
                block_modes: modes::BLOCK_MODES.len(),
                refinement: Refinement::Thorough,
                divisions: 3,
                far_off: f32::INFINITY,
            },
        }
    }

    fn predicted(&mut self, source: &Picture) -> Option<Vec<u8>> {
        let mut before = self.before.take()?;
        if self.since_key >= self.config.keyframe_interval {
            return None;
        }
        let becomes_golden = self.since_key.is_multiple_of(GOLDEN_DISTANCE);
        let drop = if becomes_golden { GOLDEN_QP_DROP } else { 0.0 };
        let kind = FrameKind::Predicted {
            references: References {
                last: &before.picture,
                golden: (!Arc::ptr_eq(&before.picture, &before.golden)).then_some(&*before.golden),
            },
            becomes_golden,
        };
        let (Coded { data, picture }, habits) = self.coded(source, kind, &before.habits, drop)?;
        before.habits = habits;
        before.picture = Arc::new(picture.searched(self.config.threads));
        if becomes_golden {
            before.golden = Arc::clone(&before.picture);
        }
        self.before = Some(before);
        Some(data)
    }

    fn key(&mut self, frame: &Frame, source: &Picture) -> Result<Vec<u8>> {
        let kind = FrameKind::Key {
            width: frame.width,
            height: frame.height,
        };
        let (Coded { data, picture }, habits) = self
            .coded(source, kind, &Habits::new(), KEY_QP_DROP)
            .ok_or_else(|| Error::Unsupported("VP8 encoder: the picture is too large for a frame".to_owned()))?;
        let picture = Arc::new(picture.searched(self.config.threads));
        self.before = Some(Before {
            golden: Arc::clone(&picture),
            picture,
            habits,
        });
        self.since_key = 0;
        Ok(data)
    }

    /// The packet, coded `drop` steps of the H.264 quantiser finer than others, and the habits it leaves.
    fn coded(&mut self, source: &Picture, kind: FrameKind<'_>, before: &Habits, drop: f64) -> Option<(Coded, Habits)> {
        let (effort, threads) = (self.effort(), self.config.threads);
        let code = |qp: f64| {
            let mut habits = before.clone();
            let coded = frame::code(source, kind, &mut habits, index_of_qp(qp - drop), effort, threads)?;
            Some((coded, habits))
        };
        code_near_share(
            &mut self.rate,
            self.config.rate.quality().qp(),
            1,
            matches!(kind, FrameKind::Key { .. }),
            code,
            |coded: &Option<(Coded, _)>| coded.as_ref().map_or(0, |(coded, _)| coded.data.len()),
        )
    }
}

impl VideoEncoder for Vp8Encoder {
    fn codec(&self) -> Codec {
        Codec::Vp8
    }

    fn codec_config(&self) -> Vec<u8> {
        Vec::new()
    }

    fn send(&mut self, frame: &Frame) -> Result<()> {
        check_frame(frame, &self.config)?;
        let source = Picture::from_frame(frame);
        let (data, key) = match self.predicted(&source) {
            Some(data) => (data, false),
            None => (self.key(frame, &source)?, true),
        };
        self.since_key += 1;
        if let Some(rate) = &mut self.rate {
            rate.update(data.len(), key);
        }
        self.ready.push_back(EncodedPacket {
            pts: self.count,
            dts: self.count,
            key,
            data,
        });
        self.count += 1;
        Ok(())
    }

    fn receive(&mut self) -> Option<EncodedPacket> {
        self.ready.pop_front()
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
