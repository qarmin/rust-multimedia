//! Parameter sets of H.264 and HEVC: reading them from a configuration record or from raw data, and writing a record.

pub(super) use crate::decoders::common::stream_units::{LENGTH_BYTES, unit_at};
use crate::{
    limits::Cancel,
    media::{TimeBase, VideoCodec},
    reader::ByteReader,
    search::occurrences,
};

/// Sets are a few dozen bytes long; only scaling lists make them larger.
const MAX_SET_BYTES: usize = 1024;
/// A stream with more sets than this one after another does not exist.
const MAX_RUN: usize = 32;
const MAX_CANDIDATES: usize = 1000;
/// `hvcC` before the byte that counts the arrays.
const HVCC_HEAD: usize = 22;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum SetKind {
    Video,
    Sequence,
    Picture,
}

impl SetKind {
    pub(super) const fn of(codec: VideoCodec, header: u8) -> Option<Self> {
        match (codec, header & 0x80, header & 0x1F, header >> 1) {
            (VideoCodec::H264, 0, 7, _) | (VideoCodec::Hevc, 0, _, 33) => Some(Self::Sequence),
            (VideoCodec::H264, 0, 8, _) | (VideoCodec::Hevc, 0, _, 34) => Some(Self::Picture),
            (VideoCodec::Hevc, 0, _, 32) => Some(Self::Video),
            _ => None,
        }
    }
}

/// All sets a stream needs, as whole NAL units.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ParameterSets {
    pub(super) codec: VideoCodec,
    pub(super) units: Vec<Vec<u8>>,
}

impl ParameterSets {
    pub(super) fn new(codec: VideoCodec, mut units: Vec<Vec<u8>>) -> Option<Self> {
        let kind = |unit: &Vec<u8>| unit.first().and_then(|&header| SetKind::of(codec, header));
        units.retain(|unit| kind(unit).is_some());
        units.sort_by_key(kind);
        units.dedup();
        let has = |wanted| units.iter().any(|unit| kind(unit) == Some(wanted));
        (has(SetKind::Sequence) && has(SetKind::Picture)).then_some(Self { codec, units })
    }

    /// Reads `avcC` or `hvcC`; only the usual length fields of four bytes are supported.
    pub(super) fn from_config(codec: VideoCodec, config: &[u8]) -> Option<Self> {
        let mut reader = ByteReader::new(config, 0, "configuration record");
        let mut units = Vec::new();
        let mut read = |reader: &mut ByteReader<'_>, count: usize| {
            for _ in 0..count {
                let length = reader.u16_be().ok()?;
                units.push(reader.bytes(usize::from(length)).ok()?.to_vec());
            }
            Some(())
        };
        if reader.u8().ok()? != 1 {
            return None;
        }
        let length_size = match codec {
            VideoCodec::H264 => {
                reader.skip(3).ok()?;
                let length_size = reader.u8().ok()? & 3;
                let count = reader.u8().ok()? & 0x1F;
                read(&mut reader, usize::from(count))?;
                let count = reader.u8().ok()?;
                read(&mut reader, usize::from(count))?;
                length_size
            }
            VideoCodec::Hevc => {
                reader.skip(HVCC_HEAD - 2).ok()?;
                let length_size = reader.u8().ok()? & 3;
                for _ in 0..reader.u8().ok()? {
                    reader.skip(1).ok()?;
                    let count = reader.u16_be().ok()?;
                    read(&mut reader, usize::from(count))?;
                }
                length_size
            }
            _ => return None,
        };
        (usize::from(length_size) + 1 == LENGTH_BYTES).then_some(())?;
        Self::new(codec, units)
    }

    fn of_kind(&self, wanted: SetKind) -> impl Iterator<Item = &Vec<u8>> {
        let codec = self.codec;
        let is_wanted = move |unit: &&Vec<u8>| SetKind::of(codec, unit.first().copied().unwrap_or(0)) == Some(wanted);
        self.units.iter().filter(is_wanted)
    }

    /// The record for the sample description, `avcC` or `hvcC`.
    pub(super) fn config(&self) -> Option<Vec<u8>> {
        match self.codec {
            VideoCodec::H264 => self.avc_config(),
            #[cfg(feature = "hevc")]
            VideoCodec::Hevc => self.hevc_config(),
            _ => None,
        }
    }

    fn avc_config(&self) -> Option<Vec<u8>> {
        let sequence = self.of_kind(SetKind::Sequence).next()?;
        let mut config = vec![1];
        config.extend_from_slice(sequence.get(1..4)?);
        config.push(0xFC | (LENGTH_BYTES as u8 - 1));
        for (kind, reserved) in [(SetKind::Sequence, 0xE0), (SetKind::Picture, 0)] {
            config.push(reserved | u8::try_from(self.of_kind(kind).count()).ok()?);
            for unit in self.of_kind(kind) {
                config.extend(u16::try_from(unit.len()).ok()?.to_be_bytes());
                config.extend_from_slice(unit);
            }
        }
        Some(config)
    }

    #[cfg(feature = "hevc")]
    fn hevc_config(&self) -> Option<Vec<u8>> {
        let mut config = crate::decoders::hevc::config_head(self.of_kind(SetKind::Sequence).next()?, LENGTH_BYTES)?;
        let kinds = [(SetKind::Video, 32), (SetKind::Sequence, 33), (SetKind::Picture, 34)];
        let kinds = kinds.map(|(kind, number)| (kind, number, self.of_kind(kind).count() as u16));
        config.push(kinds.iter().filter(|(.., count)| *count > 0).count() as u8);
        for (kind, number, count) in kinds.into_iter().filter(|(.., count)| *count > 0) {
            config.push(0x80 | number);
            config.extend(count.to_be_bytes());
            for unit in self.of_kind(kind) {
                config.extend(u16::try_from(unit.len()).ok()?.to_be_bytes());
                config.extend_from_slice(unit);
            }
        }
        Some(config)
    }

    /// Size of the shown picture.
    pub(super) fn picture_size(&self) -> Option<(u32, u32)> {
        let size = crate::codecs::parameters::picture_size(self.codec, self.of_kind(SetKind::Sequence).next()?)?;
        (size.0 > 0 && size.1 > 0).then_some(size)
    }

    /// Length of one picture, where the stream says it.
    pub(super) fn frame_time(&self) -> Option<TimeBase> {
        match self.codec {
            #[cfg(feature = "h264")]
            VideoCodec::H264 => {
                let (rate, per) = crate::decoders::h264::frame_rate(self.of_kind(SetKind::Sequence).next()?)?;
                Some(TimeBase::new(per, rate))
            }
            _ => None,
        }
    }
}

/// Parameter sets that stand in the stream itself, in front of a picture.
pub(super) fn in_stream<'d>(data: &'d [u8], cancel: &'d Cancel) -> impl Iterator<Item = ParameterSets> + 'd {
    // the length of a set has two leading zero bytes, and so do the bytes before most of them
    let starts = occurrences(data, 0, &[0, 0], cancel).filter(|&start| {
        let header = data.get(start + LENGTH_BYTES).copied().unwrap_or(0);
        matches!(header, 0x07 | 0x27 | 0x47 | 0x67 | 0x40 | 0x42)
    });
    starts
        .filter_map(|start| {
            let header = *data.get(start + LENGTH_BYTES)?;
            let codec = if header & 0x1F == 7 {
                VideoCodec::H264
            } else {
                VideoCodec::Hevc
            };
            let mut units = Vec::new();
            let mut position = start;
            while units.len() < MAX_RUN
                && let Some(unit) = unit_at(data, position)
                && unit.len() <= MAX_SET_BYTES
                && unit.first().is_some_and(|&header| SetKind::of(codec, header).is_some())
            {
                units.push(unit.to_vec());
                position += LENGTH_BYTES + unit.len();
            }
            ParameterSets::new(codec, units).filter(|sets| sets.picture_size().is_some())
        })
        .take(MAX_CANDIDATES)
}

/// Configuration records of sample descriptions, wherever they are in the file.
pub(super) fn in_boxes<'d>(data: &'d [u8], cancel: &'d Cancel) -> impl Iterator<Item = ParameterSets> + 'd {
    let kinds = [(VideoCodec::H264, b"avcC"), (VideoCodec::Hevc, b"hvcC")];
    kinds.into_iter().flat_map(move |(codec, name)| {
        occurrences(data, 0, name, cancel)
            .take(MAX_CANDIDATES)
            .filter_map(move |found| ParameterSets::from_config(codec, data.get(found + name.len()..)?))
            .filter(|sets| sets.picture_size().is_some())
    })
}
