//! What a decoder of AAC has to know before the first frame: `AudioSpecificConfig` of ISO/IEC 14496-3, or the header of ADTS.

use alloc::{vec, vec::Vec};

use super::{
    Fault, TAG_BITS,
    adts::AdtsHeader,
    bands::{ObjectType, RATES},
};
use crate::{
    bits::BitReader,
    samples::{Channels, Speakers},
};

/// Kinds of the elements of a frame that carry sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Single,
    Pair,
    LowFrequency,
}

/// An element and the loudspeakers of its channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Element {
    pub(super) kind: Kind,
    /// Only told by a list of channels. Frames may hold such elements in any order.
    pub(super) tag: Option<u8>,
    speakers: [Speakers; 2],
}

/// What is told about the parts of HE-AAC, which older decoders do not know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Extension {
    /// Only the frames tell.
    Untold,
    Absent,
    /// High frequencies are made from low ones.
    Replicated {
        /// Of the output.
        sample_rate: u32,
        /// Two channels are made from one; `None` when only the frames tell.
        is_stereo: Option<bool>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AacConfig {
    pub(super) object_type: ObjectType,
    /// Of the core.
    pub(crate) sample_rate: u32,
    pub(crate) extension: Extension,
    /// In the order in which a frame holds them.
    pub(super) elements: Vec<Element>,
    /// Frames may have channels that are added to the others.
    pub(super) has_coupling: bool,
}

/// The list of channels that a configuration or a frame may have.
pub(super) struct Program {
    pub(super) elements: Vec<Element>,
    pub(super) has_coupling: bool,
}

const MAIN: u32 = 1;
/// AAC-LC
const LOW_COMPLEXITY: u32 = 2;
const SPECTRAL_BAND_REPLICATION: u32 = 5;
const PARAMETRIC_STEREO: u32 = 29;
const OBJECT_TYPE_ESCAPE: u32 = 31;
const RATE_ESCAPE: u32 = 15;

const FRONT_LEFT_RIGHT: [Speakers; 2] = [Speakers::FRONT_LEFT, Speakers::FRONT_RIGHT];
const CENTER_LEFT_RIGHT: [Speakers; 2] = [Speakers::FRONT_LEFT_OF_CENTER, Speakers::FRONT_RIGHT_OF_CENTER];
const SIDE_LEFT_RIGHT: [Speakers; 2] = [Speakers::SIDE_LEFT, Speakers::SIDE_RIGHT];
const BACK_LEFT_RIGHT: [Speakers; 2] = [Speakers::BACK_LEFT, Speakers::BACK_RIGHT];

impl Element {
    const fn single(speaker: Speakers) -> Self {
        Self {
            kind: Kind::Single,
            tag: None,
            speakers: [speaker; 2],
        }
    }

    const fn pair(speakers: [Speakers; 2]) -> Self {
        Self {
            kind: Kind::Pair,
            tag: None,
            speakers,
        }
    }

    const LOW_FREQUENCY: Self = Self {
        kind: Kind::LowFrequency,
        tag: None,
        speakers: [Speakers::LOW_FREQUENCY; 2],
    };

    const fn with_tag(self, tag: u8) -> Self {
        Self { tag: Some(tag), ..self }
    }

    fn speakers(&self) -> &[Speakers] {
        match self.kind {
            Kind::Pair => &self.speakers,
            Kind::Single | Kind::LowFrequency => self.speakers.get(..1).unwrap_or_default(),
        }
    }
}

/// `None` for numbers without a meaning, and for 0, which says that the elements are listed elsewhere.
fn elements_of(channel_configuration: u32) -> Option<Vec<Element>> {
    let center = Element::single(Speakers::FRONT_CENTER);
    let back_center = Element::single(Speakers::BACK_CENTER);
    let [front, outer, side, back] =
        [FRONT_LEFT_RIGHT, CENTER_LEFT_RIGHT, SIDE_LEFT_RIGHT, BACK_LEFT_RIGHT].map(Element::pair);
    let low = Element::LOW_FREQUENCY;
    Some(match channel_configuration {
        1 => vec![center],
        2 => vec![front],
        3 => vec![center, front],
        4 => vec![center, front, back_center],
        5 => vec![center, front, back],
        6 => vec![center, front, back, low],
        7 => vec![center, outer, front, back, low],
        11 => vec![center, front, back, back_center, low],
        12 => vec![center, front, side, back, low],
        _ => return None,
    })
}

impl AacConfig {
    const UNKNOWN_TYPE: Fault = "only AAC of the types LC and Main can be decoded";
    const NO_LAYOUT: Fault = "the layout of the channels of AAC is not known";

    /// Reads `AudioSpecificConfig`.
    pub(crate) fn parse(data: &[u8]) -> Result<Self, Fault> {
        let mut reader = BitReader::new(data);
        let mut config = Self::read(&mut reader)?;
        if config.extension == Extension::Untold {
            config.extension = read_late_extension(&reader, data.len() * 8);
        }
        Ok(config)
    }

    /// The length of `AudioSpecificConfig` at the start of the data, for LATM, which does not tell it.
    #[cfg(feature = "mpegts")]
    pub(crate) fn bits_of(data: &[u8]) -> Result<usize, Fault> {
        let mut reader = BitReader::new(data);
        Self::read(&mut reader)?;
        Ok(reader.position())
    }

    /// Everything but what may stand behind it for newer decoders.
    fn read(reader: &mut BitReader<'_>) -> Result<Self, Fault> {
        let mut object_type = read_object_type(reader);
        let sample_rate = read_rate(reader)?;
        let channels = reader.bits(4) as u32;
        let mut extension = Extension::Untold;
        if matches!(object_type, SPECTRAL_BAND_REPLICATION | PARAMETRIC_STEREO) {
            extension = Extension::Replicated {
                sample_rate: read_rate(reader)?,
                is_stereo: (object_type == PARAMETRIC_STEREO).then_some(true),
            };
            object_type = read_object_type(reader);
        }
        let object_type = match object_type {
            MAIN => ObjectType::Main,
            LOW_COMPLEXITY => ObjectType::LowComplexity,
            _ => return Err(Self::UNKNOWN_TYPE),
        };
        let has_short_frames = reader.bit();
        if has_short_frames {
            return Err("AAC with frames of 960 samples cannot be decoded");
        }
        let depends_on_core = reader.bit();
        if depends_on_core {
            reader.bits(14);
        }
        let has_more = reader.bit();
        if has_more {
            // Marks a later extension, whatever the type.
            reader.bit();
        }
        let Program { elements, has_coupling } = if channels == 0 {
            let program = read_program(reader)?;
            super::program::skip_comment(reader);
            program
        } else {
            Program {
                elements: elements_of(channels).ok_or(Self::NO_LAYOUT)?,
                has_coupling: false,
            }
        };
        if reader.is_overrun() {
            return Err("the configuration of AAC is cut off");
        }
        Ok(Self {
            object_type,
            sample_rate,
            extension,
            elements,
            has_coupling,
        })
    }

    /// Descriptions of AAC-LC to try when there is none. When nothing tells two of them apart, those of music come first.
    #[cfg(any(
        feature = "flv",
        all(feature = "repair", any(feature = "mp4", feature = "caf", feature = "matroska"))
    ))]
    pub(crate) fn usual() -> impl Iterator<Item = ([u8; 2], Self)> {
        /// Places in the list of the format.
        const USUAL_RATES: [u16; 12] = [4, 3, 5, 7, 6, 8, 9, 10, 11, 1, 0, 2];
        const CHANNELS: [u16; 7] = [2, 1, 6, 3, 4, 5, 7];
        CHANNELS.into_iter().flat_map(|channels| {
            USUAL_RATES.into_iter().filter_map(move |rate| {
                let config = ((LOW_COMPLEXITY as u16) << 11 | rate << 7 | channels << 3).to_be_bytes();
                Some((config, Self::parse(&config).ok()?))
            })
        })
    }

    pub(super) fn of_adts(header: AdtsHeader) -> Result<Self, Fault> {
        let object_type = header.object_type().ok_or(Self::UNKNOWN_TYPE)?;
        let elements = match header.channel_configuration() {
            // The first frame lists them.
            0 => Vec::new(),
            configuration => elements_of(configuration).ok_or(Self::NO_LAYOUT)?,
        };
        Ok(Self {
            object_type,
            sample_rate: header.sample_rate(),
            extension: Extension::Untold,
            elements,
            has_coupling: false,
        })
    }

    /// Reads the header of the first frame of ADTS and the list of the channels behind it, when it has one.
    pub(super) fn of_adts_start(frame: &[u8]) -> Option<Result<Self, Fault>> {
        let header = AdtsHeader::parse(frame)?;
        let body = frame.get(header.bytes()..)?;
        Some(Self::of_adts(header).and_then(|config| {
            Ok(match super::program::first_program(body).transpose()? {
                Some(program) => config.with_program(program),
                None => config,
            })
        }))
    }

    pub(super) fn with_program(self, Program { elements, has_coupling }: Program) -> Self {
        Self {
            elements,
            has_coupling,
            ..self
        }
    }

    /// Two languages, which broadcasts in Japan send as two single elements without a list of channels.
    pub(super) fn with_two_languages(self) -> Self {
        Self {
            elements: FRONT_LEFT_RIGHT.map(Element::single).to_vec(),
            has_coupling: false,
            ..self
        }
    }

    /// Whether a list of channels told the elements, and not a number in a header.
    pub(super) fn is_listed(&self) -> bool {
        self.elements.iter().any(|element| element.tag.is_some())
    }

    /// Whether there is nothing but one channel, from which two may be made.
    pub(super) fn is_mono(&self) -> bool {
        matches!(self.elements[..], [Element { kind: Kind::Single, .. }])
    }

    fn all_speakers(&self) -> impl Iterator<Item = Speakers> + '_ {
        self.elements.iter().flat_map(Element::speakers).copied()
    }

    pub(crate) fn channels(&self) -> Channels {
        let count = self.all_speakers().count() as u16;
        let mask = self.all_speakers().fold(0, |mask, speaker| mask | speaker.mask());
        Channels::with_mask(count, mask)
    }

    /// For each channel, in the order of the elements, its place in the output.
    pub(super) fn places(&self) -> Vec<usize> {
        let is_known = self.channels().speakers().is_some();
        let speakers: Vec<_> = self.all_speakers().map(Speakers::mask).collect();
        let place = |(index, speaker): (usize, &u32)| {
            let before = speakers.iter().filter(|other| *other < speaker).count();
            if is_known { before } else { index }
        };
        speakers.iter().enumerate().map(place).collect()
    }
}

/// Reads what stands behind the configuration so that older decoders do not see it.
fn read_late_extension(reader: &BitReader<'_>, end: usize) -> Extension {
    const SYNC_REPLICATION: u64 = 0x2b7;
    const SYNC_STEREO: u64 = 0x548;
    const SYNC_BITS: u32 = 11;
    const LEAST_BITS: usize = 16;
    let mut fields = *reader;
    if fields.position() + LEAST_BITS > end || fields.bits(SYNC_BITS) != SYNC_REPLICATION {
        return Extension::Untold;
    }
    if read_object_type(&mut fields) != SPECTRAL_BAND_REPLICATION {
        return Extension::Untold;
    }
    if !fields.bit() {
        return Extension::Absent;
    }
    let Ok(sample_rate) = read_rate(&mut fields) else {
        return Extension::Untold;
    };
    let has_stereo = fields.position() + (SYNC_BITS as usize) < end && fields.bits(SYNC_BITS) == SYNC_STEREO;
    Extension::Replicated {
        sample_rate,
        is_stereo: has_stereo.then(|| fields.bit()),
    }
}

fn read_object_type(reader: &mut BitReader<'_>) -> u32 {
    match reader.bits(5) as u32 {
        OBJECT_TYPE_ESCAPE => 32 + reader.bits(6) as u32,
        object_type => object_type,
    }
}

fn read_rate(reader: &mut BitReader<'_>) -> Result<u32, Fault> {
    let index = reader.bits(4) as u32;
    let rate = if index == RATE_ESCAPE {
        reader.bits(24) as u32
    } else {
        RATES.get(index as usize).copied().unwrap_or(0)
    };
    if rate == 0 {
        return Err("the sample rate of AAC is not known");
    }
    Ok(rate)
}

/// Reads `program_config_element`, which lists the elements from the front to the back.
pub(super) fn read_program(reader: &mut BitReader<'_>) -> Result<Program, Fault> {
    // Its number, the object type and the sample rate, which are known already.
    reader.bits(4 + 2 + 4);
    let [front, side, back] = [(); 3].map(|()| reader.bits(4) as usize);
    let low = reader.bits(2) as usize;
    let data = reader.bits(3) as usize;
    let coupling = reader.bits(4) as usize;
    for bits in [4, 4, 3] {
        // Mixing down to mono, to stereo and with a matrix.
        if reader.bit() {
            reader.bits(bits);
        }
    }
    let mut list = |count: usize| -> Vec<(bool, u8)> {
        (0..count)
            .map(|_| (reader.bit(), reader.bits(TAG_BITS) as u8))
            .collect()
    };
    let [front, side, back] = [front, side, back].map(&mut list);
    let low: Vec<_> = (0..low).map(|_| reader.bits(TAG_BITS) as u8).collect();
    reader.bits(TAG_BITS * data as u32);
    for _ in 0..coupling {
        reader.bits(5);
    }

    let mut elements = Vec::new();
    let front_pairs = front.iter().filter(|(is_pair, _)| *is_pair).count();
    let mut pairs = 0;
    for (is_pair, tag) in front {
        pairs += usize::from(is_pair);
        // Pairs are listed from the center to the outside.
        let element = match is_pair {
            true if pairs < front_pairs => Element::pair(CENTER_LEFT_RIGHT),
            true => Element::pair(FRONT_LEFT_RIGHT),
            false => Element::single(Speakers::FRONT_CENTER),
        };
        elements.push(element.with_tag(tag));
    }
    for (list, speakers) in [(side, SIDE_LEFT_RIGHT), (back, BACK_LEFT_RIGHT)] {
        elements.extend(list.into_iter().map(|(is_pair, tag)| {
            let element = if is_pair {
                Element::pair(speakers)
            } else {
                Element::single(Speakers::BACK_CENTER)
            };
            element.with_tag(tag)
        }));
    }
    elements.extend(low.into_iter().map(|tag| Element::LOW_FREQUENCY.with_tag(tag)));
    if elements.is_empty() {
        return Err("the configuration of AAC lists no channels");
    }
    Ok(Program {
        elements,
        has_coupling: coupling > 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn extension(data: &[u8]) -> Extension {
        AacConfig::parse(data).unwrap().extension
    }

    #[test]
    fn a_list_of_channels_tells_of_coupled_ones() {
        // Of the conformance suite, with and without a coupled one.
        let config = |data: &[u8]| AacConfig::parse(data).unwrap();
        let coupled = config(&[0x12, 0x00, 0x05, 0x08, 0x05, 0x02, 0x01, 0x08, 0x80, 0x00, 0x00]);
        assert!(coupled.has_coupling);
        assert_eq!(coupled.channels().count(), 6);
        let tags: Vec<_> = coupled.elements.iter().map(|element| element.tag).collect();
        assert_eq!(tags, [0, 0, 1, 0].map(Some));
        assert!(!config(&[0x12, 0x00, 0x05, 0x08, 0x00, 0x00, 0x01, 0x00, 0x00]).has_coupling);
    }

    #[test]
    #[cfg(feature = "mpegts")]
    fn a_mark_of_extensions_takes_a_bit() {
        assert_eq!(AacConfig::bits_of(&[0x13, 0x10, 0xff]), Ok(16));
        assert_eq!(AacConfig::bits_of(&[0x13, 0x11, 0x7f]), Ok(17));
    }

    #[test]
    fn extensions_are_found() {
        let replicated = |is_stereo| Extension::Replicated {
            sample_rate: 44100,
            is_stereo,
        };
        // Plain, the object types 5 and 29 in front, then both behind the core, without high frequencies, and a cut one.
        assert_eq!(extension(&[0x13, 0x88]), Extension::Untold);
        assert_eq!(extension(&[0x2b, 0x8a, 0x08, 0x00]), replicated(None));
        assert_eq!(extension(&[0xeb, 0x8a, 0x08, 0x00]), replicated(Some(true)));
        assert_eq!(extension(&[0x13, 0x88, 0x56, 0xe5, 0xa0]), replicated(None));
        assert_eq!(
            extension(&[0x13, 0x88, 0x56, 0xe5, 0xa5, 0x48, 0x80]),
            replicated(Some(true))
        );
        assert_eq!(extension(&[0x13, 0x88, 0x56, 0xe5, 0x00]), Extension::Absent);
        assert_eq!(extension(&[0x13, 0x88, 0x56]), Extension::Untold);
    }
}
