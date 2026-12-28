//! Tells hardware how to decode the frames of a stream. The headers and the stored frames are all it takes for that.

use std::collections::VecDeque;

use super::{
    MISSING_REFERENCE,
    block::Interpolation,
    frame_filter::levels,
    header::{ContextReset, Format, FrameHeader, FrameKind, Header, Persistent, Size},
    inter::is_usable,
    segmentation::SEGMENTS,
    superframe,
    tile::quantizers,
    tiles::{open_bits, split_tiles},
};
use crate::decoders::common::{
    accelerated::{FrameShape, PicturePlanner, ShownPicture, Step},
    error::{Error, Result},
    limits::Limits,
    media::{Chroma, Packet},
};

const SLOTS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameType {
    Key,
    /// Intra blocks only, other frames stay available.
    Intra,
    Inter,
}

/// New segments of the blocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MapFacts {
    /// `segmentation_tree_probs`
    pub tree: [u8; 7],
    /// `segmentation_pred_prob`, `None` without `segmentation_temporal_update`.
    pub prediction: Option<[u8; 3]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SegmentFacts {
    /// The only reference of its blocks: 0 for intra blocks, 1 to 3 as in [`FrameJob::references`].
    pub reference: Option<u8>,
    pub skips: bool,
    /// Of the loop filter by reference, 0 for intra blocks, and by whether the block has a vector.
    pub levels: [[u8; 2]; 4],
    /// Quantizers of DC and AC, for luma and chroma.
    pub quantizers: [[i32; 2]; 2],
}

/// What drivers want that work out the values of the segments on their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodedFacts {
    /// `loop_filter_ref_deltas` and `loop_filter_mode_deltas`, `None` without `loop_filter_delta_enabled`.
    pub filter_deltas: Option<([i8; 4], [i8; 2])>,
    /// `base_q_idx`
    pub quantizer: u8,
    /// Of DC of luma, and of DC and AC of chroma.
    pub quantizer_deltas: [i32; 3],
    /// `segmentation_abs_or_delta_update`
    pub is_absolute: bool,
    /// Quantizer, filter level, reference and skip flag by segment.
    pub features: [[Option<i16>; 4]; SEGMENTS],
}

/// A frame to decode, with the syntax elements of its uncompressed header, section 7.2.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameJob {
    pub surface: u32,
    /// The whole frame with both headers.
    pub data: Vec<u8>,
    /// Bytes of the uncompressed header.
    pub header_size: usize,
    /// Bytes of the compressed header.
    pub compressed_size: usize,
    pub width: u32,
    pub height: u32,
    pub chroma: Chroma,
    pub bit_depth: u8,
    pub profile: u8,
    pub kind: FrameType,
    pub is_shown: bool,
    /// `error_resilient_mode`
    pub is_resilient: bool,
    /// `UsePrevFrameMvs`, section 7.2: the vectors of the frame decoded before help to predict those of this one.
    pub uses_previous_motion: bool,
    /// `reset_frame_context`, 0 where the header does not have it.
    pub reset: u8,
    /// Surfaces of the stored frames.
    pub stored: [Option<u32>; SLOTS],
    /// Places in [`stored`](Self::stored) of the last, the golden and the alternate frame.
    pub references: [usize; 3],
    pub sign_bias: [bool; 3],
    pub high_precision: bool,
    /// `None` when every block chooses its own.
    pub interpolation: Option<Interpolation>,
    /// `refresh_frame_context`
    pub saves_context: bool,
    /// The opposite of `frame_parallel_decoding_mode`.
    pub adapts_context: bool,
    pub context: usize,
    pub is_lossless: bool,
    pub filter_level: u8,
    pub filter_sharpness: u8,
    pub tile_columns_log2: usize,
    pub tile_rows_log2: usize,
    pub is_segmented: bool,
    pub map: Option<MapFacts>,
    /// Only the first one counts when the frame is not segmented.
    pub segments: [SegmentFacts; SEGMENTS],
    pub coded: CodedFacts,
}

#[derive(Clone, Copy)]
struct Stored {
    surface: u32,
    size: Size,
    format: Format,
}

pub struct Vp9Planner {
    limits: Limits,
    persistent: Persistent,
    stored: [Option<Stored>; SLOTS],
    steps: VecDeque<Step<FrameJob>>,
    /// Size of the last frame if it was shown.
    previous: Option<Size>,
    /// Surfaces that were decoded into.
    used: Vec<u32>,
    next: u32,
}

impl Vp9Planner {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            persistent: Persistent::default(),
            stored: [None; SLOTS],
            steps: VecDeque::new(),
            previous: None,
            used: Vec::new(),
            next: 0,
        }
    }

    fn plan_frame(&mut self, data: &[u8], packet: &Packet<'_>) -> Result<()> {
        let malformed = |what| Error::Malformed {
            what,
            offset: packet.offset,
        };
        let sizes = self.stored.map(|stored| stored.map(|stored| stored.size));
        let (header, header_size) = self.persistent.read_header(data, &sizes).map_err(malformed)?;
        let header = match header {
            Header::Existing(slot) => {
                let stored = self.stored[slot].ok_or(malformed(MISSING_REFERENCE))?;
                self.show(stored, packet.pts);
                return Ok(());
            }
            Header::Frame(header) => header,
        };
        let (size, format) = (header.size, self.persistent.format);
        self.limits.check_frame_size(size.width as u32, size.height as u32)?;
        if !header.is_intra() && header.references.iter().all(|&slot| self.stored[slot].is_none()) {
            return Err(malformed(MISSING_REFERENCE));
        }
        let rest = data.get(header_size..).unwrap_or_default();
        let (compressed, tiles) = rest
            .split_at_checked(header.compressed_size)
            .ok_or(malformed("size of the compressed VP9 header"))?;
        open_bits(compressed).ok_or(malformed("start of the compressed VP9 header"))?;
        self.check_for_hardware(&header, tiles)?;

        self.next = self.next.wrapping_add(1);
        let stored = Stored {
            surface: self.next,
            size,
            format,
        };
        let job = self.job(&header, stored, data, header_size);
        self.previous = header.is_shown.then_some(size);
        self.used.push(stored.surface);
        self.steps.push_back(Step::Decode(job));
        for (index, slot) in self.stored.iter_mut().enumerate() {
            if header.refresh >> index & 1 == 1 {
                *slot = Some(stored);
            }
        }
        if header.is_shown {
            self.show(stored, packet.pts);
        }
        Ok(())
    }

    /// Damage that would only show in the blocks is left to the decoder, as drivers trust the sizes of tiles and the
    /// references.
    fn check_for_hardware(&self, header: &FrameHeader, tiles: &[u8]) -> Result<()> {
        let refused = |what: &str| Error::Unsupported(format!("VP9 in hardware: {what}"));
        let (tiles, fault) = split_tiles(tiles, 1 << (header.tile_columns_log2 + header.tile_rows_log2));
        if fault.is_some() || tiles.iter().any(|&(_, tile)| open_bits(tile).is_none()) {
            return Err(refused("damaged tiles"));
        }
        let format = self.persistent.format;
        let is_there = |&slot: &usize| {
            self.stored[slot].is_some_and(|stored| stored.format == format && is_usable(stored.size, header.size))
        };
        if header.is_intra() || header.references.iter().all(is_there) {
            Ok(())
        } else {
            Err(refused("a reference that does not fit"))
        }
    }

    fn job(&self, header: &FrameHeader, target: Stored, data: &[u8], header_size: usize) -> FrameJob {
        let Persistent {
            format,
            filter,
            segmentation,
        } = &self.persistent;
        let levels = levels(filter, segmentation);
        let quantizers = quantizers(&header.quantization, segmentation, format.bit_depth);
        let is_reset_coded = header.kind != FrameKind::Key && !header.is_resilient;
        let is_common = format.subsampling == [1, 1];
        FrameJob {
            surface: target.surface,
            data: data.to_vec(),
            header_size,
            compressed_size: header.compressed_size,
            width: header.size.width as u32,
            height: header.size.height as u32,
            chroma: format.chroma(),
            bit_depth: format.bit_depth,
            profile: u8::from(!is_common) | u8::from(format.bit_depth > 8) << 1,
            kind: match header.kind {
                FrameKind::Key => FrameType::Key,
                FrameKind::Intra => FrameType::Intra,
                FrameKind::Inter => FrameType::Inter,
            },
            is_shown: header.is_shown,
            is_resilient: header.is_resilient,
            uses_previous_motion: !header.is_resilient && self.previous == Some(header.size),
            reset: match header.reset {
                ContextReset::Current if is_reset_coded => 2,
                ContextReset::All if is_reset_coded => 3,
                _ => 0,
            },
            stored: self.stored.map(|stored| stored.map(|stored| stored.surface)),
            references: header.references,
            sign_bias: [1, 2, 3].map(|reference| header.sign_bias[reference]),
            high_precision: header.high_precision,
            interpolation: header.interpolation,
            saves_context: header.saves_context,
            adapts_context: header.adapts_context,
            context: header.context,
            is_lossless: header.quantization.is_lossless(),
            filter_level: filter.level,
            filter_sharpness: filter.sharpness,
            tile_columns_log2: header.tile_columns_log2,
            tile_rows_log2: header.tile_rows_log2,
            is_segmented: segmentation.is_enabled,
            map: segmentation.map_update.map(|update| MapFacts {
                tree: update.tree,
                prediction: update.prediction,
            }),
            segments: std::array::from_fn(|segment| SegmentFacts {
                reference: segmentation.reference(segment as u8).map(|reference| reference as u8),
                skips: segmentation.skips(segment as u8),
                levels: levels[segment],
                quantizers: quantizers[segment],
            }),
            coded: CodedFacts {
                filter_deltas: filter
                    .uses_deltas
                    .then_some((filter.reference_deltas, filter.mode_deltas)),
                quantizer: header.quantization.base,
                quantizer_deltas: [
                    header.quantization.luma_dc_delta,
                    header.quantization.chroma_dc_delta,
                    header.quantization.chroma_ac_delta,
                ],
                is_absolute: segmentation.is_absolute,
                features: std::array::from_fn(|segment| segmentation.coded_features(segment as u8)),
            },
        }
    }

    fn show(&mut self, stored: Stored, pts: Option<i64>) {
        let Stored { surface, size, format } = stored;
        self.steps.push_back(Step::Show(ShownPicture {
            surface,
            shape: FrameShape {
                left: 0,
                top: 0,
                width: size.width as u32,
                height: size.height as u32,
                chroma: format.chroma(),
                bit_depth: format.bit_depth,
                color: format.color(),
                pixel_aspect: None,
            },
            pts,
            damaged: false,
            only: None,
        }));
    }

    fn release_unused(&mut self) {
        let Self {
            stored, steps, used, ..
        } = self;
        used.retain(|&surface| {
            let is_stored = stored.iter().flatten().any(|stored| stored.surface == surface);
            if !is_stored {
                steps.push_back(Step::Release(surface));
            }
            is_stored
        });
    }
}

impl PicturePlanner for Vp9Planner {
    type Job = FrameJob;

    fn send(&mut self, packet: &Packet<'_>) -> Result<()> {
        // an encoder that drops a frame leaves an empty packet
        if packet.data.is_empty() {
            return Ok(());
        }
        let (frames, fault) = superframe::split(&packet.data);
        let mut result = fault.map_or(Ok(()), |what| {
            Err(Error::Malformed {
                what,
                offset: packet.offset,
            })
        });
        for frame in frames {
            // what hardware cannot do counts more than damage
            if let Err(error) = self.plan_frame(frame, packet)
                && (result.is_ok() || matches!(error, Error::Unsupported(_)))
            {
                result = Err(error);
            }
            self.release_unused();
        }
        result
    }

    fn next_step(&mut self) -> Option<Step<FrameJob>> {
        self.steps.pop_front()
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}
