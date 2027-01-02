//! HEVC decoder, written from ITU-T H.265. [`stream_decoder`] takes NAL units and starts pictures, [`picture_decoder`]
//! decodes one with all of its slices, several of them at once on their own threads.

#![expect(
    clippy::indexing_slicing,
    reason = "indices follow from sizes that the parameter sets were checked for, and from tables"
)]
#![expect(
    clippy::inline_always,
    reason = "loops over samples have to be compiled for AVX2 with all they call"
)]

mod arithmetic;
mod blend;
mod coding_unit;
mod color_transform;
mod context_tables;
#[cfg(all(test, feature = "containers"))]
mod corpus_tests;
mod current_picture;
mod deblock;
mod edges;
mod fault;
mod format;
mod guess;
mod interpolation;
mod intra;
mod layout;
mod links;
mod motion;
mod neighbour_edge;
mod output;
mod palette;
mod picture;
mod picture_buffer;
mod picture_decoder;
mod picture_filter;
mod picture_set;
mod planner;
mod pool;
mod prediction_unit;
mod recognizer;
mod reference_set;
mod residual;
mod residual_block;
mod sao;
mod scaling;
mod scan;
mod scratch;
mod screen_content;
mod sequence;
mod sequence_decoder;
mod shared;
mod slice_decoder;
mod slice_header;
mod stand_in;
mod stream_decoder;
mod transform;
mod transform_unit;
mod unit;
mod vui;
mod weights;

pub use guess::{count_pictures, guess};
pub use links::HevcFollower;
pub use planner::{HevcPlanner, PictureJob, ScalingFacts, SegmentJob, SliceWeights, WeightedReference};
#[cfg(test)]
pub use planner::{PcmFacts, PictureFacts, SequenceFacts, StoredFrame};
pub use recognizer::Recognizer;
pub use slice_header::SliceKind;

/// Steps of the decoding process that an encoder has to repeat.
pub mod steps {
    pub use crate::decoders::hevc::{
        blend::{Target, store_mean, store_one},
        format::Sample,
        interpolation::{BlockSize, Fraction, PREDICTION_STRIDE, Source, interpolate_chroma, interpolate_luma},
        intra::{DC, EDGE_LENGTH, Edge, HORIZONTAL, IntraStyle, PLANAR, VERTICAL, needs_smoothing, predict, smooth},
        transform::{Extent, FACTORS, Precision, SINES, inverse_cosine, inverse_sine},
    };
}

use std::collections::VecDeque;

use crate::decoders::{
    common::{
        References, Shade, StandIn, VideoDecoder,
        error::{Error, Result},
        limits::Limits,
        links::Need,
        media::{Frame, Packet},
        nal::{Framing, NalUnits, PictureSearch, UnitRole},
        reader::ByteReader,
    },
    hevc::{
        sequence::Sequence,
        stand_in::Demand,
        stream_decoder::StreamDecoder,
        unit::{UnitHeader, kind, payload},
    },
};

const START_CODE_PREFIX: &[u8] = &[0, 0];
/// `hvcC` up to the byte with the size of length fields.
const CONFIG_HEAD: usize = 21;
const LENGTH_SIZE_MASK: u8 = 3;

const LAST_NAMED_SLICE: u8 = kind::RASL_R;

/// How the packets of a track with this configuration are framed.
pub fn framing(config: &[u8]) -> Framing {
    match config.get(CONFIG_HEAD) {
        Some(byte) if !config.starts_with(START_CODE_PREFIX) => {
            Framing::Length(usize::from(byte & LENGTH_SIZE_MASK) + 1)
        }
        _ => Framing::StartCodes,
    }
}

pub fn picture_size(unit: &[u8]) -> Option<(u32, u32)> {
    UnitHeader::parse(unit).filter(|header| header.kind == kind::SPS)?;
    Some(Sequence::parse(&payload(unit)).map_or((0, 0), |sequence| sequence.shown_size()))
}

/// `hvcC` for a stream with this sequence parameter set, up to the byte that counts the arrays of parameter sets.
pub fn config_head(unit: &[u8], length_bytes: usize) -> Option<Vec<u8>> {
    /// Repeats the start of `profile_tier_level()`.
    const PROFILE_BYTES: usize = 12;
    let payload = payload(unit);
    let sequence = Sequence::parse(&payload).ok()?;
    let mut config = vec![1];
    config.extend_from_slice(payload.get(1..=PROFILE_BYTES)?);
    let extra_bits = sequence.depths.map(|depth| (depth - 8) as u8);
    // segmentation and parallelism are unknown, average frame rate as well
    config.extend_from_slice(&[0xF0, 0, 0xFC, 0xFC | sequence.chroma_format as u8]);
    config.extend_from_slice(&[0xF8 | extra_bits[0], 0xF8 | extra_bits[1], 0, 0]);
    let layers = sequence.temporal_layers as u8;
    let nested = u8::from(sequence.is_temporally_nested);
    config.push(layers << 3 | nested << 2 | (length_bytes as u8 - 1));
    Some(config)
}

/// The even types below the reserved ones are not referred to by pictures of their own temporal layer, but those of
/// higher layers may do that.
pub fn is_disposable(unit: &[u8], layers: u8) -> bool {
    let kind = unit.first().map_or(u8::MAX, |header| header >> 1 & 0x3F);
    let layer = unit.get(1).map_or(0, |byte| byte & 7);
    kind < kind::BLA_W_LP && kind.is_multiple_of(2) && layer == layers
}

/// Number of temporal layers from a configuration, `None` when it does not say.
pub fn layers(config: &[u8]) -> Option<u8> {
    match framing(config) {
        Framing::Length(_) => config
            .get(CONFIG_HEAD)
            .map(|byte| byte >> 3 & 7)
            .filter(|&layers| layers > 0),
        Framing::StartCodes => NalUnits::new(config, Framing::StartCodes, 0)
            .flatten()
            .find_map(|(_, unit)| layers_of_set(unit)),
    }
}

/// Number of temporal layers if this is a sequence parameter set.
pub fn layers_of_set(unit: &[u8]) -> Option<u8> {
    let is_sequence_set = unit.first().is_some_and(|header| header >> 1 & 0x3F == kind::SPS);
    let head = unit.get(2).filter(|_| is_sequence_set)?;
    Some((head >> 1 & 7) + 1)
}

/// Pictures shown before the random access picture they follow. Those behind a `kind::CRA` picture may refer to the ones before
/// it, and a decoder that starts there skips them.
pub fn is_leading(header: u8) -> bool {
    (kind::RADL_N..=LAST_NAMED_SLICE).contains(&(header >> 1 & 0x3F))
}

/// Those of them that may really refer to the pictures before it.
pub fn needs_past(header: u8) -> bool {
    matches!(header >> 1 & 0x3F, kind::RASL_N | kind::RASL_R)
}

pub fn role(header: u8) -> UnitRole {
    match header >> 1 & 0x3F {
        kind::BLA_W_LP..=kind::CRA => UnitRole::Restart,
        0..=LAST_NAMED_SLICE => UnitRole::Picture,
        kind::VPS..=kind::PPS => UnitRole::ParameterSet,
        35..=kind::SUFFIX_SEI => UnitRole::Other,
        _ => UnitRole::Strange,
    }
}

/// Bounds the memory for pictures in progress.
const MAX_PICTURES_AT_ONCE: usize = 8;

pub struct HevcDecoder {
    stream: StreamDecoder,
    framing: Framing,
    /// Only the headers of the pictures that come now matter.
    leaves_out: bool,
    /// See [`VideoDecoder::next_error`].
    other_errors: VecDeque<Error>,
    /// See [`VideoDecoder::shade_next`].
    shaded: Option<(Shade, Vec<usize>)>,
}

/// No header of a slice is longer.
const MAX_HEADER_BYTES: usize = 1 << 13;

impl HevcDecoder {
    /// `config` is an `hvcC` record, or empty or in Annex B form when the packets use start codes.
    pub fn new(config: &[u8], limits: Limits) -> Result<Self> {
        let mut decoder = Self {
            stream: StreamDecoder::new(&limits),
            framing: Framing::StartCodes,
            leaves_out: false,
            other_errors: VecDeque::new(),
            shaded: None,
        };
        decoder.configure(config)?;
        Ok(decoder)
    }

    fn configure(&mut self, config: &[u8]) -> Result<()> {
        self.framing = framing(config);
        if self.framing == Framing::StartCodes {
            for unit in NalUnits::new(config, Framing::StartCodes, 0) {
                self.decode(unit?.1, 0)?;
            }
            return Ok(());
        }
        let mut reader = ByteReader::new(config, 0, "hvcC box");
        reader.skip(CONFIG_HEAD + 1)?;
        let arrays = reader.u8()?;
        for _ in 0..arrays {
            reader.skip(1)?;
            let count = reader.u16_be()?;
            for _ in 0..count {
                let length = reader.u16_be()?;
                let unit = reader.bytes(usize::from(length))?;
                self.decode(unit, 0)?;
            }
        }
        Ok(())
    }

    fn decode(&mut self, unit: &[u8], offset: u64) -> Result<()> {
        if unit.is_empty() {
            return Ok(());
        }
        self.stream.decode(unit, offset).map_err(|fault| fault.at(offset))
    }

    fn leave_out(&mut self, is_unneeded: bool) {
        self.leaves_out = is_unneeded;
        self.stream.leave_out(is_unneeded);
    }

    fn send_units(&mut self, packet: &Packet<'_>) -> Result<()> {
        self.stream.take_links();
        let mut errors = Vec::new();
        if let Some(config) = &packet.new_config
            && let Err(error) = self.configure(config)
        {
            errors.push((packet.offset, error));
        }
        let mut pictures = PictureSearch::default();
        self.stream.set_pts(packet.pts);
        for unit in NalUnits::new(&packet.data, self.framing, packet.offset) {
            let (offset, unit) = match unit {
                Ok(unit) => unit,
                Err(error) => {
                    errors.push((packet.offset, error));
                    continue;
                }
            };
            pictures.add(unit, role);
            let unit = match unit.first() {
                Some(&header) if self.leaves_out && role(header) != UnitRole::ParameterSet => {
                    unit.get(..MAX_HEADER_BYTES).unwrap_or(unit)
                }
                _ => unit,
            };
            if let Err(error) = self.decode(unit, offset) {
                errors.push((offset, error));
            }
        }
        self.stream.finish_picture();
        if let Err(error) = pictures.finish(packet.offset) {
            errors.push((packet.offset + packet.data.len() as u64, error));
        }
        errors.extend(self.faults());
        // blocks are decoded after all units were seen, on threads even later
        errors.sort_by_key(|&(offset, _)| offset);
        self.first_of(errors)
    }

    /// The others can be asked for.
    fn first_of(&mut self, errors: impl IntoIterator<Item = (u64, Error)>) -> Result<()> {
        self.other_errors = errors.into_iter().map(|(_, error)| error).collect();
        self.other_errors.pop_front().map_or(Ok(()), Err)
    }

    fn faults(&mut self) -> impl Iterator<Item = (u64, Error)> + use<> {
        let faults = self.stream.take_faults();
        faults.into_iter().map(|(fault, offset)| (offset, fault.at(offset)))
    }
}

impl VideoDecoder for HevcDecoder {
    fn send(&mut self, packet: &Packet<'_>) -> Result<()> {
        self.send_needed(packet, &[])
    }

    fn send_needed(&mut self, packet: &Packet<'_>, needs: &[Need]) -> Result<()> {
        self.leave_out(needs.first().is_some_and(|&need| need != Need::Everything));
        self.stream.shade(self.shaded.take());
        self.send_units(packet)
    }

    fn receive(&mut self) -> Option<Frame> {
        self.stream.next_frame()
    }

    fn skip(&mut self) -> bool {
        self.stream.skip_frame()
    }

    fn only_check(&mut self) {
        self.stream.leave_out_samples();
    }

    fn flush(&mut self) -> Result<()> {
        self.stream.flush();
        let faults = self.faults();
        self.first_of(faults)
    }

    fn next_error(&mut self) -> Option<Error> {
        self.other_errors.pop_front()
    }

    fn set_threads(&mut self, count: usize) {
        self.stream.set_threads(count.min(MAX_PICTURES_AT_ONCE));
    }

    fn stand_in(&mut self, packet: &Packet<'_>) -> Option<StandIn> {
        let units = NalUnits::new(&packet.data, self.framing, packet.offset).flatten();
        let units: Vec<_> = units.collect();
        let is_kept = |unit: &&[u8]| {
            let header = unit.first();
            header.is_some_and(|&header| header >> 1 == kind::DELIMITER || role(header) == UnitRole::ParameterSet)
        };
        let kept = units.iter().map(|&(_, unit)| unit).filter(is_kept);
        let (slices, mut stand_in) = self.stream.stand_in(units.iter().copied())?;
        for unit in kept.chain(slices.iter().map(Vec::as_slice)) {
            self.framing.append(unit, &mut stand_in.data);
        }
        Some(stand_in)
    }

    fn references(&mut self, packet: &Packet<'_>) -> References {
        let units = NalUnits::new(&packet.data, self.framing, packet.offset).flatten();
        let units: Vec<_> = units.collect();
        let (demand, changed) = self.stream.demand(&units, packet.pts);
        match demand {
            Demand::Met => return References::Present,
            Demand::Unmet => return References::Missing,
            Demand::With(_) => {}
        }
        let mut data = Vec::new();
        for (index, &(_, unit)) in units.iter().enumerate() {
            let other = changed.iter().find(|&&(place, _)| place == index);
            self.framing.append(other.map_or(unit, |(_, unit)| unit), &mut data);
        }
        References::Replaced(data)
    }

    fn shade_next(&mut self, shade: Shade, slices: &[usize]) {
        self.shaded = Some((shade, slices.to_vec()));
    }
}
