//! Motion compensation of the macroblocks of progressive pictures.

use super::{
    compensation::{Filter, Request, Target, View, chroma_vector, predict as compensate},
    frame::{Coding, Kind},
    macroblock::{FORWARD, Prediction, SliceDecoder},
    motion::{Vector, combine},
    picture::MotionMode,
};

impl SliceDecoder<'_> {
    pub(super) const fn filter(&self) -> Filter {
        if matches!(self.picture.motion_mode, MotionMode::HalfBilinear) {
            Filter::Bilinear
        } else {
            Filter::Bicubic
        }
    }

    /// Interlaced frames ignore the setting.
    fn has_fast_chroma(&self) -> bool {
        self.tools.fast_chroma && self.picture.coding != Coding::InterlacedFrame
    }

    /// Luma of the current macroblock in quarter samples.
    pub(super) fn origin(&self) -> Vector {
        Vector::new(self.place.0 as i32 * 64, self.place.1 as i32 * 64)
    }

    /// Positions of the simple and main profile stay near the picture; the fraction is kept.
    pub(super) fn limit(&self, position: Vector, block: i32) -> Vector {
        if self.is_advanced() {
            return position;
        }
        let near = |value: i32, count: usize| (value >> 2).clamp(-block, count as i32 * block) * 4 + (value & 3);
        Vector::new(near(position.x, self.work.size.0), near(position.y, self.work.size.1))
    }

    /// Predicts from one vector in one or both directions.
    pub(super) fn compensate_one(&mut self, vectors: [Option<Vector>; 2]) {
        if !self.has_samples() {
            return;
        }
        let mut prediction = Prediction {
            luma: [0; 256],
            chroma: [[0; 64]; 2],
        };
        let mut averages = false;
        let is_bidirectional = self.picture.kind == Kind::Bidirectional;
        for (vector, view) in vectors.into_iter().zip(self.references.views) {
            let (Some(vector), Some(view)) = (vector, view) else {
                continue;
            };
            let origin = self.origin();
            let position = self.limit(origin.zip(vector, |a, b| a + b), 16);
            let request = Request {
                plane: 0,
                position,
                size: (16, 16),
                filter: self.filter(),
                rounds_down: self.rounds_down,
            };
            compensate(
                &view,
                request,
                &mut Target {
                    samples: &mut prediction.luma,
                    stride: 16,
                    averages,
                },
            );
            let used = if is_bidirectional {
                position.zip(origin, |a, b| a - b)
            } else {
                vector
            };
            let chroma = chroma_vector(used, self.has_fast_chroma());
            self.compensate_chroma(&view, chroma, is_bidirectional, averages, &mut prediction);
            averages = true;
        }
        self.put(&prediction);
    }

    pub(super) fn compensate_chroma(
        &mut self,
        view: &View<'_>,
        vector: Vector,
        is_limited: bool,
        averages: bool,
        prediction: &mut Prediction,
    ) {
        let origin = self.origin().map(|value| value / 2);
        let mut position = origin.zip(vector, |a, b| a + b);
        if !is_limited {
            position = self.limit(position, 8);
        }
        let index = self.index();
        self.work.macroblocks[index].chroma_vector = position.zip(origin, |a, b| a - b);
        for (plane, samples) in (1..).zip(&mut prediction.chroma) {
            let request = Request {
                plane,
                position,
                size: (8, 8),
                filter: Filter::Bilinear,
                rounds_down: self.rounds_down,
            };
            compensate(
                view,
                request,
                &mut Target {
                    samples,
                    stride: 8,
                    averages,
                },
            );
        }
    }

    /// Predicts the inter blocks each from its own vector and finds out about chroma.
    pub(super) fn compensate_four(&mut self, intra: &mut u8) {
        const CHROMA: u8 = 0b11_0000;
        let motion = self.work.motion[FORWARD].of_macroblock(self.place);
        let vectors: Vec<Vector> = motion
            .iter()
            .filter(|motion| !motion.is_intra)
            .map(|motion| motion.vector)
            .collect();
        let combined = combine(&vectors);
        if combined.is_none() {
            *intra |= CHROMA;
        }
        if !self.has_samples() {
            return;
        }
        let mut prediction = Prediction {
            luma: [0; 256],
            chroma: [[0; 64]; 2],
        };
        if let Some(view) = self.references.views[FORWARD] {
            for (block, motion) in motion.iter().enumerate().filter(|(_, motion)| !motion.is_intra) {
                let inner = Vector::new((block % 2 * 32) as i32, (block / 2 * 32) as i32);
                let origin = self.origin().zip(inner, |a, b| a + b);
                let position = self.limit(origin.zip(motion.vector, |a, b| a + b), 16);
                let request = Request {
                    plane: 0,
                    position,
                    size: (8, 8),
                    filter: self.filter(),
                    rounds_down: self.rounds_down,
                };
                let samples = &mut prediction.luma[block / 2 * 128 + block % 2 * 8..];
                compensate(
                    &view,
                    request,
                    &mut Target {
                        samples,
                        stride: 16,
                        averages: false,
                    },
                );
            }
            if let Some(vector) = combined {
                let vector = chroma_vector(vector, self.tools.fast_chroma);
                self.compensate_chroma(&view, vector, false, false, &mut prediction);
            }
        }
        self.put(&prediction);
    }

    /// Copies a predicted macroblock into the picture.
    pub(super) fn put(&mut self, prediction: &Prediction) {
        use crate::decoders::common::blocks::picture::put_prediction;
        let (x, y) = self.place;
        let [luma, chroma @ ..] = &mut *self.planes;
        put_prediction(luma, (16 * x, 16 * y), 16, &prediction.luma);
        for (plane, samples) in chroma.iter_mut().zip(&prediction.chroma) {
            put_prediction(plane, (8 * x, 8 * y), 8, samples);
        }
    }
}
