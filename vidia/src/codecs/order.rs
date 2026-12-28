//! The order in which pictures of H.264 and HEVC are shown, read from their slices without decoding anything.

mod h264;
mod marking;
pub(crate) mod pictures;

use std::{collections::BTreeMap, sync::Arc};

use self::marking::Marking;
use super::{
    cycle::{Cycle, Last, Told},
    h264_sequence::{TimingMessages, bits_from},
    sets::{golomb, samples, skip_layers, unescaped},
};
use crate::{
    decoders::common::{
        bit_reader::BitReader,
        nal::{Framing, NalUnits},
    },
    media::{Packet, Scanning, Track, VideoCodec},
};

/// Pictures are shown in the order of their places.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Place {
    /// Counts the pictures from which nothing is shown before.
    pub(crate) sequence: u32,
    pub(crate) count: i64,
}

/// Follows the packets of a track. It is without a stream for codecs other than these two.
pub(crate) struct Order(Option<Stream>);

impl Order {
    pub(crate) fn new(track: &Track) -> Self {
        Self(Stream::of(track))
    }

    /// `None` when the packet does not tell it.
    pub(crate) fn place(&mut self, packet: &Packet<'_>) -> Option<Place> {
        self.0.as_mut()?.place(packet)
    }

    /// What the first picture in the packet tells about fields, and whether that goes for all others; only for H.264.
    pub(crate) fn scanning(&mut self, packet: &Packet<'_>) -> Option<(Scanning, bool)> {
        let slice = self.0.as_mut()?.first_slice(packet)?;
        Some((slice.scanning?, slice.has_only_frames))
    }
}

/// From a sequence parameter set.
#[derive(Debug, Clone)]
struct Sequence {
    has_separate_planes: bool,
    /// Only for H.264.
    has_chroma: bool,
    /// Bits of the number of a frame, and whether slices tell if they belong to a field; only for H.264.
    frame_number_bits: u32,
    may_have_fields: bool,
    /// Bits of the lower part of the count; `None` when pictures are shown as they are decoded.
    count_bits: Option<u32>,
    cycle: Option<Arc<Cycle>>,
    /// Only for H.264.
    timing: Option<TimingMessages>,
}

/// From a picture parameter set.
#[derive(Debug, Clone, Copy)]
struct Settings {
    sequence: u32,
    tells_output: bool,
    extra_bits: u32,
    /// Slices of frames tell how much later the lines of the bottom field are shown; only for H.264.
    tells_bottom: bool,
    /// Only for H.264; `None` when the set is damaged.
    marking: Option<Marking>,
}

/// What the slices of a picture have in common and those of the next one do not, ITU-T H.264 section 7.4.1.2.4.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Identity {
    sequence: u32,
    frame_number: u32,
    field: Option<Field>,
    is_reference: bool,
    /// Of a picture that starts anew.
    restart: Option<u32>,
    count: Option<u32>,
    count_difference: i64,
}

/// What a slice tells about the place of its picture.
#[derive(Debug, Clone)]
struct Slice {
    /// Nothing decoded later is shown before it.
    restarts: bool,
    /// The count starts anew at this place behind all pictures before: ITU-T H.264 section 8.2.1 for the operation 5.
    starts_at: Option<i64>,
    /// Later counts are relative to it.
    is_reference: bool,
    /// The lower part of its count and the bits of that.
    count: Option<(u32, u32)>,
    in_cycle: Option<(Arc<Cycle>, Told)>,
    field: Option<Field>,
    /// `None` when a frame may have fields but does not tell.
    scanning: Option<Scanning>,
    /// No picture of the sequence has fields; only for H.264.
    has_only_frames: bool,
    /// For how many fields the picture is shown, when a message of H.264 tells it.
    fields_shown: Option<u32>,
    /// Only for H.264.
    identity: Identity,
}

/// A picture of H.264 that has only every other line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Field {
    frame_number: u32,
    is_bottom: bool,
    is_reference: bool,
}

impl Field {
    /// Whether the one that is decoded next has the other lines of the same frame, ITU-T H.264 section 3.30.
    pub(crate) const fn goes_with(self, next: Self) -> bool {
        self.frame_number == next.frame_number
            && self.is_bottom != next.is_bottom
            && (self.is_reference || !next.is_reference)
    }
}

/// Follows a stream of H.264 with start codes to find the fields in it.
#[derive(Debug, Clone)]
pub(crate) struct Fields(Stream);

impl Fields {
    pub(crate) fn new() -> Self {
        Self(Stream::new(VideoCodec::H264))
    }

    /// `None` when the first picture in the data is a frame.
    pub(crate) fn first_in(&mut self, data: &[u8]) -> Option<Field> {
        let units = NalUnits::new(data, Framing::StartCodes, 0).flatten();
        { units }.find_map(|(_, unit)| self.0.read(unit))?.field
    }

    /// For how many fields the picture is shown that this unit begins, `None` for any other unit.
    pub(crate) fn shown_from(&mut self, unit: &[u8]) -> Option<u32> {
        const FIRST_SLICE: u8 = 0x80;
        const USUAL: u32 = 2;
        let slice = self.0.read(unit)?;
        let begins_picture = unit.get(1).is_some_and(|first| first & FIRST_SLICE != 0);
        let usual = if slice.field.is_some() { 1 } else { USUAL };
        begins_picture.then(|| slice.fields_shown.unwrap_or(usual))
    }
}

#[derive(Debug, Clone)]
struct Stream {
    codec: VideoCodec,
    framing: Framing,
    sequences: BTreeMap<u32, Sequence>,
    settings: BTreeMap<u32, Settings>,
    sequence: u32,
    /// The upper and the lower part of the last count that others are relative to.
    last: (i64, i64),
    last_in_cycle: Last,
    /// The message about the time of the next picture of H.264, kept until its slice names the settings to read it with.
    timing_message: Option<Vec<u8>>,
    /// The next picture starts anew whatever it is.
    has_ended: bool,
}

/// Slices tell all that is needed right at their beginning.
const SLICE_START: usize = 48;
/// The configuration is an `avcC` or `hvcC`, whose first byte is a version, or a stream with start codes.
pub(crate) fn framing_of(codec: VideoCodec, config: &[u8]) -> Framing {
    const VERSION: u8 = 1;
    const LENGTH_IN_AVC: usize = 4;
    const LENGTH_IN_HEVC: usize = 21;
    let place = if codec == VideoCodec::H264 {
        LENGTH_IN_AVC
    } else {
        LENGTH_IN_HEVC
    };
    match (config.first(), config.get(place)) {
        (Some(&VERSION), Some(byte)) => Framing::Length(usize::from(byte & 3) + 1),
        _ => Framing::StartCodes,
    }
}

/// Units in an `avcC` or `hvcC`, ISO/IEC 14496-15 sections 5.3.3.1 and 8.3.3.1.
pub(crate) fn units_of_record(codec: VideoCodec, record: &[u8]) -> Vec<&[u8]> {
    fn take<'r>(rest: &mut &'r [u8], count: usize) -> Option<&'r [u8]> {
        let (taken, behind) = rest.split_at_checked(count)?;
        *rest = behind;
        Some(taken)
    }
    fn number(rest: &mut &[u8], bytes: usize) -> Option<usize> {
        let taken = take(rest, bytes)?;
        Some(taken.iter().fold(0, |number, &byte| number << 8 | usize::from(byte)))
    }
    fn list<'r>(rest: &mut &'r [u8], count: usize, units: &mut Vec<&'r [u8]>) -> Option<()> {
        for _ in 0..count {
            let length = number(rest, 2)?;
            units.push(take(rest, length)?);
        }
        Some(())
    }
    fn avc<'r>(mut rest: &'r [u8], units: &mut Vec<&'r [u8]>) -> Option<()> {
        const HEADER: usize = 5;
        const COUNT: usize = 0x1F;
        take(&mut rest, HEADER)?;
        let sequences = number(&mut rest, 1)? & COUNT;
        list(&mut rest, sequences, units)?;
        let pictures = number(&mut rest, 1)?;
        list(&mut rest, pictures, units)
    }
    fn hevc<'r>(mut rest: &'r [u8], units: &mut Vec<&'r [u8]>) -> Option<()> {
        const HEADER: usize = 22;
        take(&mut rest, HEADER)?;
        for _ in 0..number(&mut rest, 1)? {
            let _kind = number(&mut rest, 1)?;
            let count = number(&mut rest, 2)?;
            list(&mut rest, count, units)?;
        }
        Some(())
    }
    let mut units = Vec::new();
    // of a damaged record the units before the damage count
    let _ = if codec == VideoCodec::H264 {
        avc(record, &mut units)
    } else {
        hevc(record, &mut units)
    };
    units
}

impl Stream {
    fn new(codec: VideoCodec) -> Self {
        Self {
            codec,
            framing: Framing::StartCodes,
            sequences: BTreeMap::new(),
            settings: BTreeMap::new(),
            sequence: 0,
            last: (0, 0),
            last_in_cycle: Last::default(),
            timing_message: None,
            has_ended: false,
        }
    }

    fn of(track: &Track) -> Option<Self> {
        let codec = track.video()?.codec;
        if !matches!(codec, VideoCodec::H264 | VideoCodec::Hevc) {
            return None;
        }
        let mut stream = Self::new(codec);
        stream.configure(&track.codec_config);
        Some(stream)
    }

    fn configure(&mut self, config: &[u8]) {
        self.framing = framing_of(self.codec, config);
        if matches!(self.framing, Framing::StartCodes) {
            for (_, unit) in NalUnits::new(config, self.framing, 0).flatten() {
                self.read(unit);
            }
        } else {
            for unit in units_of_record(self.codec, config) {
                self.read(unit);
            }
        }
    }

    fn first_slice(&mut self, packet: &Packet<'_>) -> Option<Slice> {
        if let Some(config) = &packet.new_config {
            self.configure(config);
        }
        let units = NalUnits::new(&packet.data, self.framing, 0).flatten();
        { units }.find_map(|(_, unit)| self.read(unit))
    }

    fn place(&mut self, packet: &Packet<'_>) -> Option<Place> {
        let slice = self.first_slice(packet)?;
        self.has_ended = self.codec == VideoCodec::Hevc && ends_sequence(&packet.data);
        Some(self.place_of(slice))
    }

    /// ITU-T H.264 section 8.2.1 and ITU-T H.265 section 8.3.1.
    fn place_of(&mut self, slice: Slice) -> Place {
        if slice.restarts {
            self.sequence += 1;
            self.last = (0, 0);
            self.last_in_cycle = Last::default();
        }
        if let Some(count) = slice.starts_at {
            self.sequence += 1;
            self.last = (0, count);
            self.last_in_cycle = Last::default();
            return Place {
                sequence: self.sequence,
                count,
            };
        }
        let count = if let Some((cycle, told)) = slice.in_cycle {
            cycle.count(told, &mut self.last_in_cycle)
        } else if let Some((low, bits)) = slice.count {
            let (low, size) = (i64::from(low), 1_i64 << bits);
            let (high, before) = self.last;
            let high = if low < before && before - low >= size / 2 {
                high + size
            } else if low > before && low - before > size / 2 {
                high - size
            } else {
                high
            };
            if slice.is_reference {
                self.last = (high, low);
            }
            high + low
        } else {
            self.last.0 += 1;
            self.last.0
        };
        Place {
            sequence: self.sequence,
            count,
        }
    }

    /// Remembers a parameter set, and tells the place of a slice.
    fn read(&mut self, unit: &[u8]) -> Option<Slice> {
        if self.codec == VideoCodec::H264 {
            self.read_h264(unit)
        } else {
            self.read_hevc(unit)
        }
    }

    /// ITU-T H.265 sections 7.3.2.2, 7.3.2.3 and 7.3.6.1.
    fn read_hevc(&mut self, unit: &[u8]) -> Option<Slice> {
        const HEADER: usize = 2;
        const SEQUENCE: u8 = 33;
        const SETTINGS: u8 = 34;
        /// Pictures that decoding can start with, and those of them that everything starts anew with.
        const ENTRIES: std::ops::RangeInclusive<u8> = 16..=23;
        const BROKEN: std::ops::RangeInclusive<u8> = 16..=18;
        const RESTARTS: std::ops::RangeInclusive<u8> = 19..=20;
        const LAST_SLICE: u8 = 31;
        const LEADING: std::ops::RangeInclusive<u8> = 6..=9;
        /// Below it the even ones are no references within their layer.
        const FIRST_ENTRY: u8 = 16;
        let (header, rest) = unit.split_at_checked(HEADER)?;
        let &[kind, layer] = header else { return None };
        let (kind, layer) = (kind >> 1 & 0x3F, (kind & 1, layer >> 3, layer & 7));
        if (layer.0, layer.1) != (0, 0) {
            return None;
        }
        match kind {
            SEQUENCE => {
                let (number, sequence) = hevc_sequence(rest)?;
                self.sequences.insert(number, sequence);
                None
            }
            SETTINGS => {
                let bytes = unescaped(rest.get(..SLICE_START).unwrap_or(rest));
                let mut reader = BitReader::new(&bytes);
                let (number, sequence) = (golomb(&mut reader), golomb(&mut reader));
                let _has_dependent_slices = reader.flag();
                let settings = Settings {
                    sequence,
                    tells_output: reader.flag(),
                    extra_bits: reader.read(3),
                    tells_bottom: false,
                    marking: None,
                };
                self.settings.insert(number, settings);
                None
            }
            0..=LAST_SLICE => {
                let bytes = unescaped(rest.get(..SLICE_START).unwrap_or(rest));
                let mut reader = BitReader::new(&bytes);
                if !reader.flag() {
                    return None;
                }
                reader.skip(u32::from(ENTRIES.contains(&kind)));
                let settings = self.settings.get(&golomb(&mut reader))?;
                let sequence = self.sequences.get(&settings.sequence)?;
                reader.skip(settings.extra_bits);
                let _slice_kind = golomb(&mut reader);
                reader.skip(u32::from(settings.tells_output));
                reader.skip(if sequence.has_separate_planes { 2 } else { 0 });
                let restarts = RESTARTS.contains(&kind);
                let bits = sequence.count_bits?;
                let low = if restarts { 0 } else { reader.read(bits) };
                let is_reference = !LEADING.contains(&kind) && (kind >= FIRST_ENTRY || kind & 1 == 1);
                (!reader.is_overread()).then_some(Slice {
                    restarts: restarts || BROKEN.contains(&kind) || self.has_ended,
                    starts_at: None,
                    is_reference: layer.2 == 1 && is_reference,
                    count: Some((low, bits)),
                    in_cycle: None,
                    field: None,
                    scanning: None,
                    has_only_frames: false,
                    fields_shown: None,
                    identity: Identity::default(),
                })
            }
            _ => None,
        }
    }
}

/// Whether the last unit of a packet of HEVC, which follows a start code, ends the sequence or the stream.
fn ends_sequence(data: &[u8]) -> bool {
    const END_OF_SEQUENCE: u8 = 36;
    const END_OF_STREAM: u8 = 37;
    let &[.., 0, 0, 1, kind, _] = data else { return false };
    matches!(kind >> 1 & 0x3F, END_OF_SEQUENCE | END_OF_STREAM)
}

fn hevc_sequence(unit: &[u8]) -> Option<(u32, Sequence)> {
    const PROFILE: usize = 12;
    let bytes = unescaped(unit);
    let more_layers = u32::from(bytes.first()? >> 1 & 7);
    let mut reader = BitReader::new(bytes.get(1 + PROFILE..)?);
    skip_layers(&mut reader, more_layers);
    let number = golomb(&mut reader.clone());
    let samples = samples(&mut reader, true)?;
    let count_bits = bits_from(&mut reader)?;
    (!reader.is_overread()).then_some((
        number,
        Sequence {
            has_separate_planes: samples.has_separate_planes,
            has_chroma: false,
            frame_number_bits: 0,
            may_have_fields: false,
            count_bits: Some(count_bits),
            cycle: None,
            timing: None,
        },
    ))
}

#[cfg(all(test, feature = "containers"))]
mod tests;
