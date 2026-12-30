//! DV of 25 and 50 Mbit/s, written from SMPTE ST 314, and of 100 Mbit/s, from SMPTE ST 370. Every frame stands on its own and has a fixed size.

#![expect(
    clippy::indexing_slicing,
    reason = "indices come from tables and from sizes checked before; a mistake is caught by `Guarded`"
)]

mod codes;
#[cfg(all(test, feature = "containers"))]
mod corpus_tests;
mod high;
mod layout;
mod segment;
mod tables;

use std::collections::VecDeque;

use layout::{
    Arrangement, DIF_BLOCK, Layout, Position, SEGMENT, SEGMENTS_IN_SEQUENCE, SEQUENCE, is_video_block, video_block,
};
pub use layout::{Description, NoDescription};
use segment::{CodedBlock, Segment};
use tables::Mode;

use crate::decoders::common::{
    VideoDecoder,
    error::{Error, Result},
    float_transform::{Range, flat_sample, samples},
    interrupt,
    limits::Limits,
    media::{Chroma, ColorInfo, Frame, Packet, Plane},
    parallel,
};

const SIDE: usize = 8;
const BITS: u32 = 8;
/// Samples of the parts of a macroblock at the right edge in 4:1:1, whose blocks of chroma are cut in two.
const HALF: usize = SIDE / 2;

type Samples = [[u16; SIDE]; SIDE];

pub struct DvDecoder {
    limits: Limits,
    threads: usize,
    ready: VecDeque<Frame>,
    /// See [`VideoDecoder::only_check`].
    only_checks: bool,
}

impl DvDecoder {
    pub const fn new(limits: Limits) -> Self {
        Self {
            limits,
            threads: 1,
            ready: VecDeque::new(),
            only_checks: false,
        }
    }
}

struct Picture {
    /// Luma and both of chroma, with samples in a row.
    planes: [Vec<u8>; 3],
    strides: [usize; 3],
}

impl Picture {
    fn new(description: &Description) -> Self {
        let luma = (description.width, description.height);
        let chroma = description.chroma.plane_size(luma.0, luma.1);
        let sizes = [luma, chroma, chroma];
        Self {
            planes: sizes.map(|(width, height)| vec![128; (width * height) as usize]),
            strides: sizes.map(|(width, _)| width as usize),
        }
    }

    fn put(&mut self, plane: usize, (x, y): (usize, usize), rows: &[[u16; SIDE]], width: usize, first: usize) {
        let stride = self.strides[plane];
        for (line, row) in rows.iter().enumerate() {
            let to = &mut self.planes[plane][(y + line) * stride + x..][..width];
            if let Some(to) = to.as_mut_array::<SIDE>().filter(|_| first == 0) {
                *to = row.map(|sample| sample as u8);
                continue;
            }
            for (to, &from) in to.iter_mut().zip(&row[first..]) {
                *to = from as u8;
            }
        }
    }

    fn put_macroblock(&mut self, chroma: Chroma, position: Position, blocks: &[Samples]) {
        let Position { x, y, arrangement } = position;
        let (luma, colours) = blocks.split_at(if blocks.len() == segment::BLOCKS {
            blocks.len() / 2
        } else {
            blocks.len() - 2
        });
        let across = if arrangement == Arrangement::Row { luma.len() } else { 2 };
        for (index, block) in luma.iter().enumerate() {
            let place = (x + index % across * SIDE, y + index / across * SIDE);
            self.put(0, place, block, SIDE, 0);
        }
        let (step_x, step_y) = chroma.steps();
        let (x, y) = (x / step_x as usize, y / step_y as usize);
        // the first is the red one
        for (blocks, plane) in colours.chunks_exact(colours.len() / 2).zip([2, 1]) {
            for (index, block) in blocks.iter().enumerate() {
                match arrangement {
                    Arrangement::Narrow => {
                        self.put(plane, (x, y), block, HALF, 0);
                        self.put(plane, (x, y + SIDE), block, HALF, HALF);
                    }
                    Arrangement::Row => self.put(plane, (x + index * SIDE, y), block, SIDE, 0),
                    Arrangement::Square => self.put(plane, (x, y + index * SIDE), block, SIDE, 0),
                }
            }
        }
    }
}

fn samples_of(block: &CodedBlock) -> Samples {
    let range = Range::new(BITS, 1.0);
    if block.is_flat {
        [[flat_sample(block.coefficients[0][0], range); SIDE]; SIDE]
    } else {
        samples(&block.coefficients, range)
    }
}

/// In high definition both blocks of a pair one above the other may have the lines of one field each.
fn mix_fields(blocks: &mut [Samples; segment::BLOCKS]) {
    const PAIRS: [(usize, usize); 4] = [(0, 2), (1, 3), (4, 5), (6, 7)];
    for (upper, lower) in PAIRS {
        let fields = [blocks[upper], blocks[lower]];
        let line = |number: usize| fields[number % 2][number / 2];
        blocks[upper] = std::array::from_fn(line);
        blocks[lower] = std::array::from_fn(|number| line(SIDE + number));
    }
}

/// The macroblocks of a part of a frame, and the first damage in it.
struct Part {
    macroblocks: Vec<(Position, [Samples; segment::BLOCKS])>,
    damage: Option<Error>,
}

fn decode_part(layout: &Layout, data: &[u8; SEQUENCE], number: usize, offset: u64, only_checks: bool) -> Part {
    let coding = layout.coding();
    let mut part = Part {
        macroblocks: Vec::with_capacity(if only_checks { 0 } else { SEGMENTS_IN_SEQUENCE * SEGMENT }),
        damage: None,
    };
    let is_empty = layout.position(number, 0, 0).is_none();
    if is_empty || interrupt::requested() {
        return part;
    }
    let mut segment = Segment::new();
    let mut compressed = [0; SEGMENT * DIF_BLOCK];
    for index in 0..SEGMENTS_IN_SEQUENCE {
        let starts: [usize; SEGMENT] = std::array::from_fn(|block| video_block(index * SEGMENT + block));
        for (block, (to, start)) in compressed
            .as_chunks_mut::<DIF_BLOCK>()
            .0
            .iter_mut()
            .zip(starts)
            .enumerate()
        {
            to.copy_from_slice(&data[start..start + DIF_BLOCK]);
            if part.damage.is_none() && !is_video_block(to, number % layout.sequences, index * SEGMENT + block) {
                part.damage = Some(Error::Malformed {
                    what: "number of a DV block",
                    offset: offset + start as u64,
                });
            }
        }
        if let Some(damaged) = segment.read(&compressed, coding) {
            part.damage.get_or_insert(Error::Malformed {
                what: "DV coefficients",
                offset: offset + starts[damaged] as u64,
            });
        }
        if !only_checks {
            for (macroblock, blocks) in segment.blocks.iter().enumerate() {
                let Some(position) = layout.position(number, index, macroblock) else {
                    continue;
                };
                let mut samples = std::array::from_fn(|block| {
                    if block < coding.blocks() {
                        samples_of(&blocks[block])
                    } else {
                        Samples::default()
                    }
                });
                let is_mixed = blocks[0].mode == Mode::Fields && position.arrangement == Arrangement::Square;
                if layout.high.is_some() && is_mixed {
                    mix_fields(&mut samples);
                }
                part.macroblocks.push((position, samples));
            }
        }
    }
    part
}

impl VideoDecoder for DvDecoder {
    fn send(&mut self, packet: &Packet<'_>) -> Result<()> {
        if packet.data.is_empty() {
            return Ok(());
        }
        let description = Description::read(&packet.data).map_err(|reason| match reason {
            NoDescription::NotDv => Error::Malformed {
                what: "header of a DV frame",
                offset: packet.offset,
            },
            NoDescription::UnknownFormat => Error::Unsupported("this format of DV".to_owned()),
        })?;
        self.limits.check_frame_size(description.width, description.height)?;
        let layout = Layout::of(&description);
        let parts = packet.data.as_chunks::<SEQUENCE>().0;
        let parts: Vec<_> = parts.iter().take(description.size / SEQUENCE).enumerate().collect();
        let mut result = if packet.data.len() < description.size {
            Err(Error::Truncated {
                what: "DV frame",
                offset: packet.offset + packet.data.len() as u64,
            })
        } else {
            Ok(())
        };
        let only_checks = self.only_checks;
        let parts = parallel::map(self.threads, parts, |(number, data)| {
            decode_part(
                &layout,
                data,
                number,
                packet.offset + (number * SEQUENCE) as u64,
                only_checks,
            )
        });
        let blocks = layout.coding().blocks();
        let mut picture = Picture::new(&description);
        for part in parts {
            for (position, macroblock) in &part.macroblocks {
                picture.put_macroblock(layout.chroma, *position, &macroblock[..blocks]);
            }
            if let Some(damage) = part.damage {
                result = result.and(Err(damage));
            }
        }
        self.ready.push_back(Frame {
            width: description.width,
            height: description.height,
            chroma: description.chroma,
            bit_depth: BITS as u8,
            color: ColorInfo::default(),
            pixel_aspect: description.pixel_aspect,
            pts: packet.pts,
            damaged: result.is_err(),
            lost_blocks: None,
            planes: picture.planes.map(Plane::U8),
            alpha: None,
        });
        result
    }

    fn receive(&mut self) -> Option<Frame> {
        self.ready.pop_front()
    }

    fn only_check(&mut self) {
        self.only_checks = true;
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }

    fn set_threads(&mut self, count: usize) {
        self.threads = count;
    }
}
