//! Decoding the blocks of a tile, VP9 bitstream specification, sections 6.4.2 to 6.4.4 and 6.4.21.

use super::{
    block::{BlockInfo, BlockSize, Partition, SUPERBLOCK, TransformSize},
    header::{Format, Quantization},
    inter::{self, Scratch, Source, Surroundings},
    intra,
    parser::{LeftContexts, Parser, Place},
    picture::{Planes, Sample, subsampling},
    quantizer_tables::{AC_QUANTIZERS, DC_QUANTIZERS},
    reconstruction::Output,
    residual::{Coefficients, Target, TransformType},
    segmentation::{SEGMENTS, Segmentation},
    tile_bits::TileBits,
};
use crate::decoders::common::interrupt;

/// By segment, luma or chroma, first coefficient or others.
pub(super) type Quantizers = [[[i32; 2]; 2]; SEGMENTS];

pub(super) fn quantizers(quantization: &Quantization, segmentation: &Segmentation, bit_depth: u8) -> Quantizers {
    let depth = usize::from(bit_depth - 8) / 2;
    std::array::from_fn(|segment| {
        let index = segmentation.quantizer_index(segment as u8, quantization);
        let look_up = |tables: &[[i16; 256]; 3], delta: i32| {
            i32::from(tables[depth][(index + delta).clamp(0, i32::from(u8::MAX)) as usize])
        };
        [
            [
                look_up(&DC_QUANTIZERS, quantization.luma_dc_delta),
                look_up(&AC_QUANTIZERS, 0),
            ],
            [
                look_up(&DC_QUANTIZERS, quantization.chroma_dc_delta),
                look_up(&AC_QUANTIZERS, quantization.chroma_ac_delta),
            ],
        ]
    })
}

/// Buffers that tiles use again.
#[derive(Default)]
pub(super) struct Buffers<S: Sample> {
    coefficients: Coefficients,
    scratch: Scratch<S>,
}

pub(super) struct TileDecoder<'a, S: Sample, B> {
    pub(super) parser: Parser<'a, B>,
    pub(super) format: Format,
    pub(super) planes: &'a mut Planes<S>,
    /// The three references. `None` if they are missing or of another format or size.
    pub(super) sources: &'a [Option<Source<'a, S>>; 3],
    pub(super) quantizers: &'a Quantizers,
    /// Whether samples are needed and not only what the data says.
    pub(super) has_samples: bool,
    pub(super) buffers: &'a mut Buffers<S>,
    /// Of the whole frame, see [`Knowledge`](super::knowledge::Knowledge). Empty when nobody wants to know.
    pub(super) known: &'a mut [bool],
}

/// A block in one plane, in 4x4 units.
struct PlaneBlock {
    plane: usize,
    subsampling: [usize; 2],
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    /// Size of the plane in whole 8x8 blocks.
    plane_width: usize,
    plane_height: usize,
}

impl<S: Sample, B: TileBits> TileDecoder<'_, S, B> {
    /// Decodes the superblocks in some rows of the tile and returns what is wrong with them.
    pub(super) fn run(&mut self, rows: std::ops::Range<usize>) -> Option<&'static str> {
        for row in rows.step_by(SUPERBLOCK) {
            if interrupt::requested() {
                return Some(interrupt::STOPPED);
            }
            self.parser.left = LeftContexts::default();
            for column in self.parser.columns.clone().step_by(SUPERBLOCK) {
                self.decode_partition(Place { row, column }, BlockSize::B64x64);
            }
        }
        self.parser.fault
    }

    fn decode_partition(&mut self, place: Place, size: BlockSize) {
        let (rows, columns) = (self.parser.frame.rows, self.parser.frame.columns);
        if place.row >= rows || place.column >= columns {
            return;
        }
        let partition = self.parser.read_partition(place, size);
        let divided = size.divided(partition);
        let half = size.columns() / 2;
        let below = Place {
            row: place.row + half,
            ..place
        };
        let right = Place {
            column: place.column + half,
            ..place
        };
        if divided.is_below_8x8() {
            self.decode_block(place, divided);
        } else {
            match partition {
                Partition::None => self.decode_block(place, divided),
                Partition::Horizontal => {
                    self.decode_block(place, divided);
                    if below.row < rows {
                        self.decode_block(below, divided);
                    }
                }
                Partition::Vertical => {
                    self.decode_block(place, divided);
                    if right.column < columns {
                        self.decode_block(right, divided);
                    }
                }
                Partition::Split => {
                    let opposite = Place {
                        row: below.row,
                        column: right.column,
                    };
                    for place in [place, right, below, opposite] {
                        self.decode_partition(place, divided);
                    }
                }
            }
        }
        if size == BlockSize::B8x8 || partition != Partition::Split {
            self.parser.set_partition_context(place, size, divided);
        }
    }

    pub(super) fn decode_block(&mut self, place: Place, size: BlockSize) {
        let mut info = self.parser.read_block(place, size);
        let mut has_coefficients = false;
        let lacks = |reference: usize| self.parser.frame.lacks_references[reference];
        let mut used = info.references.iter().take(1 + usize::from(info.is_compound()));
        if info.is_inter() && used.any(|&reference| lacks(reference as usize - 1)) {
            self.parser.fault.get_or_insert(super::MISSING_REFERENCE);
        }
        for plane in 0..3 {
            let block = self.plane_block(plane, place, size);
            if info.is_inter() && self.has_samples {
                self.predict_inter(&info, place, &block);
            }
            has_coefficients |= self.reconstruct(&info, place, &block);
        }
        if info.is_inter() && !size.is_below_8x8() && !has_coefficients {
            info.skip = true;
        }
        self.parser.store(place, &info);
        if let Some(knowledge) = &self.parser.frame.knowledge {
            knowledge.pass_on(self.known, place, &info, has_coefficients);
        }
        self.parser.bits.end_block(place, size, self.parser.fault.is_some());
    }

    fn plane_block(&self, plane: usize, place: Place, size: BlockSize) -> PlaneBlock {
        let [x, y] = subsampling(&self.format, plane);
        PlaneBlock {
            plane,
            subsampling: [x, y],
            x: (place.column * 2) >> x,
            y: (place.row * 2) >> y,
            width: (size.columns() * 2) >> x,
            height: (size.rows() * 2) >> y,
            plane_width: (self.parser.frame.columns * 2) >> x,
            plane_height: (self.parser.frame.rows * 2) >> y,
        }
    }

    fn predict_inter(&mut self, info: &BlockInfo, place: Place, block: &PlaneBlock) {
        let around = Surroundings {
            place,
            size: info.size,
            columns: self.parser.frame.columns,
            rows: self.parser.frame.rows,
            subsampling: block.subsampling,
        };
        let (x, y) = (4 * block.x, 4 * block.y);
        let used = 1 + usize::from(info.is_compound());
        for index in 0..used {
            let source = &self.sources[info.references[index] as usize - 1];
            let Some(source) = source else {
                self.parser.fault.get_or_insert(super::MISSING_REFERENCE);
                continue;
            };
            let mut predict = |target: &inter::Target, vector| {
                self.buffers.scratch.predict(
                    source,
                    &mut self.planes[block.plane],
                    target,
                    &around,
                    vector,
                    info.interpolation,
                    index == 1,
                    self.format.bit_depth,
                );
            };
            if info.size.is_below_8x8() {
                for part in 0..block.width * block.height {
                    let target = inter::Target {
                        plane: block.plane,
                        x: x + 4 * (part % block.width),
                        y: y + 4 * (part / block.width),
                        width: 4,
                        height: 4,
                    };
                    predict(&target, inter::part_vector(info, index, part, block.subsampling));
                }
            } else {
                let target = inter::Target {
                    plane: block.plane,
                    x,
                    y,
                    width: 4 * block.width.min(block.plane_width - block.x),
                    height: 4 * block.height.min(block.plane_height - block.y),
                };
                predict(&target, info.vectors[index][0]);
            }
        }
    }

    /// Predicts intra blocks and adds the residual. Returns whether there was any.
    fn reconstruct(&mut self, info: &BlockInfo, place: Place, block: &PlaneBlock) -> bool {
        let is_chroma = block.plane > 0;
        let transform = if is_chroma {
            info.size.chroma_transform(info.transform, block.subsampling)
        } else {
            info.transform
        };
        let left_start = ((place.row % SUPERBLOCK) * 2) >> block.subsampling[1];
        if info.skip {
            self.parser.above.nonzero[block.plane][block.x..][..block.width].fill(false);
            self.parser.left.nonzero[block.plane][left_start..][..block.height].fill(false);
            if info.is_inter() {
                return false;
            }
        }
        let units = transform.units();
        let visible_width = block.width.min(block.plane_width - block.x);
        let visible_height = block.height.min(block.plane_height - block.y);
        let has_above = Parser::<B>::has_above(place);
        let has_left = self.parser.has_left(place);
        let mut has_coefficients = false;
        for y in (0..visible_height).step_by(units) {
            for x in (0..visible_width).step_by(units) {
                // counts the parts of a block below 8x8, larger ones have the same mode everywhere
                let part = if info.size.is_below_8x8() {
                    y * block.width + x
                } else {
                    0
                };
                if !info.is_inter() && self.has_samples {
                    let area = intra::Area {
                        x: 4 * (block.x + x),
                        y: 4 * (block.y + y),
                        size: transform,
                        has_left: has_left || x > 0,
                        has_above: has_above || y > 0,
                        has_right: x + units < block.width,
                        plane_width: 4 * block.plane_width,
                        plane_height: 4 * block.plane_height,
                    };
                    let mode = if is_chroma {
                        info.chroma_mode
                    } else {
                        info.intra_modes[part]
                    };
                    intra::predict(&mut self.planes[block.plane], &area, mode, self.format.bit_depth);
                }
                if !info.skip {
                    let left = left_start + y;
                    has_coefficients |= self.add_residual(info, block, transform, [x, y], left, part);
                }
            }
        }
        has_coefficients
    }

    fn add_residual(
        &mut self,
        info: &BlockInfo,
        block: &PlaneBlock,
        transform: TransformSize,
        [x, y]: [usize; 2],
        left_index: usize,
        part: usize,
    ) -> bool {
        let is_chroma = block.plane > 0;
        let is_lossless = self.parser.frame.header.quantization.is_lossless();
        let kind = if is_chroma {
            TransformType::Cosine
        } else {
            TransformType::of_luma(info, part, is_lossless)
        };
        let units = transform.units();
        let (x, y) = (block.x + x, block.y + y);
        let above = &mut self.parser.above.nonzero[block.plane][x..][..units];
        let left = &mut self.parser.left.nonzero[block.plane][left_index..][..units];
        let context = usize::from(above.contains(&true)) + usize::from(left.contains(&true));
        let target = Target {
            size: transform,
            kind,
            is_chroma,
            is_inter: info.is_inter(),
            quantizers: self.quantizers[usize::from(info.segment)][usize::from(is_chroma)],
            bit_depth: self.format.bit_depth,
        };
        let probabilities = &self.parser.frame.probabilities.coefficients[transform as usize][usize::from(is_chroma)]
            [usize::from(info.is_inter())];
        let extent = self.parser.bits.coefficients(
            &mut self.buffers.coefficients,
            probabilities,
            self.parser.counts,
            &target,
            context,
        );
        let has_coefficients = extent.count > 0;
        // units outside of the picture count as empty
        let fill = |contexts: &mut [bool], visible: usize| {
            let (inside, outside) = contexts.split_at_mut(visible.min(units));
            inside.fill(has_coefficients);
            outside.fill(false);
        };
        fill(above, block.plane_width - x);
        fill(left, block.plane_height - y);
        if has_coefficients && !self.has_samples {
            self.buffers.coefficients.discard(transform, extent);
        } else if has_coefficients {
            let plane = &mut self.planes[block.plane];
            let output = Output {
                samples: &mut plane.samples[4 * (y * plane.stride + x)..],
                stride: plane.stride,
                max: (1 << self.format.bit_depth) - 1,
            };
            self.buffers
                .coefficients
                .add_to(transform, kind, is_lossless, extent, output);
        }
        has_coefficients
    }
}
