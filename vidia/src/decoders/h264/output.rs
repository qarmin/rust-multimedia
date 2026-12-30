//! Frames in the order in which they are shown, clause C.4.

use std::{collections::VecDeque, sync::Arc};

use crate::decoders::{
    common::media::{Chroma, Frame, Plane},
    h264::{
        parameters::sequence::Sequence,
        picture::{FrameBuffer, Layout, Sample, Samples},
        slice_header::Parity,
    },
};

/// More frames than any stream keeps back.
const MAX_DEPTH: usize = 16;

pub(crate) struct Shown {
    pub(crate) buffer: Arc<FrameBuffer>,
    /// `PicOrderCnt`
    pub(crate) order: i32,
    pub(crate) pts: Option<i64>,
    /// The only field there is.
    pub(crate) only: Option<Parity>,
}

#[derive(Default)]
pub(crate) struct Output {
    waiting: Vec<Shown>,
    ready: VecDeque<Shown>,
    depth: usize,
    /// Order of the last frame that came out of `waiting`.
    last: Option<i32>,
}

impl Output {
    pub(crate) const fn set_depth(&mut self, depth: usize) {
        self.depth = depth;
    }

    /// Orders begin anew.
    pub(crate) fn restart(&mut self) {
        self.waiting.sort_by_key(|shown| shown.order);
        let shown = self.waiting.drain(..).filter(|shown| !shown.buffer.is_left_out());
        self.ready.extend(shown);
        self.last = None;
    }

    pub(crate) fn push(&mut self, shown: Shown) {
        if self.last.is_some_and(|last| shown.order < last) && self.depth < MAX_DEPTH {
            // the stream needs more than it announced
            self.depth += 1;
        }
        self.waiting.push(shown);
        while self.waiting.len() > self.depth {
            let first = (self.waiting.iter().enumerate())
                .min_by_key(|(_, shown)| shown.order)
                .map_or(0, |(index, _)| index);
            let shown = self.waiting.remove(first);
            self.last = Some(shown.order);
            if !shown.buffer.is_left_out() {
                self.ready.push_back(shown);
            }
        }
    }

    /// The next frame, unless it is still being decoded.
    pub(crate) fn take(&mut self) -> Option<Shown> {
        self.ready.pop_front_if(|shown| shown.buffer.is_finished())
    }
}

impl Shown {
    pub(crate) fn to_frame(&self) -> Frame {
        let sequence = &self.buffer.sequence;
        let chroma = sequence.format.chroma;
        let planes = match &self.buffer.samples {
            Samples::Narrow(components) => self.planes(components, sequence).map(Plane::U8),
            Samples::Wide(components) => self.planes(components, sequence).map(Plane::U16),
        };
        Frame {
            width: sequence.crop.width,
            height: sequence.crop.height,
            chroma,
            bit_depth: sequence.format.bit_depth as u8,
            color: sequence.display.color,
            pixel_aspect: sequence.display.pixel_aspect,
            pts: self.pts,
            damaged: self.buffer.is_damaged(),
            lost_blocks: self.buffer.lost_blocks(),
            planes,
            alpha: None,
        }
    }

    fn planes<S: Sample>(&self, components: &[Layout<S>], sequence: &Sequence) -> [Vec<S>; 3] {
        let crop = sequence.crop;
        let count = if sequence.format.chroma == Chroma::Monochrome {
            1
        } else {
            3
        };
        let mut planes = [Vec::new(), Vec::new(), Vec::new()];
        for (index, target) in planes.iter_mut().enumerate().take(count) {
            // planes are parts of one picture, or the first planes of pictures of their own
            let (layout, plane) = if components.len() > 1 {
                (&components[index], 0)
            } else {
                (&components[0], index)
            };
            let (across, down) = match sequence.format.chroma {
                Chroma::Yuv420 if index > 0 => (2, 2),
                Chroma::Yuv422 if index > 0 => (2, 1),
                _ => (1, 1),
            };
            let left = (crop.left / across) as usize;
            let top = (crop.top / down) as usize;
            let width = crop.width.div_ceil(across) as usize;
            let height = crop.height.div_ceil(down) as usize;
            target.reserve_exact(width * height);
            if let Layout::Frame(picture) = layout
                && width == picture.shape.stride(plane)
            {
                for rows in picture.plane_rows(plane, top, height) {
                    target.extend_from_slice(rows);
                }
                continue;
            }
            for y in top..top + height {
                let row = match layout {
                    Layout::Frame(picture) => picture.row(plane, y),
                    Layout::Fields(fields) => {
                        let field = self.only.map_or(y % 2, |only| only as usize);
                        fields[field].row(plane, y / 2)
                    }
                };
                target.extend_from_slice(&row[left..left + width]);
            }
        }
        planes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::h264::parameters::sequence::tests::sequence;

    fn push(output: &mut Output, order: i32) {
        output.push(Shown {
            buffer: Arc::new(FrameBuffer::new(1, &Arc::new(sequence()), false)),
            order,
            pts: None,
            only: None,
        });
    }

    fn orders(output: &mut Output) -> Vec<i32> {
        output.ready.drain(..).map(|shown| shown.order).collect()
    }

    #[test]
    fn frames_come_out_by_their_order() {
        let mut output = Output::default();
        output.set_depth(1);
        for order in [0, 4, 2, 8, 6] {
            push(&mut output, order);
        }
        assert_eq!(orders(&mut output), [0, 2, 4, 6]);
        output.restart();
        push(&mut output, 0);
        output.restart();
        assert_eq!(orders(&mut output), [8, 0]);
    }

    #[test]
    fn late_frames_make_it_wait_longer() {
        let mut output = Output::default();
        for order in [0, 8, 4] {
            push(&mut output, order);
        }
        assert_eq!(output.depth, 1);
        for order in [2, 6, 12, 10] {
            push(&mut output, order);
        }
        output.restart();
        assert_eq!(orders(&mut output)[3..], [4, 6, 10, 12]);
    }
}
