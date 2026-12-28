//! The reconstruction of blocks in the chosen way.

use super::{
    BLOCK, Choice, FrameCoder, PLANES, Place, Prediction, Tx,
    evaluate::{copy_block, samples_at_mut},
    plan::Leaf,
};
use crate::encoders::vp9::{
    pixel::Pixel,
    types::{BlockSize, TransformType},
};

impl<S: Pixel> FrameCoder<'_, S> {
    /// Reconstructs a block as chosen and remembers it for the blocks after it.
    pub(super) fn commit(&mut self, place: Place, size: BlockSize, mut choice: Choice) -> Leaf {
        let mut blocks: Vec<Tx> = Vec::new();
        let mut levels: Vec<i32> = Vec::new();
        if let Prediction::Inter(motion) = choice.prediction {
            self.predict_inter(place, size, motion);
        }
        for plane in 0..PLANES {
            let transform = if plane > 0 {
                size.chroma_transform(choice.transform)
            } else {
                choice.transform
            };
            let keep = |[x, y]: [usize; 2], kind: TransformType, new: &[i32]| {
                levels.extend_from_slice(new);
                blocks.push(Tx {
                    plane,
                    x,
                    y,
                    size: transform,
                    kind,
                    end: levels.len(),
                });
            };
            match choice.prediction {
                Prediction::Intra(modes) => {
                    let mode = modes[usize::from(plane > 0)];
                    self.intra_plane(place, size, (plane, mode), transform, keep);
                }
                Prediction::Inter(_) => {
                    let at = self.geometry(plane, place, size);
                    copy_block(
                        (&self.predictions[plane], BLOCK),
                        (4 * at.width, 4 * at.height),
                        samples_at_mut(&mut self.recon.planes[plane], at.x, at.y),
                    );
                    if !choice.skip {
                        self.inter_plane(place, size, plane, transform, true, keep);
                    }
                }
            }
        }
        choice.skip = levels.is_empty();
        self.set_nonzero(place, size, choice.skip, &blocks);
        self.remember(place, size, &choice);
        self.set_partition_context(place, size);
        Leaf { choice, blocks, levels }
    }

    /// Remembers which transform blocks of a block have coefficients.
    pub(super) fn set_nonzero(&mut self, place: Place, size: BlockSize, skip: bool, blocks: &[Tx]) {
        if skip {
            for plane in 0..PLANES {
                let at = self.geometry(plane, place, size);
                let units = [at.width, at.height];
                self.edges.set(plane, at.local(plane), units, units, false);
            }
            return;
        }
        let mut start = 0;
        for block in blocks {
            let at = self.geometry(block.plane, place, size);
            let ([left, top], [width, height]) = (at.local(block.plane), at.visible());
            let units = block.size.units();
            let inside = [width - block.x, height - block.y];
            let corner = [left + block.x, top + block.y];
            self.edges
                .set(block.plane, corner, [units; 2], inside, block.end > start);
            start = block.end;
        }
    }
}
