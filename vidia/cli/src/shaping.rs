//! Part, size and noise of pictures that are encoded one by one.

use vidia::{
    encode::{self, NoiseFilter, Scaler},
    media::{Frame, Orientation, PixelAspect, Track},
    pictures::{Crop, PictureSize},
};

pub(crate) struct Shaping {
    crop: Option<Crop>,
    size: PictureSize,
    noise_filter: Option<NoiseFilter>,
    /// For pictures of the size that the last one had.
    scaler: Option<Scaler>,
}

impl Shaping {
    pub(crate) fn new(crop: Option<Crop>, size: PictureSize, noise_reduction: Option<f32>) -> Self {
        Self {
            crop,
            size,
            noise_filter: noise_reduction.map(NoiseFilter::new),
            scaler: None,
        }
    }

    /// `None` when the crop lies outside of the picture.
    pub(crate) fn apply(&mut self, mut frame: Frame, track: &Track) -> Option<Frame> {
        let (aspect, orientation) = track
            .video()
            .map_or((PixelAspect::SQUARE, Orientation::UPRIGHT), |video| {
                (video.pixel_aspect_of(&frame), video.orientation)
            });
        if let Some(crop) = self.crop {
            let inside = crop.within(frame.width, frame.height)?;
            frame = encode::crop(&frame, (inside.left, inside.top), (inside.width, inside.height));
        }
        let size = (frame.width, frame.height);
        let is_turned = orientation.is_on_side();
        if let Some(target) = self.size.scaled(size, aspect, is_turned) {
            let scaler = match &mut self.scaler {
                Some(scaler) if scaler.sizes() == (size, target) => scaler,
                other => other.insert(Scaler::with_chroma(size, target, frame.chroma)),
            };
            frame = scaler.scale(frame);
        }
        if let Some(filter) = &mut self.noise_filter {
            filter.apply(&mut frame);
        }
        Some(frame)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use vidia::{Cancel, Limits, VideoReader};

    use super::*;

    #[test]
    fn pictures_are_cut_and_then_scaled() {
        let sample = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/corpus/mp4/audio_faststart.mp4");
        let data = fs::read(sample).unwrap();
        let mut reader = VideoReader::open(&data, Limits::default(), &Cancel::default()).unwrap();
        let (_, frame) = reader.next_frame().unwrap().unwrap();
        let track = reader.track().clone();
        let (width, height) = ((frame.width / 2) & !1, (frame.height / 2) & !1);
        let crop = Crop {
            left: 0,
            top: 0,
            width,
            height,
        };
        let within = PictureSize::Within {
            width: width / 2,
            height: u32::MAX,
        };
        let shaped = Shaping::new(Some(crop), within, Some(1.0))
            .apply(frame.clone(), &track)
            .unwrap();
        assert!(shaped.width <= width / 2 + 1 && shaped.height <= height / 2 + 1);
        let same = Shaping::new(None, PictureSize::Same, None)
            .apply(frame.clone(), &track)
            .unwrap();
        assert_eq!(same.planes, frame.planes);
        let outside = Crop {
            left: frame.width + 16,
            ..crop
        };
        assert!(
            Shaping::new(Some(outside), PictureSize::Same, None)
                .apply(frame, &track)
                .is_none()
        );
    }
}
