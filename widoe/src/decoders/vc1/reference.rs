//! Decoded pictures that later ones refer to.

use super::{
    compensation::View,
    frame::{Coding, FrameHeader},
    header::{Profile, Sequence, Tools},
    motion::Motion,
    picture::Intensity,
    range,
    workspace::Workspace,
};
use crate::decoders::common::{
    blocks::picture::{Plane, to_frame},
    media::{Chroma, Frame},
};

#[derive(Clone)]
pub(super) struct Reference {
    pub(super) planes: [Plane; 3],
    /// Macroblocks of the picture, or of one of its fields.
    pub(super) size: (usize, usize),
    pub(super) coding: Coding,
    /// Samples have half their range.
    is_reduced: bool,
    /// Vectors to the past, those of the bottom field in the second one.
    pub(super) motion: [Vec<Motion>; 2],
    /// Distance to the reference before it in frames, as fields tell it.
    pub(super) distance: u32,
}

const SIDE: usize = 16;

/// Size of frames in macroblocks; those of interlaced streams have an even number of rows.
pub(super) fn macroblocks(sequence: &Sequence, is_progressive: bool) -> (usize, usize) {
    let rows = (sequence.height as usize).div_ceil(SIDE);
    let rows = if is_progressive { rows } else { rows.next_multiple_of(2) };
    ((sequence.width as usize).div_ceil(SIDE), rows)
}

/// Pictures of 4:2:0.
pub(super) fn new_planes((columns, rows): (usize, usize), has_samples: bool) -> [Plane; 3] {
    // room for the interlaced pictures that may refer to it
    let rows = rows.next_multiple_of(2);
    let plane = if has_samples {
        Plane::new
    } else {
        Plane::without_samples
    };
    let chroma = || plane(columns * SIDE / 2, rows * SIDE / 2);
    [plane(columns * SIDE, rows * SIDE), chroma(), chroma()]
}

impl Reference {
    pub(super) const fn new(
        planes: [Plane; 3],
        header: &FrameHeader,
        motion: [Vec<Motion>; 2],
        size: (usize, usize),
    ) -> Self {
        Self {
            planes,
            size,
            coding: header.coding,
            is_reduced: header.range_reduced,
            motion,
            distance: header.reference_distance,
        }
    }

    /// Whether pictures of this many macroblocks can refer to it.
    pub(super) fn is_same_size(&self, size: (usize, usize)) -> bool {
        self.planes[0].width == size.0 * SIDE && self.planes[0].height == size.1.next_multiple_of(2) * SIDE
    }

    /// The same picture as one of its own, in which nothing moves.
    pub(super) fn repeated(&self) -> Self {
        let mut copy = self.clone();
        copy.motion.iter_mut().for_each(|motion| motion.fill(Motion::default()));
        copy
    }

    pub(super) const fn view(&self, sequence: &Sequence) -> View<'_> {
        View {
            planes: &self.planes,
            size: self.visible_size(sequence),
            first: 0,
            step: 1,
            keeps_parity: !matches!(self.coding, Coding::Progressive),
        }
    }

    /// Lines of one field, 0 for the top one.
    pub(super) const fn field(&self, sequence: &Sequence, parity: usize) -> View<'_> {
        View {
            first: parity,
            step: 2,
            ..self.view(sequence)
        }
    }

    /// The part of the picture whose edge is repeated.
    pub(super) const fn visible_size(&self, sequence: &Sequence) -> (usize, usize) {
        if matches!(sequence.profile, Profile::Advanced) {
            (sequence.width as usize, sequence.height as usize)
        } else {
            (self.size.0 * SIDE, self.size.1 * SIDE)
        }
    }

    pub(super) fn set_reduced(&mut self, is_reduced: bool) {
        if self.is_reduced != is_reduced {
            range::reduce(&mut self.planes, is_reduced);
            self.is_reduced = is_reduced;
        }
    }

    /// Of the top and the bottom field.
    pub(super) fn change_intensity(&mut self, intensities: [Option<Intensity>; 2]) {
        match intensities {
            [Some(top), Some(bottom)] if top == bottom => range::change_intensity(&mut self.planes, top, (0, 1)),
            _ => {
                for (first, intensity) in intensities.into_iter().enumerate() {
                    if let Some(intensity) = intensity {
                        range::change_intensity(&mut self.planes, intensity, (first, 2));
                    }
                }
            }
        }
    }

    /// Fills in for the macroblocks that were not decoded. Every `step`th line from `first` on is one of the picture.
    pub(super) fn conceal(
        &self,
        planes: &mut [Plane; 3],
        work: &Workspace,
        (columns, _): (usize, usize),
        (first, step): (usize, usize),
    ) {
        for (index, _) in work.done.iter().enumerate().filter(|&(_, &done)| !done) {
            let (x, y) = (index % columns, index / columns);
            for ((plane, from), side) in planes.iter_mut().zip(&self.planes).zip([SIDE, SIDE / 2, SIDE / 2]) {
                for line in y * side..(y + 1) * side {
                    let range = |line: usize| line * plane.width + x * side..line * plane.width + (x + 1) * side;
                    let (to, from) = (range(line), from.samples.get(range(line * step + first)));
                    if let (Some(to), Some(from)) = (plane.samples.get_mut(to), from) {
                        to.copy_from_slice(from);
                    }
                }
            }
        }
    }

    /// As it is shown.
    pub(super) fn to_frame(&self, sequence: &Sequence, tools: &Tools) -> Frame {
        let size = (sequence.width, sequence.height);
        let show = |planes: &[Plane; 3]| Frame {
            pixel_aspect: sequence.pixel_aspect,
            ..to_frame(planes, size, Chroma::Yuv420, sequence.color)
        };
        let [luma, chroma] = tools.range_maps;
        if !self.is_reduced && luma.is_none() && chroma.is_none() {
            return show(&self.planes);
        }
        let mut planes = self.planes.clone();
        if self.is_reduced {
            range::reduce(&mut planes, false);
        }
        for (plane, factor) in planes.iter_mut().zip([luma, chroma, chroma]) {
            if let Some(factor) = factor {
                range::stretch(plane, factor);
            }
        }
        show(&planes)
    }
}
