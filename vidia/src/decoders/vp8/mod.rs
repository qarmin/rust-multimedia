//! VP8 decoder written from RFC 6386.

#![expect(
    clippy::indexing_slicing,
    reason = "all indices follow from the picture size and from tables; a mistake is caught by `Guarded`"
)]

mod bits;
#[cfg(all(test, feature = "containers"))]
mod corpus_tests;
mod filter;
mod header;
mod interpolation;
mod modes;
mod picture;
mod residual;
pub mod tables;

/// What an encoder needs to predict and rebuild pictures like the decoder.
pub mod rebuilding {
    pub use crate::decoders::vp8::{
        filter::{Strength, filter_picture},
        modes::{BlockMode, LumaMode},
        picture::{Picture, Plane, predict_block},
        residual::{add_inverse_dct, inverse_walsh_hadamard},
    };
}

use std::{collections::VecDeque, sync::Arc};

use bits::{BoolDecoder, HeaderBits};
use filter::{Strength, filter_picture};
use header::{Context, FrameHeader, FrameTag, Refresh};
use modes::{Macroblock, Neighbours, Place, Reference};
use picture::{Interpolation, Picture, reconstruct_inter, reconstruct_intra};
use residual::{EdgeContext, Residual};

use crate::decoders::common::{
    VideoDecoder,
    error::{Error, Result},
    interrupt,
    limits::Limits,
    media::{Chroma, ColorInfo, Frame, Matrix, Packet, Plane},
};

const MACROBLOCK: u32 = 16;
/// Bytes of the size of one token partition.
const PARTITION_SIZE_BYTES: usize = 3;

pub fn starts_with_key_frame(data: &[u8]) -> bool {
    FrameTag::parse(data).is_ok_and(|(tag, _)| tag.is_key)
}

/// Whether the packet can be left out without any effect on other pictures.
pub fn is_disposable(data: &[u8]) -> bool {
    header::is_isolated(data)
}

#[derive(Default)]
struct References {
    last: Option<Arc<Picture>>,
    golden: Option<Arc<Picture>>,
    alternate: Option<Arc<Picture>>,
}

/// A picture that nobody has asked for yet. Its samples are copied only when somebody does.
struct Shown {
    picture: Arc<Picture>,
    size: (u32, u32),
    pts: Option<i64>,
    damaged: bool,
}

pub struct Vp8Decoder {
    limits: Limits,
    size: (u32, u32),
    context: Context,
    references: References,
    /// Segment of each macroblock, kept while frames do not update it.
    segments: Vec<u8>,
    ready: VecDeque<Shown>,
    /// See [`VideoDecoder::only_check`].
    only_checks: bool,
}

impl Vp8Decoder {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            size: (0, 0),
            context: Context::default(),
            references: References::default(),
            segments: Vec::new(),
            ready: VecDeque::new(),
            only_checks: false,
        }
    }

    fn place(&self) -> Place {
        Place {
            column: 0,
            row: 0,
            columns: self.size.0.div_ceil(MACROBLOCK) as usize,
            rows: self.size.1.div_ceil(MACROBLOCK) as usize,
        }
    }
}

/// Token partitions, one for every so many rows of macroblocks.
fn split_partitions(data: &[u8], count: usize) -> Result<Vec<BoolDecoder<'_>>, &'static str> {
    let (sizes, mut rest) = data
        .split_at_checked((count - 1) * PARTITION_SIZE_BYTES)
        .ok_or("VP8 partition sizes")?;
    let mut partitions = Vec::with_capacity(count);
    for &[low, middle, high] in sizes.as_chunks::<PARTITION_SIZE_BYTES>().0 {
        let size = u32::from_le_bytes([low, middle, high, 0]) as usize;
        let (partition, following) = rest.split_at_checked(size).ok_or("VP8 partition size")?;
        partitions.push(BoolDecoder::new(partition));
        rest = following;
    }
    partitions.push(BoolDecoder::new(rest));
    Ok(partitions)
}

struct Decoded {
    picture: Picture,
    header: FrameHeader,
    fault: Option<&'static str>,
}

impl Vp8Decoder {
    fn decode_frame(&mut self, tag: FrameTag, data: &[u8]) -> Result<Decoded, &'static str> {
        let (first, tokens) = data
            .split_at_checked(tag.first_partition)
            .ok_or("size of the first VP8 partition")?;
        let mut bits = BoolDecoder::new(first);
        let header = self.context.read_header(&mut bits, tag.is_key);
        let mut partitions = split_partitions(tokens, header.partitions)?;
        let place = self.place();
        let mut picture = if self.only_checks {
            Picture::default()
        } else {
            Picture::new(place.columns, place.rows)
        };
        let mut strengths = Vec::with_capacity(place.columns * place.rows);
        let mut fault = None;

        let outside = Macroblock::default();
        let mut above_row = vec![outside; place.columns];
        let mut above_contexts = vec![EdgeContext::default(); place.columns];
        let mut residual = Residual::EMPTY;
        let interpolation = Interpolation::of_version(tag.version);
        for row in 0..place.rows {
            if interrupt::requested() {
                return Err(interrupt::STOPPED);
            }
            let count = partitions.len();
            let tokens = &mut partitions[row % count];
            let mut left_context = EdgeContext::default();
            let (mut left, mut above_left) = (outside, outside);
            for column in 0..place.columns {
                let index = row * place.columns + column;
                let above = above_row[column];
                let neighbours = Neighbours {
                    above: &above,
                    left: &left,
                    above_left: &above_left,
                };
                let place = Place { column, row, ..place };
                let old_segment = self.segments[index];
                let block = Macroblock::read(
                    &mut bits,
                    &self.context,
                    &header,
                    tag.is_key,
                    old_segment,
                    &neighbours,
                    place,
                );
                self.segments[index] = block.segment;
                let segment = if self.context.segmentation.enabled {
                    usize::from(block.segment)
                } else {
                    0
                };

                let has_second_luma = block.has_second_luma_transform();
                let above_context = &mut above_contexts[column];
                let is_coded = if block.skip {
                    residual.clear();
                    above_context.clear(has_second_luma);
                    left_context.clear(has_second_luma);
                    false
                } else {
                    residual.read(
                        tokens,
                        &self.context.entropy.tokens,
                        &header.quantizers[segment],
                        has_second_luma,
                        above_context,
                        &mut left_context,
                    )
                };
                let reference = match block.reference {
                    Reference::Intra => None,
                    Reference::Last => Some(&self.references.last),
                    Reference::Golden => Some(&self.references.golden),
                    Reference::Alternate => Some(&self.references.alternate),
                };
                match reference {
                    Some(None) => return Err("VP8 frame without the key frame it depends on"),
                    _ if self.only_checks => {}
                    None => reconstruct_intra(&mut picture, &block, &residual, column, row),
                    Some(Some(reference)) => {
                        reconstruct_inter(&mut picture, reference, &block, &residual, interpolation, column, row);
                    }
                }
                strengths.push(Strength {
                    level: self
                        .context
                        .filter_level(segment, block.reference as usize, block.filter_mode_delta()),
                    inner: is_coded || !has_second_luma,
                });
                above_left = above;
                left = block;
                above_row[column] = block;
            }
        }
        if !bits.is_plausible_end() {
            fault = Some("size of the first VP8 partition");
        } else if !partitions.iter().all(BoolDecoder::is_plausible_end) {
            fault = Some("size of a VP8 token partition");
        }
        if !self.only_checks {
            let filter = self.context.filter;
            filter_picture(
                &mut picture,
                &strengths,
                place.columns,
                filter.simple,
                filter.sharpness,
                tag.is_key,
            );
        }
        Ok(Decoded { picture, header, fault })
    }

    fn update_references(&mut self, picture: &Arc<Picture>, header: &FrameHeader) {
        let References {
            last,
            golden,
            alternate,
        } = &mut self.references;
        match header.alternate {
            Refresh::FromLast => alternate.clone_from(last),
            Refresh::FromOther => alternate.clone_from(golden),
            Refresh::Current | Refresh::Keep => {}
        }
        match header.golden {
            Refresh::FromLast => golden.clone_from(last),
            Refresh::FromOther => golden.clone_from(alternate),
            Refresh::Current | Refresh::Keep => {}
        }
        if header.golden == Refresh::Current {
            *golden = Some(Arc::clone(picture));
        }
        if header.alternate == Refresh::Current {
            *alternate = Some(Arc::clone(picture));
        }
        if header.refresh_last {
            *last = Some(Arc::clone(picture));
        }
    }
}

impl Shown {
    fn to_frame(&self) -> Frame {
        let (width, height) = self.size;
        let [luma, u, v] = &self.picture.planes;
        let cut = |plane: &picture::Plane, (width, height): (u32, u32)| {
            let mut shown = Vec::with_capacity(width as usize * height as usize);
            for row in plane.samples.chunks(plane.width.max(1)).take(height as usize) {
                shown.extend_from_slice(&row[..width as usize]);
            }
            Plane::U8(shown)
        };
        let chroma = Chroma::Yuv420.plane_size(width, height);
        Frame {
            width,
            height,
            chroma: Chroma::Yuv420,
            bit_depth: 8,
            color: ColorInfo::of_matrix(false, Matrix::Bt601),
            pixel_aspect: None,
            pts: self.pts,
            damaged: self.damaged,
            lost_blocks: None,
            planes: [cut(luma, self.size), cut(u, chroma), cut(v, chroma)],
            alpha: None,
        }
    }
}

impl VideoDecoder for Vp8Decoder {
    fn send(&mut self, packet: &Packet<'_>) -> Result<()> {
        // an encoder that drops a frame leaves an empty packet
        if packet.data.is_empty() {
            return Ok(());
        }
        let malformed = |what| Error::Malformed {
            what,
            offset: packet.offset,
        };
        let (tag, data) = FrameTag::parse(&packet.data).map_err(malformed)?;
        if let Some((width, height)) = tag.size {
            self.limits.check_frame_size(width, height)?;
            self.size = (width, height);
            let place = self.place();
            self.segments.clear();
            self.segments.resize(place.columns * place.rows, 0);
        } else if self.references.last.is_none() {
            return Err(malformed("VP8 frame without the key frame it depends on"));
        }
        let decoded = self.decode_frame(tag, data);
        self.context.finish_frame();
        let Decoded { picture, header, fault } = decoded.map_err(malformed)?;
        let picture = Arc::new(picture);
        self.update_references(&picture, &header);
        if tag.is_shown {
            self.ready.push_back(Shown {
                picture,
                size: self.size,
                pts: packet.pts,
                damaged: fault.is_some(),
            });
        }
        fault.map_or(Ok(()), |what| Err(malformed(what)))
    }

    fn receive(&mut self) -> Option<Frame> {
        self.ready.pop_front().map(|shown| shown.to_frame())
    }

    fn skip(&mut self) -> bool {
        self.ready.pop_front().is_some()
    }

    fn only_check(&mut self) {
        self.only_checks = true;
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}
