//! Which part of the pictures is encoded, and in which size.

use super::{Source, TranscodeOptions};
use crate::{
    ColorChange,
    encode::{self, Deinterlacer, EncoderInfo, NoiseFilter, Sampling, Scaler},
    error::{Error, Result},
    media::{ColorInfo, Frame, HdrInfo, Matrix, Orientation, PixelAspect, VideoCodec},
    pictures::{Crop, PictureSize},
};

#[derive(Debug, Clone, Copy)]
pub(super) struct Shape {
    pub(super) crop: Option<Crop>,
    pub(super) size: PictureSize,
    pub(super) codec: VideoCodec,
    pub(super) for_old_players: bool,
    pub(super) keeps_chroma: bool,
    pub(super) to_standard_range: bool,
    /// Of the old video.
    pub(super) hdr: HdrInfo,
    /// Which field comes first in pictures that are to become progressive.
    pub(super) top_first: Option<bool>,
    /// Such pictures become two.
    pub(super) shows_both_fields: bool,
    /// Strength of the filter against noise.
    pub(super) noise_reduction: Option<f32>,
}

/// Brings all pictures of a video to the shape of the first one.
pub(super) struct Shaper {
    shape: Shape,
    is_turned: bool,
    target: Option<(u32, u32)>,
    kind: Option<Kind>,
    /// For pictures of these colours with so many bits.
    color_change: Option<(ColorInfo, u8, Option<ColorChange>)>,
    deinterlacer: Option<Deinterlacer>,
    /// The picture of the second field of the frame before.
    second: Option<Frame>,
    scaler: Option<Scaler>,
    noise_filter: Option<NoiseFilter>,
}

/// What the samples of the new pictures are.
#[derive(Debug, Clone, Copy)]
struct Kind {
    bit_depth: u8,
    sampling: Sampling,
    is_rgb: bool,
}

impl Shape {
    pub(super) const fn of(options: &TranscodeOptions, source: &Source) -> Self {
        Self {
            crop: options.crop,
            size: options.size,
            codec: options.codec,
            for_old_players: options.for_old_players,
            keeps_chroma: options.keeps_chroma,
            to_standard_range: options.to_standard_range,
            hdr: source.hdr,
            top_first: source.top_first,
            shows_both_fields: source.shows_both_fields,
            noise_reduction: options.noise_reduction,
        }
    }

    fn needs_even_size(&self) -> bool {
        EncoderInfo::of(self.codec).is_some_and(|info| info.needs_even_size)
    }

    fn kind(&self, old: &Frame) -> Kind {
        let Some(info) = EncoderInfo::of(self.codec) else {
            return Kind {
                bit_depth: old.bit_depth,
                sampling: Sampling::Yuv420,
                is_rgb: false,
            };
        };
        let bit_depth = info.bit_depth_for(old.bit_depth, self.for_old_players);
        let changes_colors = self.color_change(old.color, (old.bit_depth, bit_depth)).is_some();
        Kind {
            bit_depth,
            sampling: info.sampling_for(old.chroma, self.keeps_chroma, self.for_old_players),
            is_rgb: !changes_colors && info.keeps_rgb(old, self.for_old_players),
        }
    }

    /// How samples of these colours have to change, from and to so many bits.
    fn color_change(&self, old: ColorInfo, (old_depth, depth): (u8, u8)) -> Option<ColorChange> {
        const USUAL_DEPTH: u8 = 8;
        let tells_colors = !matches!(self.codec, VideoCodec::Vp8 | VideoCodec::Mjpeg);
        let matrix = if tells_colors { Matrix::Bt709 } else { Matrix::Bt601 };
        if old.is_high_dynamic_range() {
            let loses_bits = old_depth > USUAL_DEPTH && depth <= USUAL_DEPTH;
            let is_wanted = self.to_standard_range || self.for_old_players || loses_bits || !tells_colors;
            return ColorChange::to_standard_range(old, self.hdr, matrix, old_depth).filter(|_| is_wanted);
        }
        if tells_colors {
            return None;
        }
        ColorChange::to_matrix(old, matrix, old_depth)
    }

    fn target(&self, (width, height): (u32, u32), aspect: PixelAspect, is_turned: bool) -> (u32, u32) {
        let size = (width, height);
        if let Some(scaled) = self.size.scaled(size, aspect, is_turned) {
            return scaled;
        }
        let even = (width & !1, height & !1);
        match self.size {
            PictureSize::Same if self.needs_even_size() && width > 1 && height > 1 => even,
            PictureSize::Same => size,
            PictureSize::Within { .. } => {
                let (width, height) = if self.needs_even_size() { even } else { size };
                (width.max(2), height.max(2))
            }
        }
    }
}

impl Shaper {
    pub(super) fn new(shape: Shape, orientation: Orientation) -> Self {
        Self {
            shape,
            is_turned: orientation.is_on_side(),
            target: None,
            kind: None,
            color_change: None,
            deinterlacer: shape.top_first.map(Deinterlacer::new),
            second: None,
            scaler: None,
            noise_filter: shape.noise_reduction.map(NoiseFilter::new),
        }
    }

    /// `is_whole` when both fields were taken at the same time, so that nothing has to be made anew.
    pub(super) fn apply(&mut self, frame: &Frame, aspect: PixelAspect, is_whole: bool) -> Result<Frame> {
        if is_whole && let Some(deinterlacer) = &mut self.deinterlacer {
            deinterlacer.pass(frame);
            self.second = self.shape.shows_both_fields.then(|| frame.clone());
            return self.finished(frame, aspect);
        }
        let progressive = self.deinterlacer.as_mut().map(|deinterlacer| {
            let mut frame = frame.clone();
            if self.shape.shows_both_fields {
                self.second = Some(deinterlacer.apply_to_both(&mut frame));
            } else {
                deinterlacer.apply(&mut frame);
            }
            frame
        });
        self.finished(progressive.as_ref().unwrap_or(frame), aspect)
    }

    /// The picture of the second field of what [`apply`](Self::apply) got, once.
    pub(super) fn second_field(&mut self, aspect: PixelAspect) -> Result<Option<Frame>> {
        let second = self.second.take();
        second.map(|frame| self.finished(&frame, aspect)).transpose()
    }

    fn finished(&mut self, frame: &Frame, aspect: PixelAspect) -> Result<Frame> {
        let mut frame = self.in_size(frame, aspect)?;
        if let Some(filter) = &mut self.noise_filter {
            filter.apply(&mut frame);
        }
        Ok(frame)
    }

    fn in_colors(&mut self, frame: &Frame, kind: Kind) -> Frame {
        let Kind {
            bit_depth,
            sampling,
            is_rgb,
        } = kind;
        if is_rgb && frame.color.matrix == Matrix::Identity {
            return encode::to_bit_depth(frame, bit_depth);
        }
        let mut old = frame.color;
        if !old.is_high_dynamic_range() {
            old.matrix = frame.assumed_matrix();
        }
        let is_known = |(color, depth, _): &(ColorInfo, u8, _)| (*color, *depth) == (old, frame.bit_depth);
        if !self.color_change.as_ref().is_some_and(is_known) {
            let change = self.shape.color_change(old, (frame.bit_depth, bit_depth));
            self.color_change = Some((old, frame.bit_depth, change));
        }
        if let Some((.., Some(change))) = &self.color_change {
            return change.apply(&encode::to_sampling(frame, frame.bit_depth, sampling), bit_depth);
        }
        let mut frame = encode::to_sampling(frame, bit_depth, sampling);
        // players guess it from the size, which may change
        frame.color.matrix = frame.assumed_matrix();
        frame
    }

    fn in_size(&mut self, frame: &Frame, aspect: PixelAspect) -> Result<Frame> {
        let shape = self.shape;
        let kind = *self.kind.get_or_insert_with(|| shape.kind(frame));
        let mut frame = self.in_colors(frame, kind);
        if let Some(crop) = self.shape.crop {
            let inside = crop.within(frame.width, frame.height);
            let inside = inside.ok_or_else(|| Error::Unsupported("a crop outside of the picture".to_owned()))?;
            frame = encode::crop(&frame, (inside.left, inside.top), (inside.width, inside.height));
        }
        let size = (frame.width, frame.height);
        let is_turned = self.is_turned;
        let target = *self.target.get_or_insert_with(|| shape.target(size, aspect, is_turned));
        if size == target {
            return Ok(frame);
        }
        // only the odd row or column is too much
        if (size.0 & !1, size.1 & !1) == target {
            return Ok(encode::crop_to_even(&frame));
        }
        let scaler = match &mut self.scaler {
            Some(scaler) if scaler.sizes() == (size, target) => scaler,
            other => other.insert(Scaler::with_chroma(size, target, frame.chroma)),
        };
        Ok(scaler.scale(frame))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(within: (u32, u32), size: (u32, u32), aspect: PixelAspect, is_turned: bool) -> (u32, u32) {
        let shape = Shape {
            crop: None,
            size: PictureSize::Within {
                width: within.0,
                height: within.1,
            },
            codec: VideoCodec::H264,
            for_old_players: false,
            keeps_chroma: false,
            to_standard_range: false,
            hdr: HdrInfo::default(),
            top_first: None,
            shows_both_fields: false,
            noise_reduction: None,
        };
        shape.target(size, aspect, is_turned)
    }

    #[test]
    fn sizes_on_the_screen() {
        let square = PixelAspect::SQUARE;
        assert_eq!(target((1280, 720), (1920, 1080), square, false), (1280, 720));
        assert_eq!(target((1280, 720), (1920, 800), square, false), (1280, 534));
        assert_eq!(target((1280, 720), (641, 481), square, false), (640, 480));
        // a phone held upright
        assert_eq!(target((720, 1280), (1920, 1080), square, true), (1280, 720));
        let wide = PixelAspect::new(2, 1).unwrap();
        assert_eq!(target((960, 1080), (960, 1080), wide, false), (480, 540));
        assert_eq!(target((1, 1), (1920, 1080), square, false), (2, 2));
    }
}
