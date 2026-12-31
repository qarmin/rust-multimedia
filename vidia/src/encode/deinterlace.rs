//! Makes progressive pictures of interlaced ones. The field shown first stays as it is. The lines between are those of
//! the other field where nothing moved since the picture before, or where they fit between the lines above and below, as
//! they do in pictures that were taken in one go. Elsewhere they are made from these two lines, along the direction in
//! which they are most alike.

use crate::media::{Frame, Plane};

/// Differences to the picture before that count as noise, in levels of 8 bits.
const STILL: u16 = 5;
/// A sample that is brighter or darker than both the one above and the one below by more than that is the tooth of a comb.
const TOOTH: u16 = 6;
/// How far the lines above and below are shifted against each other in search of an edge.
const DIRECTIONS: [isize; 5] = [0, -1, 1, -2, 2];
/// A slanted direction has to be better than the upright one by so much, in levels of 8 bits for each of three samples.
const UPRIGHT_BONUS: u16 = 2;
/// Samples on each side of the one that is compared.
const REACH: isize = 1;
const COMPARED: u32 = 3;

/// Works on the pictures of one video in their order.
#[derive(Debug)]
pub struct Deinterlacer {
    top_first: bool,
    /// Samples of the picture before as they came.
    before: [Vec<u16>; 3],
}

/// The lines around one that is made anew, and the same place in the picture before if there is one.
struct Lines<'a> {
    above: &'a [u16],
    own: &'a [u16],
    below: &'a [u16],
    before: Option<[&'a [u16]; 3]>,
}

fn at(line: &[u16], place: isize) -> u16 {
    let last = line.len().saturating_sub(1);
    let place = usize::try_from(place).unwrap_or(0).min(last);
    line.get(place).copied().unwrap_or(0)
}

impl Lines<'_> {
    fn is_still(&self, x: usize, tolerance: u16) -> bool {
        let Some(before) = self.before else { return false };
        [self.above, self.own, self.below]
            .iter()
            .zip(before)
            .all(|(now, before)| {
                let pair = now.get(x).zip(before.get(x));
                pair.is_some_and(|(now, before)| now.abs_diff(*before) <= tolerance)
            })
    }

    fn is_tooth(&self, x: usize, tolerance: u16) -> bool {
        let of = |line: &[u16]| line.get(x).copied().unwrap_or(0);
        let (above, own, below) = (of(self.above), of(self.own), of(self.below));
        own > above.max(below).saturating_add(tolerance) || own.saturating_add(tolerance) < above.min(below)
    }

    fn made(&self, x: usize, bonus: u32) -> u16 {
        let x = x.cast_signed();
        let (mut best, mut least) = (0, u32::MAX);
        for direction in DIRECTIONS {
            let difference: u32 = (-REACH..=REACH)
                .map(|step| {
                    let (above, below) = (
                        at(self.above, x + step + direction),
                        at(self.below, x + step - direction),
                    );
                    u32::from(above.abs_diff(below))
                })
                .sum();
            let cost = if direction == 0 {
                difference
            } else {
                difference.saturating_add(bonus)
            };
            if cost < least {
                (best, least) = (direction, cost);
            }
        }
        let sum = u32::from(at(self.above, x + best)) + u32::from(at(self.below, x - best));
        sum.div_ceil(2) as u16
    }
}

/// `first_made` is the number of the first line that does not stay.
fn filter(samples: &[u16], before: &[u16], width: usize, first_made: usize, depth: u8) -> Vec<u16> {
    let mut new = samples.to_vec();
    if width == 0 {
        return new;
    }
    let scale = |levels: u16| levels << depth.saturating_sub(8);
    let (still, tooth) = (scale(STILL), scale(TOOTH));
    let bonus = u32::from(scale(UPRIGHT_BONUS)) * COMPARED;
    let height = samples.len() / width;
    let has_before = before.len() == samples.len();
    for (y, made) in new.chunks_exact_mut(width).enumerate().skip(first_made).step_by(2) {
        // the outermost lines have a neighbour on one side only
        let above = y.checked_sub(1).unwrap_or(y + 1);
        let below = if y + 1 < height { y + 1 } else { above };
        if above >= height {
            break;
        }
        let line = |of: usize| samples.chunks_exact(width).nth(of).unwrap_or_default();
        let old = |of: usize| before.chunks_exact(width).nth(of).unwrap_or_default();
        let lines = Lines {
            above: line(above),
            own: line(y),
            below: line(below),
            before: has_before.then(|| [old(above), old(y), old(below)]),
        };
        for (x, sample) in made.iter_mut().enumerate() {
            if lines.is_tooth(x, tooth) && !lines.is_still(x, still) {
                *sample = lines.made(x, bonus);
            }
        }
    }
    new
}

fn samples_of(plane: &Plane) -> Vec<u16> {
    match plane {
        Plane::U8(samples) => samples.iter().map(|&sample| u16::from(sample)).collect(),
        Plane::U16(samples) => samples.clone(),
    }
}

fn set_samples(plane: &mut Plane, new: Vec<u16>) {
    *plane = match plane {
        Plane::U8(_) => Plane::U8(new.into_iter().map(|sample| sample as u8).collect()),
        Plane::U16(_) => Plane::U16(new),
    };
}

impl Deinterlacer {
    /// `top_first` tells whether the field with the first line is shown first, see
    /// [`Scanning`](crate::probe::Scanning).
    pub fn new(top_first: bool) -> Self {
        Self {
            top_first,
            before: Default::default(),
        }
    }

    /// Makes the picture of the field shown first. Has to come before cropping and scaling, which mix the fields.
    pub fn apply(&mut self, frame: &mut Frame) {
        self.filter_planes(frame, None);
    }

    /// The same, and gives back the picture of the other field, which is to be shown half the time to the next frame later.
    pub fn apply_to_both(&mut self, frame: &mut Frame) -> Frame {
        let mut second = frame.clone();
        self.filter_planes(frame, Some(&mut second));
        second
    }

    /// Leaves a picture as it is whose fields were taken at the same time, and compares the next one with it.
    pub fn pass(&mut self, frame: &Frame) {
        for (plane, before) in frame.planes.iter().zip(&mut self.before) {
            *before = samples_of(plane);
        }
    }

    /// `second` has the same samples as the frame at first.
    fn filter_planes(&mut self, frame: &mut Frame, mut second: Option<&mut Frame>) {
        let (chroma_width, _) = frame.chroma.plane_size(frame.width, frame.height);
        let widths = [frame.width, chroma_width, chroma_width];
        let first_made = usize::from(self.top_first);
        for (index, ((plane, before), width)) in frame.planes.iter_mut().zip(&mut self.before).zip(widths).enumerate() {
            let samples = samples_of(plane);
            let made = |first_made: usize| filter(&samples, before, width as usize, first_made, frame.bit_depth);
            if let Some(second) = second.as_mut().and_then(|second| second.planes.get_mut(index)) {
                set_samples(second, made(1 - first_made));
            }
            set_samples(plane, made(first_made));
            *before = samples;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{Chroma, ColorInfo};

    const SIZE: usize = 16;

    /// Dark on the left of an upright edge, which each field has at another place.
    fn picture(edge_in_top: usize, edge_in_bottom: usize) -> Frame {
        let samples = (0..SIZE * SIZE).map(|at| {
            let edge = if (at / SIZE).is_multiple_of(2) {
                edge_in_top
            } else {
                edge_in_bottom
            };
            if at % SIZE < edge { 20 } else { 200 }
        });
        Frame {
            width: SIZE as u32,
            height: SIZE as u32,
            chroma: Chroma::Monochrome,
            bit_depth: 8,
            color: ColorInfo::default(),
            pixel_aspect: None,
            pts: None,
            damaged: false,
            lost_blocks: None,
            planes: [
                Plane::U8(samples.collect()),
                Plane::U8(Vec::new()),
                Plane::U8(Vec::new()),
            ],
            alpha: None,
        }
    }

    #[test]
    fn what_moves_becomes_that_of_the_first_field() {
        for top_first in [true, false] {
            let mut filter = Deinterlacer::new(top_first);
            for step in 0..3 {
                let (first, second) = (4 + 2 * step, 5 + 2 * step);
                let mut frame = if top_first {
                    picture(first, second)
                } else {
                    picture(second, first)
                };
                filter.apply(&mut frame);
                assert_eq!(frame.planes[0], picture(first, first).planes[0], "step {step}");
            }
        }
    }

    #[test]
    fn slopes_of_whole_pictures_stay() {
        let mut filter = Deinterlacer::new(true);
        for step in 0..3 {
            let samples = (0..SIZE * SIZE).map(|at| (at / SIZE * 5 + at % SIZE * 5 + step * 20) as u8);
            let mut frame = Frame {
                planes: [
                    Plane::U8(samples.collect()),
                    Plane::U8(Vec::new()),
                    Plane::U8(Vec::new()),
                ],
                ..picture(0, 0)
            };
            let whole = frame.clone();
            filter.apply(&mut frame);
            assert_eq!(frame, whole);
        }
    }

    #[test]
    fn both_fields_become_pictures() {
        for top_first in [true, false] {
            let mut filter = Deinterlacer::new(top_first);
            for step in 0..3 {
                let (first, second) = (4 + 2 * step, 5 + 2 * step);
                let mut frame = if top_first {
                    picture(first, second)
                } else {
                    picture(second, first)
                };
                let later = filter.apply_to_both(&mut frame);
                assert_eq!(frame.planes[0], picture(first, first).planes[0], "step {step}");
                assert_eq!(later.planes[0], picture(second, second).planes[0], "step {step}");
            }
        }
    }

    #[test]
    fn what_stands_still_keeps_both_fields() {
        let mut filter = Deinterlacer::new(true);
        let still = picture(3, 9);
        filter.apply(&mut still.clone());
        let mut second = still.clone();
        filter.apply(&mut second);
        assert_eq!(second, still);
    }

    #[test]
    fn whole_pictures_count_as_the_one_before() {
        let still = picture(3, 9);
        let mut filter = Deinterlacer::new(true);
        filter.pass(&still);
        let mut second = still.clone();
        filter.apply(&mut second);
        assert_eq!(second, still);
    }

    #[test]
    fn small_and_deep_pictures() {
        for (width, height) in [(1, 1), (3, 1), (1, 2), (2, 3), (0, 0)] {
            for top_first in [true, false] {
                let samples = vec![1000; (width * height) as usize];
                let mut frame = Frame {
                    width,
                    height,
                    bit_depth: 10,
                    planes: [
                        Plane::U16(samples.clone()),
                        Plane::U16(Vec::new()),
                        Plane::U16(Vec::new()),
                    ],
                    ..picture(0, 0)
                };
                Deinterlacer::new(top_first).apply(&mut frame);
                assert_eq!(frame.planes[0], Plane::U16(samples));
            }
        }
    }
}
