//! VP9 decoder written from the VP9 Bitstream & Decoding Process Specification, version 0.7.

#![expect(
    clippy::indexing_slicing,
    reason = "all indices follow from the picture size and from tables; a mistake is caught by `Guarded`"
)]

mod adaptation;
mod block;
mod contexts;
#[cfg(all(test, feature = "containers"))]
mod corpus_tests;
mod corrected;
mod decoded;
mod filter;
#[cfg(target_arch = "x86_64")]
mod filter_avx2;
mod filter_bytes;
#[cfg(target_arch = "x86_64")]
mod filter_words_avx2;
mod frame_filter;
mod header;
mod inter;
mod interpolation;
mod intra;
mod knowledge;
mod links;
mod motion;
mod parser;
mod picture;
mod planner;
mod probabilities;
mod probability_tables;
mod quantizer_tables;
mod reconstruction;
mod residual;
mod scan_tables;
mod segmentation;
mod stand_in;
mod superframe;
mod tables;
mod tile;
mod tile_bits;
mod tiles;
mod transform;
#[cfg(target_arch = "x86_64")]
mod transform_avx2;

use std::{collections::VecDeque, sync::Arc};

use block::BlockInfo;
use decoded::Decoded;
use frame_filter::FrameFilter;
use header::{ContextReset, Format, FrameHeader, Header, Persistent, Size, StoredSizes};
use inter::{Source, is_usable};
use knowledge::Knowledge;
use parser::FrameContext;
use picture::{Picture, Sample, Samples};
#[cfg(test)]
pub use planner::{CodedFacts, MapFacts};
use probabilities::Probabilities;
use stand_in::Trust;
use tiles::{Kept, decode_tiles, open_bits};

pub use self::{
    block::Interpolation,
    header::{picture_size, starts_with_key_frame},
    links::Vp9Follower,
    planner::{FrameJob, FrameType, SegmentFacts, Vp9Planner},
};
use crate::decoders::common::{
    References as Needed, StandIn, VideoDecoder,
    error::{Error, Result},
    interrupt,
    limits::Limits,
    links::Need,
    media::{Chroma, ColorInfo, Frame, Matrix, Packet},
    searches::Searches,
};

const MISSING_REFERENCE: &str = "VP9 frame without the frames it depends on";
/// Kept probabilities.
const CONTEXTS: usize = 4;

/// What the next frame may take from the one before it.
#[derive(Clone, Default)]
struct Previous {
    size: Size,
    is_shown: bool,
    is_key: bool,
    blocks: Arc<Vec<BlockInfo>>,
    /// That some of them, or of those that they were predicted from, are not those of the encoder.
    is_doubtful: bool,
}

/// What frames leave behind for later ones.
#[derive(Clone, Default)]
struct State {
    persistent: Persistent,
    contexts: [Probabilities; CONTEXTS],
    /// How much these are those of the encoder.
    trust: [Trust; CONTEXTS],
    stored: [Option<Arc<Picture>>; 8],
    previous: Previous,
    /// Segment of each 8x8 unit, kept while frames do not update it.
    segments: Vec<u8>,
    /// The last picture that was shown, only for a decoder that only checks.
    shown: Option<Arc<Picture>>,
}

impl State {
    fn stored_sizes(&self) -> StoredSizes {
        self.stored
            .each_ref()
            .map(|picture| picture.as_ref().map(|picture| picture.size))
    }
}

/// A picture that nobody has asked for yet. Its samples are copied only when somebody does.
struct Shown {
    picture: Arc<Picture>,
    pts: Option<i64>,
    damaged: bool,
}

pub struct Vp9Decoder {
    limits: Limits,
    state: State,
    /// Where the last packet lies and what was known before it, for [`VideoDecoder::stand_in`].
    before: Option<(u64, State)>,
    /// The 8x8 units of the next frame that are only filled.
    filled: Vec<bool>,
    eight: Kept<u8>,
    sixteen: Kept<u16>,
    ready: VecDeque<Shown>,
    threads: usize,
    searches: Searches,
    /// See [`VideoDecoder::only_check`].
    only_checks: bool,
}

/// Gives access to the buffers of one of the sample types.
trait Stored: Sample {
    fn kept(decoder: &mut Vp9Decoder) -> &mut Kept<Self>;
}

impl Stored for u8 {
    fn kept(decoder: &mut Vp9Decoder) -> &mut Kept<Self> {
        &mut decoder.eight
    }
}

impl Stored for u16 {
    fn kept(decoder: &mut Vp9Decoder) -> &mut Kept<Self> {
        &mut decoder.sixteen
    }
}

impl Vp9Decoder {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            state: State::default(),
            before: None,
            filled: Vec::new(),
            eight: Kept::default(),
            sixteen: Kept::default(),
            ready: VecDeque::new(),
            threads: 1,
            searches: Searches::default(),
            only_checks: false,
        }
    }

    /// Decodes as much of a frame as is needed. An error means that there is no picture, otherwise the result says what is
    /// wrong with it.
    fn decode_frame(&mut self, data: &[u8], packet: &Packet<'_>, need: Need) -> Result<Option<&'static str>> {
        let malformed = |what| Error::Malformed {
            what,
            offset: packet.offset,
        };
        let sizes = self.state.stored_sizes();
        let (header, used) = self.state.persistent.read_header(data, &sizes).map_err(malformed)?;
        let header = match header {
            Header::Existing(index) => {
                let picture = self.state.stored[index].clone().ok_or(malformed(MISSING_REFERENCE))?;
                if need == Need::Everything {
                    self.show(picture, packet.pts, false);
                }
                return Ok(None);
            }
            Header::Frame(header) => header,
        };
        self.limits
            .check_frame_size(header.size.width as u32, header.size.height as u32)?;
        if !header.is_intra()
            && header
                .references
                .iter()
                .all(|&index| self.state.stored[index].is_none())
        {
            return Err(malformed(MISSING_REFERENCE));
        }
        if need == Need::Nothing {
            // later headers may refer to its size
            self.store(
                &header,
                &Arc::new(Picture {
                    size: header.size,
                    format: self.state.persistent.format,
                    samples: Samples::Nothing,
                    known: Vec::new(),
                }),
            );
            return Ok(None);
        }
        let has_samples = need == Need::Everything && !self.only_checks;
        let rest = data.get(used..).unwrap_or_default();
        let (compressed, tiles) = rest
            .split_at_checked(header.compressed_size)
            .ok_or(malformed("size of the compressed VP9 header"))?;
        let result = if self.state.persistent.format.bit_depth == 8 {
            self.decode_samples::<u8>(&header, compressed, tiles, has_samples)
        } else {
            self.decode_samples::<u16>(&header, compressed, tiles, has_samples)
        };
        let (picture, fault) = result.map_err(malformed)?;
        let picture = Arc::new(picture);
        self.store(&header, &picture);
        if header.is_shown && need == Need::Everything {
            self.show(picture, packet.pts, fault.is_some());
        }
        Ok(fault)
    }

    fn store(&mut self, header: &FrameHeader, picture: &Arc<Picture>) {
        for (index, stored) in self.state.stored.iter_mut().enumerate() {
            if header.refresh >> index & 1 == 1 {
                *stored = Some(Arc::clone(picture));
            }
        }
    }

    /// Forgets what a frame that stands on its own must not use.
    fn reset(&mut self, header: &FrameHeader) {
        if self.state.previous.size != header.size || header.is_independent() {
            self.state.segments.clear();
            self.state
                .segments
                .resize(header.size.columns() * header.size.rows(), 0);
        }
        if header.is_independent() {
            match header.reset {
                ContextReset::Nothing => {}
                ContextReset::Current => {
                    self.state.contexts[header.context] = Probabilities::default();
                    self.state.trust[header.context] = Trust::default();
                }
                ContextReset::All => {
                    self.state.contexts = Default::default();
                    self.state.trust = Default::default();
                }
            }
        }
    }

    fn decode_samples<S: Stored>(
        &mut self,
        header: &FrameHeader,
        compressed: &[u8],
        tiles: &[u8],
        has_samples: bool,
    ) -> Result<(Picture, Option<&'static str>), &'static str> {
        self.reset(header);
        let context = header.used_context();
        let mut probabilities = self.state.contexts[context].clone();
        let mut bits = open_bits(compressed).ok_or("start of the compressed VP9 header")?;
        let modes = probabilities.read_updates(&mut bits, header);
        let mut fault = (!bits.is_at_end()).then_some("compressed VP9 header");

        let format = self.state.persistent.format;
        let stored = header.references.map(|index| self.state.stored[index].clone());
        let sources = stored.each_ref().map(|picture| {
            let picture = picture.as_ref().filter(|picture| picture.format == format)?;
            Source::new(S::planes(&picture.samples)?, picture.size, header.size)
        });
        let lacks_references = stored.each_ref().map(|picture| {
            let is_there = |picture: &Arc<Picture>| picture.format == format && is_usable(picture.size, header.size);
            self.only_checks && !picture.as_ref().is_some_and(is_there)
        });
        let (columns, rows) = (header.size.columns(), header.size.rows());
        let previous = std::mem::take(&mut self.state.previous);
        let uses_previous = previous.size == header.size && previous.is_shown && !header.is_resilient;
        let mut decoded = Decoded::new(header.size, &format, self.state.segments.clone(), has_samples);
        let mut kept = std::mem::take(S::kept(self));
        if self.only_checks {
            decoded.known = vec![true; decoded.blocks.len()];
        }
        let knowledge = self.only_checks.then(|| Knowledge {
            references: stored.each_ref().map(Option::as_deref),
            filled: &self.filled,
            size: header.size,
        });
        let segmentation = &self.state.persistent.segmentation;
        let frame = FrameContext {
            header,
            segmentation,
            probabilities: &probabilities,
            modes,
            columns,
            rows,
            previous_blocks: uses_previous.then_some(&previous.blocks[..]),
            previous_segments: &self.state.segments,
            lacks_references,
            knowledge,
        };
        let tile_fault = decode_tiles(tiles, &frame, format, &sources, &mut decoded, &mut kept, self.threads);
        fault = fault.or(tile_fault);
        if interrupt::requested() {
            return Err(interrupt::STOPPED);
        }
        let Decoded {
            mut planes,
            blocks,
            segments,
            counts,
            known,
        } = decoded;
        let filter = &self.state.persistent.filter;
        if filter.level > 0 && has_samples {
            let filter = FrameFilter::new(
                filter,
                segmentation,
                &blocks,
                columns,
                format.subsampling,
                format.bit_depth,
            );
            filter.filter(&mut planes, self.threads);
        }
        if interrupt::requested() {
            return Err(interrupt::STOPPED);
        }
        if header.adapts_context {
            probabilities =
                probabilities.adapted(&self.state.contexts[context], &counts, header, modes, previous.is_key);
        }
        if header.saves_context {
            self.state.contexts[context] = probabilities;
        }
        self.state.segments = segments;
        *S::kept(self) = kept;
        self.state.previous = Previous {
            size: header.size,
            is_shown: header.is_shown,
            is_key: header.kind == header::FrameKind::Key,
            blocks: Arc::new(blocks),
            is_doubtful: uses_previous && previous.is_doubtful,
        };
        let picture = Picture {
            size: header.size,
            format,
            samples: if has_samples { S::wrap(planes) } else { Samples::Nothing },
            known,
        };
        Ok((picture, fault))
    }

    fn show(&mut self, picture: Arc<Picture>, pts: Option<i64>, damaged: bool) {
        if self.only_checks {
            self.state.shown = Some(Arc::clone(&picture));
        }
        self.ready.push_back(Shown { picture, pts, damaged });
    }
}

impl Shown {
    fn to_frame(&self) -> Frame {
        let format = &self.picture.format;
        Frame {
            width: self.picture.size.width as u32,
            height: self.picture.size.height as u32,
            chroma: format.chroma(),
            bit_depth: format.bit_depth,
            color: format.color(),
            pixel_aspect: None,
            pts: self.pts,
            damaged: self.damaged,
            lost_blocks: None,
            planes: self.picture.crop(),
            alpha: None,
        }
    }
}

impl Format {
    const fn chroma(&self) -> Chroma {
        match self.subsampling {
            [0, 0] => Chroma::Yuv444,
            [0, _] => Chroma::Yuv440,
            [_, 0] => Chroma::Yuv422,
            _ => Chroma::Yuv420,
        }
    }

    fn color(&self) -> ColorInfo {
        ColorInfo::of_matrix(self.full_range, matrix(self.color_space))
    }
}

/// `color_space`, VP9 bitstream specification, section 7.2.2.
const fn matrix(color_space: u8) -> Matrix {
    match color_space {
        1 | 3 | 4 => Matrix::Bt601,
        2 => Matrix::Bt709,
        5 => Matrix::Bt2020,
        7 => Matrix::Identity,
        _ => Matrix::Unspecified,
    }
}

impl VideoDecoder for Vp9Decoder {
    fn send(&mut self, packet: &Packet<'_>) -> Result<()> {
        self.send_needed(packet, &[])
    }

    fn send_needed(&mut self, packet: &Packet<'_>, needs: &[Need]) -> Result<()> {
        // an encoder that drops a frame leaves an empty packet
        if packet.data.is_empty() {
            return Ok(());
        }
        if self.only_checks {
            self.before = Some((packet.offset, self.state.clone()));
        }
        let (frames, mut fault) = superframe::split(&packet.data);
        let mut first_error = None;
        for (index, frame) in frames.into_iter().enumerate() {
            if interrupt::requested() {
                break;
            }
            let need = needs.get(index).copied().unwrap_or(Need::Everything);
            match self.decode_frame(frame, packet, need) {
                Ok(what) => fault = fault.or(what),
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
        }
        match (first_error, fault) {
            (Some(error), _) => Err(error),
            (None, Some(what)) => Err(Error::Malformed {
                what,
                offset: packet.offset,
            }),
            (None, None) => Ok(()),
        }
    }

    fn receive(&mut self) -> Option<Frame> {
        if self.only_checks {
            return None;
        }
        self.ready.pop_front().map(|shown| shown.to_frame())
    }

    fn skip(&mut self) -> bool {
        self.ready.pop_front().is_some()
    }

    fn only_check(&mut self) {
        self.only_checks = true;
    }

    fn share_searches(&mut self, searches: &Searches) {
        self.searches = searches.clone();
    }

    fn stand_in(&mut self, packet: &Packet<'_>) -> Option<StandIn> {
        // one that was wiped out was never sent
        if let Some((_, state)) = self.before.take().filter(|(offset, _)| *offset == packet.offset) {
            self.state = state;
        }
        self.replaced(packet)
    }

    fn unknown_share(&self) -> Option<f64> {
        let known = &self.state.shown.as_ref()?.known;
        let unknown = known.iter().filter(|known| !**known).count();
        self.only_checks.then(|| unknown as f64 / known.len().max(1) as f64)
    }

    fn references(&mut self, packet: &Packet<'_>) -> Needed {
        if self.state.has_references(&packet.data) {
            Needed::Present
        } else {
            Needed::Missing
        }
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }

    fn set_threads(&mut self, count: usize) {
        self.threads = count;
    }
}
