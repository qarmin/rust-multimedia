//! H.264 decoder written from ITU-T H.264 (08/2021): all of Baseline, Main and High up to 14 bits and 4:4:4, interlaced
//! video, lossless macroblocks, and the slices in partitions and switching slices of the Extended profile.

#![expect(
    clippy::indexing_slicing,
    reason = "indices follow from sizes that were checked when a picture begins, fixed arrays are indexed by masked numbers"
)]
#![expect(
    clippy::inline_always,
    reason = "kernels are only fast as part of the function for a set of instructions"
)]

pub(crate) mod bits;
#[cfg(all(test, feature = "containers"))]
mod corpus_tests;
mod decoder;
mod decoding;
mod entropy;
mod fault;
mod guess;
mod links;
mod order;
mod output;
mod parameters;
mod picture;
mod planner;
mod prediction;
mod recognizer;
mod references;
mod refresh;
mod scaling;
mod slice_header;
mod stand_in;
mod tables;
mod transform;
mod units;
mod workers;
mod x264_sets;

use std::collections::VecDeque;

pub use links::H264Follower;
pub use planner::{H264Planner, ListEntry, PictureJob, SliceJob, SliceType, SliceWeights, StoredFrame};
#[cfg(test)]
pub use planner::{PictureFacts, SequenceFacts};
pub use recognizer::Recognizer;

use crate::decoders::{
    common::{
        Shade, StandIn, VideoDecoder,
        bit_reader::BitReader,
        error::{Error, Result},
        guessing::Counted,
        limits::{Cancel, Limits},
        links::Need,
        media::{Chroma, Frame, Packet},
        nal::{Framing, NalUnits, PictureSearch, UnitRole},
    },
    h264::{
        bits::{unescape, unsigned},
        decoder::Decoder,
        parameters::sequence::{MACROBLOCK, Sequence},
        units::{UnitType, has_forbidden_bit, unit_type},
    },
};

/// Bounds the memory for pictures in progress.
const MAX_PICTURES_AT_ONCE: usize = 8;
const START_CODE_PREFIX: &[u8] = &[0, 0];
/// No header of a slice is longer.
const MAX_HEADER_BYTES: usize = 1 << 12;

/// How the packets of a track with this configuration are framed.
pub fn framing(config: &[u8]) -> Framing {
    const LENGTH_SIZE_AT: usize = 4;
    match config.get(LENGTH_SIZE_AT) {
        Some(byte) if !config.starts_with(START_CODE_PREFIX) => Framing::Length(usize::from(byte & 3) + 1),
        _ => Framing::StartCodes,
    }
}

/// `None` when the unit is no sequence parameter set, zeros when it is a broken one.
pub fn picture_size(unit: &[u8]) -> Option<(u32, u32)> {
    let payload = payload_of(unit, UnitType::SequenceSet)?;
    let size = |sequence: Sequence| (sequence.crop.width, sequence.crop.height);
    Some(Sequence::parse(&unescape(payload)).map_or((0, 0), size))
}

/// Frames in a time and that time in seconds, from a sequence parameter set.
pub fn frame_rate(unit: &[u8]) -> Option<(u32, u32)> {
    let payload = payload_of(unit, UnitType::SequenceSet)?;
    Sequence::parse(&unescape(payload)).ok()?.frame_rate()
}

/// The pictures that the data seems to have.
pub fn count_pictures(data: &[u8], cancel: &Cancel) -> Result<Counted> {
    guess::count_pictures(data, cancel)
}

/// Finds parameter sets with which the pictures of the first stream in the data can be decoded.
pub fn guess(data: &[u8], threads: usize, cancel: &Cancel) -> Result<Option<Vec<Vec<u8>>>> {
    match x264_sets::guess(data, threads, cancel)? {
        Some(sets) => Ok(Some(sets.into())),
        None => guess::guess(data, threads, cancel),
    }
}

/// The unit behind its header when it has this type.
fn payload_of(unit: &[u8], kind: UnitType) -> Option<&[u8]> {
    let (&header, payload) = unit.split_first()?;
    (unit_type(header) == kind).then_some(payload)
}

/// `nal_ref_idc` is zero.
pub fn is_disposable(unit: &[u8], _layers: u8) -> bool {
    unit.first().is_some_and(|header| header & 0x60 == 0)
}

/// Whether the unit is supplemental information with a recovery point at this very picture: whoever starts to decode here
/// gets all pictures shown from now on.
pub fn is_recovery_point(unit: &[u8]) -> bool {
    pictures_until_recovery(unit) == Some(0)
}

/// How many pictures after this one the first is that comes out right for those who start to decode here, `None` when the
/// unit is no message about a recovery point.
pub fn pictures_until_recovery(unit: &[u8]) -> Option<u32> {
    unsigned(&mut BitReader::new(recovery_point(unit)?)).ok()
}

/// The message about a recovery point.
fn recovery_point(unit: &[u8]) -> Option<&[u8]> {
    const RECOVERY_POINT: usize = 6;
    const LONGER: u8 = 0xFF;
    let mut rest = payload_of(unit, UnitType::Message)?;
    // the message is so short that no byte of it needs an escape
    while rest.len() > 2 {
        let mut number = || {
            let longer = rest.iter().take_while(|&&byte| byte == LONGER).count();
            let last = rest.get(longer).copied().unwrap_or(0);
            rest = rest.get(longer + 1..).unwrap_or_default();
            longer * usize::from(LONGER) + usize::from(last)
        };
        let (kind, size) = (number(), number());
        if kind == RECOVERY_POINT {
            return (!rest.is_empty()).then_some(rest);
        }
        rest = rest.get(size..).unwrap_or_default();
    }
    None
}

/// Whether the picture of the unit is predicted from others, so that nobody can start to decode with it. A recovery point
/// says that pictures become right after some time. `None` when the unit does not tell.
pub fn is_predicted(unit: &[u8]) -> Option<bool> {
    /// Room for the number of the first macroblock and the kind.
    const LONGEST_NUMBERS: usize = 12;
    /// `slice_type` of table 7-6; the same number plus five says that it holds for the whole picture.
    const KINDS: u32 = 5;
    const I: u32 = 2;
    const SI: u32 = 4;
    if payload_of(unit, UnitType::IdrSlice).is_some() || recovery_point(unit).is_some() {
        return Some(false);
    }
    let payload = payload_of(unit, UnitType::Slice).or_else(|| payload_of(unit, UnitType::SliceHeaders))?;
    let start = unescape(payload.get(..LONGEST_NUMBERS).unwrap_or(payload));
    let mut bits = BitReader::new(&start);
    let _first_macroblock = unsigned(&mut bits).ok()?;
    let kind = unsigned(&mut bits).ok()?;
    (kind < 2 * KINDS).then_some(!matches!(kind % KINDS, I | SI))
}

/// Whether the unit tells that the stream comes from x264, whose deviations a decoder has to follow.
pub fn is_note_of_x264(unit: &[u8]) -> bool {
    version_of_encoder(unit).is_some()
}

/// Of x264. In those before it 8x8 blocks of 4:4:4 had other contexts, and those without loss another prediction.
const FIRST_CORRECT_VERSION: u32 = 151;

/// The version that x264 leaves in a message.
fn version_of_encoder(unit: &[u8]) -> Option<u32> {
    const NOTE: &[u8] = b"x264 - core ";
    let message = payload_of(unit, UnitType::Message)?;
    let start = memchr::memmem::find(message, NOTE)? + NOTE.len();
    let digits = message
        .get(start..)?
        .iter()
        .map_while(|&byte| char::from(byte).to_digit(10));
    digits
        .take(4)
        .fold(None, |number, digit| Some(number.unwrap_or(0) * 10 + digit))
}

pub fn role(header: u8) -> UnitRole {
    match unit_type(header) {
        UnitType::IdrSlice => UnitRole::Restart,
        UnitType::Slice
        | UnitType::SliceHeaders
        | UnitType::IntraCoefficients
        | UnitType::InterCoefficients
        | UnitType::OtherSlice => UnitRole::Picture,
        UnitType::SequenceSet | UnitType::PictureSet => UnitRole::ParameterSet,
        UnitType::Message
        | UnitType::Delimiter
        | UnitType::End
        | UnitType::Filler
        | UnitType::Extension
        | UnitType::SubsetSequenceSet => UnitRole::Other,
        UnitType::Unknown => UnitRole::Strange,
    }
}

pub struct H264Decoder {
    decoder: Decoder,
    framing: Framing,
    limits: Limits,
    /// See [`VideoDecoder::set_threads`]; the first packet is decoded without them.
    threads: usize,
    /// Only the headers of the pictures that come now matter.
    leaves_out: bool,
    /// See [`VideoDecoder::only_check`].
    only_checks: bool,
    /// The configuration, until the first packet shows whose rules the encoder followed.
    untried_config: Option<Vec<u8>>,
    /// See [`VideoDecoder::next_error`].
    other_errors: VecDeque<Error>,
    /// See [`VideoDecoder::shade_next`].
    shaded: Option<(Shade, Vec<usize>)>,
}

impl H264Decoder {
    /// `config` is an `avcC` record, or empty or in Annex B form when the packets use start codes.
    pub fn new(config: &[u8], limits: Limits) -> Result<Self> {
        let mut decoder = Self {
            decoder: Decoder::default(),
            framing: Framing::StartCodes,
            limits,
            threads: 1,
            leaves_out: false,
            only_checks: false,
            untried_config: Some(config.to_vec()),
            other_errors: VecDeque::new(),
            shaded: None,
        };
        decoder.configure(config)?;
        Ok(decoder)
    }

    fn configure(&mut self, config: &[u8]) -> Result<()> {
        if config.is_empty() || config.starts_with(START_CODE_PREFIX) {
            for unit in NalUnits::new(config, Framing::StartCodes, 0) {
                let (offset, unit) = unit?;
                self.decode(unit, offset, None)?;
            }
            return Ok(());
        }
        self.framing = framing(config);
        for unit in sets_of_record(config)? {
            self.decode(unit, 0, None)?;
        }
        Ok(())
    }

    fn decode(&mut self, unit: &[u8], offset: u64, pts: Option<i64>) -> Result<()> {
        if let Some(payload) = payload_of(unit, UnitType::SequenceSet)
            && let Ok(sequence) = Sequence::parse(&unescape(payload))
        {
            self.limits
                .check_frame_size(sequence.width * MACROBLOCK, sequence.height * MACROBLOCK)?;
        }
        if let Some(version) = version_of_encoder(unit) {
            self.decoder.follow_x264(version < FIRST_CORRECT_VERSION);
        }
        self.decoder.decode(unit, offset, pts).map_err(|fault| fault.at(offset))
    }

    /// Old versions of x264 deviate in 4:4:4, and files may lack the note that names the version. The first picture tells
    /// when only their rules decode it.
    fn follow_old_encoder(&self, config: &[u8], packet: &Packet<'_>) -> Option<Self> {
        let sequence = self.decoder.sequence()?;
        if sequence.format.coded_chroma() != Chroma::Yuv444 {
            return None;
        }
        let mut other = Self::new(config, self.limits).ok()?;
        other.untried_config = None;
        other.decoder.follow_x264(true);
        if self.only_checks {
            other.only_check();
        }
        other.send_units(packet).ok().map(|()| other)
    }

    fn leave_out(&mut self, is_unneeded: bool) {
        self.leaves_out = is_unneeded;
        self.decoder.leave_out(is_unneeded);
    }

    fn send_units(&mut self, packet: &Packet<'_>) -> Result<()> {
        self.decoder.take_links();
        let mut first_error = (packet.new_config.as_ref()).and_then(|config| self.configure(config).err());
        let mut pictures = PictureSearch::default();
        for unit in NalUnits::new(&packet.data, self.framing, packet.offset) {
            if let Ok((_, unit)) = &unit {
                pictures.add(unit, role);
            }
            let result = unit.and_then(|(offset, unit)| match unit.first() {
                Some(&header) if has_forbidden_bit(header) => Err(Error::Malformed {
                    what: "NAL unit header",
                    offset,
                }),
                Some(&header) if self.leaves_out && role(header) != UnitRole::ParameterSet => {
                    let head = unit.get(..MAX_HEADER_BYTES).unwrap_or(unit);
                    self.decode(head, offset, packet.pts)
                }
                _ => self.decode(unit, offset, packet.pts),
            });
            if let Err(error) = result {
                first_error.get_or_insert(error);
            }
        }
        if let Err(error) = pictures.finish(packet.offset) {
            first_error.get_or_insert(error);
        }
        // a stream without a container is cut into packets where a slice has the first macroblock
        let may_continue = self.framing == Framing::StartCodes
            && (self.decoder.sequence())
                .is_some_and(|sequence| sequence.allows_any_slice_order || sequence.format.separate_planes);
        if !may_continue {
            self.decoder.finish_picture();
        }
        self.first_of(first_error)
    }

    /// The first fault in pictures that are decoded, or else this error. The others can be asked for.
    fn first_of(&mut self, error: Option<Error>) -> Result<()> {
        let faults = self.decoder.take_faults().into_iter();
        let faults = faults.map(|(fault, offset)| fault.at(offset));
        self.other_errors = faults.chain(error).collect();
        self.other_errors.pop_front().map_or(Ok(()), Err)
    }
}

/// The parameter sets of an `avcC` record, ISO/IEC 14496-15 clause 5.3.3.1.
fn sets_of_record(config: &[u8]) -> Result<Vec<&[u8]>> {
    const HEAD: usize = 5;
    const COUNT_OF_SEQUENCES: u8 = 0x1F;
    const TOO_SHORT: Error = Error::Malformed {
        what: "H.264 configuration record",
        offset: 0,
    };
    let mut rest = config.get(HEAD..).ok_or(TOO_SHORT)?;
    let mut sets = Vec::new();
    for mask in [COUNT_OF_SEQUENCES, u8::MAX] {
        let (count, behind) = rest.split_first().ok_or(TOO_SHORT)?;
        rest = behind;
        for _ in 0..count & mask {
            let (length, behind) = rest.split_first_chunk().ok_or(TOO_SHORT)?;
            let (set, behind) = behind
                .split_at_checked(u16::from_be_bytes(*length).into())
                .ok_or(TOO_SHORT)?;
            sets.push(set);
            rest = behind;
        }
    }
    Ok(sets)
}

impl VideoDecoder for H264Decoder {
    fn send(&mut self, packet: &Packet<'_>) -> Result<()> {
        self.send_needed(packet, &[])
    }

    fn send_needed(&mut self, packet: &Packet<'_>, needs: &[Need]) -> Result<()> {
        self.leave_out(needs.first().is_some_and(|&need| need != Need::Everything));
        self.decoder.shade(self.shaded.take());
        let mut result = self.send_units(packet);
        if !self.leaves_out
            && let Some(config) = self.untried_config.take()
        {
            if result.is_err()
                && let Some(other) = self.follow_old_encoder(&config, packet)
            {
                *self = Self {
                    threads: self.threads,
                    ..other
                };
                result = Ok(());
            }
            self.decoder.set_threads(self.threads);
        }
        result
    }

    fn receive(&mut self) -> Option<Frame> {
        if self.only_checks {
            return None;
        }
        self.decoder.take_frame()
    }

    fn skip(&mut self) -> bool {
        self.decoder.skip_frame()
    }

    fn only_check(&mut self) {
        self.only_checks = true;
        self.decoder.leave_out_samples();
    }

    fn flush(&mut self) -> Result<()> {
        self.decoder.finish();
        self.first_of(None)
    }

    fn next_error(&mut self) -> Option<Error> {
        self.other_errors.pop_front()
    }

    fn set_threads(&mut self, count: usize) {
        self.threads = count.min(MAX_PICTURES_AT_ONCE);
        if self.untried_config.is_none() {
            self.decoder.set_threads(self.threads);
        }
    }

    fn stand_in(&mut self, packet: &Packet<'_>) -> Option<StandIn> {
        let units = NalUnits::new(&packet.data, self.framing, packet.offset).flatten();
        let units: Vec<_> = units.map(|(_, unit)| unit).collect();
        let delimiter = units
            .first()
            .filter(|unit| payload_of(unit, UnitType::Delimiter).is_some());
        let (slices, mut stand_in) = self.decoder.stand_in(units.iter().copied())?;
        for unit in delimiter.copied().into_iter().chain(slices.iter().map(Vec::as_slice)) {
            self.framing.append(unit, &mut stand_in.data);
        }
        Some(stand_in)
    }

    fn shade_next(&mut self, shade: Shade, slices: &[usize]) {
        self.shaded = Some((shade, slices.to_vec()));
    }

    fn shade_unknown(&mut self, shade: Shade) {
        self.decoder.shade_unknown(shade);
    }
}

#[cfg(test)]
mod tests {
    use super::{is_predicted, is_recovery_point, pictures_until_recovery, version_of_encoder};

    #[test]
    fn versions_of_x264_are_recognized() {
        let version = |text: &str| version_of_encoder(&[&[6, 5, 40], text.as_bytes()].concat());
        assert_eq!(version("x264 - core 129 r2230"), Some(129));
        assert_eq!(version("x264 - core 151"), Some(151));
        assert_eq!(version("x264 - core "), None);
        assert_eq!(version_of_encoder(b"\x65x264 - core 68"), None);
    }

    #[test]
    fn recovery_points_are_found_among_other_messages() {
        // a message of 2 bytes, then the recovery point: no pictures to wait, exact
        assert!(is_recovery_point(&[0x06, 5, 2, 9, 9, 6, 1, 0xC4, 0x80]));
        // two pictures to wait
        assert!(!is_recovery_point(&[0x06, 6, 1, 0x64, 0x80]));
        assert_eq!(pictures_until_recovery(&[0x06, 6, 1, 0x64, 0x80]), Some(2));
        // the same bytes in another unit, and a message that is longer than the unit
        assert!(!is_recovery_point(&[0x09, 6, 1, 0xC4, 0x80]));
        assert!(!is_recovery_point(&[0x06, 0xFF]));
        assert!(!is_recovery_point(&[0x06, 5, 200, 6, 1, 0xC4]));
    }

    #[test]
    fn units_tell_whether_their_picture_is_predicted() {
        // the first macroblock is 0, the kinds are 0 (P), 7 (I) and 10, which does not exist
        assert_eq!(is_predicted(&[0x41, 0b1100_0000]), Some(true));
        assert_eq!(is_predicted(&[0x41, 0b1000_1000]), Some(false));
        assert_eq!(is_predicted(&[0x41, 0b1000_1011]), None);
        assert_eq!(is_predicted(&[0x65, 0b1100_0000]), Some(false));
        // a recovery point after two pictures, a parameter set and nothing
        assert_eq!(is_predicted(&[0x06, 6, 1, 0x64, 0x80]), Some(false));
        assert_eq!(is_predicted(&[0x67, 1, 2, 3]), None);
        assert_eq!(is_predicted(&[]), None);
    }
}
