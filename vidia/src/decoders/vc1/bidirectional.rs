//! Macroblocks of progressive bidirectional pictures: section 7.1.4 of the standard.

use super::{
    header::{Parsed, malformed},
    macroblock::{BACKWARD, FORWARD, Residual, SliceDecoder},
    motion::{self, Bounds, Motion, Vector, combine},
    workspace::Macroblock,
};

impl SliceDecoder<'_> {
    pub(super) fn bidirectional(&mut self) -> Parsed<()> {
        let index = self.index();
        let is_direct = self.picture.direct.mark(&mut self.bits, index);
        let is_skipped = self.picture.skipped.mark(&mut self.bits, index);
        let mut has_more = !is_skipped;
        let mut difference = Vector::ZERO;
        if !is_direct && !is_skipped {
            let read = self.difference()?;
            let Some(vector) = read.vector else {
                return self.intra_in_inter(read.has_more);
            };
            (difference, has_more) = (vector, read.has_more);
        }
        let direct = self.direct_vectors();
        let limits = self.picture.range.limits();
        let used = if is_direct {
            [true, true]
        } else {
            let used = self.read_directions();
            let predicted = [FORWARD, BACKWARD].map(|direction| {
                let neighbors = self.work.motion[direction].around_macroblock(self.place, self.first_row);
                let bounds = if self.is_advanced() {
                    Bounds::new(self.place, None, self.work.size)
                } else {
                    Bounds::halved(self.place, self.work.size)
                };
                bounds.keep_near(motion::predict(neighbors))
            });
            let mut vectors = direct;
            // the first difference is for the future if there are two
            let first = usize::from(used[BACKWARD]);
            vectors[first] = predicted[first].wrapping_add(difference, limits);
            if used == [true, true] {
                let mut second = Vector::ZERO;
                if has_more {
                    let read = self.difference()?;
                    has_more = read.has_more;
                    match read.vector {
                        Some(vector) => second = vector,
                        None => return malformed("VC-1 motion vector"),
                    }
                }
                vectors[FORWARD] = predicted[FORWARD].wrapping_add(second, limits);
            }
            return self.bidirectional_blocks(vectors, used, has_more);
        };
        self.bidirectional_blocks(direct, used, has_more)
    }

    fn bidirectional_blocks(&mut self, vectors: [Vector; 2], used: [bool; 2], has_more: bool) -> Parsed<()> {
        for (motion, vector) in self.work.motion.iter_mut().zip(vectors) {
            motion.fill(self.place, Motion::new(vector));
        }
        let index = self.index();
        self.work.macroblocks[index] = Macroblock::default();
        self.compensate_one([FORWARD, BACKWARD].map(|direction| used[direction].then_some(vectors[direction])));
        if !has_more {
            self.no_blocks();
            return Ok(());
        }
        let pattern = self.inter_pattern()?;
        let quantizer = self.quantizer()?;
        let transform = self.macroblock_transform()?;
        self.blocks(Residual {
            pattern,
            quantizer,
            predicts_ac: false,
            transform,
        })
    }

    /// Whether the past and the future picture count.
    pub(super) fn read_directions(&mut self) -> [bool; 2] {
        let nearer_past = self.header.fraction.is_in_first_half();
        if !self.bits.flag() {
            [nearer_past, !nearer_past]
        } else if self.bits.flag() {
            [true, true]
        } else {
            [!nearer_past, nearer_past]
        }
    }

    /// Vectors that follow from those of the future picture at the same place.
    fn direct_vectors(&self) -> [Vector; 2] {
        let vector = self.co_located();
        let scale = self.header.fraction.scale();
        let is_half = self.picture.motion_mode.is_half();
        let along = |vector: Vector, scale: i32| {
            vector.map(|value| {
                if is_half {
                    2 * ((value * scale + 255) >> 9)
                } else {
                    (value * scale + 128) >> 8
                }
            })
        };
        let bounds = Bounds::new(self.place, None, self.work.size);
        [scale, scale - 256].map(|scale| bounds.keep_near(along(vector, scale)))
    }

    fn co_located(&self) -> Vector {
        let Some(motion) = self.references.future.map(|future| &future.motion[0]) else {
            return Vector::ZERO;
        };
        let (x, y) = self.place;
        let width = 2 * self.work.size.0;
        // fields have their vectors apart
        if motion.len() != self.work.motion[0].blocks.len() {
            return Vector::ZERO;
        }
        let blocks: [Motion; 4] = std::array::from_fn(|block| motion[(2 * y + block / 2) * width + 2 * x + block % 2]);
        let vectors: Vec<Vector> = blocks
            .iter()
            .filter(|motion| !motion.is_intra)
            .map(|motion| motion.vector)
            .collect();
        let vector = combine(&vectors).unwrap_or_default();
        if self.is_advanced() {
            return vector;
        }
        let near = |value: i32, place: usize, count: usize| {
            let place = place as i32 * 8;
            let position = (place + (value >> 2)).clamp(-8, count as i32 * 8);
            (position - place) * 4 + (value & 3)
        };
        Vector::new(near(vector.x, x, self.work.size.0), near(vector.y, y, self.work.size.1))
    }
}
