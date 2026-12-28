//! Motion that is not coded but follows from neighbours and from another picture, clause 8.4.1.2.

use super::{
    motion::halved,
    references::{Colocated, WHOLE},
    slice::SliceDecoder,
};
use crate::decoders::h264::{
    entropy::Entropy,
    picture::{Key, Motion, NO_PICTURE, Sample, UNUSED, Vector, field_of, frame_of, key},
};

/// Motion of a macroblock, or of its parts that ask for it, by list.
pub(super) struct Direct {
    pub(super) vectors: [[Vector; 16]; 2],
    pub(super) indices: [[i8; 4]; 2],
}

/// `vertMvScale`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scale {
    Same,
    FrameToField,
    FieldToFrame,
}

/// Motion of the block that covers the same place in the other picture.
#[derive(Clone, Copy)]
struct Old {
    vector: Vector,
    /// `refIdxCol`
    index: i8,
    picture: Key,
    scale: Scale,
}

impl Old {
    const INTRA: Self = Self {
        vector: Vector::new(0, 0),
        index: UNUSED,
        picture: NO_PICTURE,
        scale: Scale::Same,
    };

    fn new(motion: &Motion, x: usize, y: usize, scale: Scale) -> Self {
        let quarter = y / 2 * 2 + x / 2;
        let list = usize::from(motion.indices[0][quarter] < 0);
        if motion.indices[list][quarter] < 0 {
            return Self { scale, ..Self::INTRA };
        }
        Self {
            vector: motion.vectors[list][y * 4 + x],
            index: motion.indices[list][quarter],
            picture: motion.pictures[list][quarter],
            scale,
        }
    }

    fn is_still(&self) -> bool {
        self.index == 0 && (-1..=1).contains(&self.vector.x) && (-1..=1).contains(&self.vector.y)
    }
}

impl<S: Sample, E: Entropy> SliceDecoder<'_, S, E> {
    pub(super) fn direct_motion(&self) -> Direct {
        if self.slice.header.direct_spatial {
            self.spatial_motion()
        } else {
            self.temporal_motion()
        }
    }

    /// Clause 8.4.1.2.1, with places in blocks of 4x4 samples.
    fn old_motion(&self, x: usize, y: usize) -> Old {
        let Some(colocated) = self.slice.references.colocated else {
            return Old::INTRA;
        };
        let nearest = self.slice.references.nearest_field;
        let (column, row) = (self.place.x, self.place.y);
        let half = y / 2;
        // blocks of two fields that lie above each other in the frame
        let doubled = 2 * y % 4;
        let (picture, row, y, scale) = match colocated {
            Colocated::Field(picture) => (picture, row, y, Scale::Same),
            Colocated::Fields(fields) if self.place.is_field => (fields[row % 2], row / 2, y, Scale::Same),
            Colocated::Fields(fields) => (fields[nearest], row / 2, 2 * (row % 2) + half, Scale::FieldToFrame),
            Colocated::Frame(picture) => {
                let is_field_picture = self.slice.header.field.is_some();
                let pair = if is_field_picture { row } else { row / 2 };
                let is_paired = picture.shape.band_height == 2;
                let is_old_field = is_paired && motion_at(picture, column, 2 * pair).is_field;
                match (is_field_picture || self.place.is_field, is_old_field) {
                    (true, false) => (picture, 2 * pair + half, doubled, Scale::FrameToField),
                    (true, true) => {
                        let lower = self.slice.header.field.map_or(row % 2, |field| field as usize);
                        (picture, 2 * pair + lower, y, Scale::Same)
                    }
                    (false, true) => (picture, 2 * pair + nearest, 2 * (row % 2) + half, Scale::FieldToFrame),
                    (false, false) => (picture, row, y, Scale::Same),
                }
            }
        };
        Old::new(motion_at(picture, column, row), x, y, scale)
    }

    /// Calls `each` with the quarter, the block and what the other picture has there. Blocks that share it come as
    /// one, as tells the last argument.
    fn for_blocks(&self, mut each: impl FnMut(usize, usize, Old, bool)) {
        let is_coarse = self.slice.set.sequence.direct_8x8;
        for quarter in 0..4 {
            let (left, top) = (quarter % 2 * 2, quarter / 2 * 2);
            if is_coarse {
                // the corner of the macroblock stands for the quarter
                let old = self.old_motion(quarter % 2 * 3, quarter / 2 * 3);
                each(quarter, top * 4 + left, old, true);
                continue;
            }
            for block in 0..4 {
                let (x, y) = (left + block % 2, top + block / 2);
                each(quarter, y * 4 + x, self.old_motion(x, y), false);
            }
        }
    }

    /// Clause 8.4.1.2.2.
    fn spatial_motion(&self) -> Direct {
        let mut indices = [0, 1].map(|list| self.least_reference(list));
        let mut vectors = [Vector::default(); 2];
        if indices == [UNUSED; 2] {
            return Direct {
                vectors: [[Vector::default(); 16]; 2],
                indices: [[0; 4]; 2],
            };
        }
        if !self.slice.has_samples {
            return Direct {
                vectors: [[Vector::default(); 16]; 2],
                indices: indices.map(|index| [index; 4]),
            };
        }
        for list in 0..2 {
            if indices[list] >= 0 {
                vectors[list] = self.predict_whole(list, indices[list]);
            } else {
                indices[list] = UNUSED;
            }
        }
        let mut direct = Direct {
            vectors: vectors.map(|vector| [vector; 16]),
            indices: indices.map(|index| [index; 4]),
        };
        let is_long = (self.slice.references.first(self.view, 1)).is_none_or(|reference| reference.is_long);
        // nothing can stand still where all vectors are zero or no index is
        let may_stop = [0, 1].map(|list| indices[list] == 0 && vectors[list] != Vector::default());
        if is_long || may_stop == [false; 2] {
            return direct;
        }
        self.for_blocks(|_, block, old, is_quarter| {
            if old.is_still() {
                for list in (0..2).filter(|&list| may_stop[list]) {
                    set_vector(&mut direct.vectors[list], block, is_quarter, Vector::default());
                }
            }
        });
        direct
    }

    /// Clause 8.4.1.2.3.
    fn temporal_motion(&self) -> Direct {
        let mut direct = Direct {
            vectors: [[Vector::default(); 16]; 2],
            indices: [[0; 4]; 2],
        };
        let references = &self.slice.references;
        let own_field = if self.view == WHOLE {
            self.slice.header.field
        } else {
            field_of(self.view as Key)
        };
        self.for_blocks(|quarter, block, old, is_quarter| {
            let mut vector = old.vector;
            let mut index = 0;
            if old.index >= 0 {
                let picture = match old.scale {
                    Scale::Same => old.picture,
                    Scale::FrameToField => key(frame_of(old.picture), own_field),
                    Scale::FieldToFrame => key(frame_of(old.picture), None),
                };
                // the list has it unless the stream is damaged
                index = references.find(self.view, picture).unwrap_or(0);
                vector.y = match old.scale {
                    Scale::Same => vector.y,
                    Scale::FrameToField => halved(vector.y),
                    Scale::FieldToFrame => vector.y.wrapping_mul(2),
                };
            }
            direct.indices[0][quarter] = index;
            let [mut first, mut second] = [vector, Vector::default()];
            if let Some(scale) = references.scale(self.view, index) {
                let scaled = |value: i16| ((scale * i32::from(value) + 128) >> 8) as i16;
                first = Vector::new(scaled(vector.x), scaled(vector.y));
                second = Vector::new(first.x.wrapping_sub(vector.x), first.y.wrapping_sub(vector.y));
            }
            set_vector(&mut direct.vectors[0], block, is_quarter, first);
            set_vector(&mut direct.vectors[1], block, is_quarter, second);
        });
        direct
    }
}

fn motion_at<S: Sample>(picture: &crate::decoders::h264::picture::Picture<S>, x: usize, y: usize) -> &Motion {
    let shape = &picture.shape;
    let band = picture.band(y / shape.band_height);
    &band.motion[y % shape.band_height * shape.width + x]
}

#[inline(always)]
fn set_vector(vectors: &mut [Vector; 16], block: usize, is_quarter: bool, vector: Vector) {
    if is_quarter {
        for block in [block, block + 1, block + 4, block + 5] {
            vectors[block % 16] = vector;
        }
    } else {
        vectors[block] = vector;
    }
}
