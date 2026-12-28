//! What the encoder has to do like the one of the old stream, and whether it can.

use std::borrow::Cow;

use crate::{
    codecs::{
        h264_sequence::{H264Sequence, Usability},
        hevc_sequence::HevcSequence,
        order::{framing_of, units_of_record},
        sets::{golomb, unescaped},
    },
    containers::convert::{avc_record, hevc_record},
    decoders::common::{
        bit_reader::BitReader,
        nal::{Framing, NalUnits},
    },
    edit::pictures::Pictures,
    encode::{self, EncoderConfig, VideoEncoder},
    encoders::{common::Look, hevc::SetNumbers},
    error::{Error, Result},
    media::{Track, VideoCodec},
};

/// `chroma_format_idc` of 4:2:0.
const CHROMA_420: u32 = 1;
/// Samples in a step of the borders that are cut off, with 4:2:0.
const CROP_STEP: u32 = 2;
/// Of the lengths in front of units, as the encoder writes them.
const LENGTH_BYTES: usize = 4;

/// One kind of parameter sets.
#[derive(Debug, Clone, Copy)]
struct Kind {
    unit_type: u8,
    /// The largest number that one may have.
    last: u32,
}

/// How the parameter sets of a codec are told apart and numbered.
#[derive(Debug, Clone, Copy)]
struct Sets {
    /// Only HEVC has them.
    videos: Option<Kind>,
    sequences: Kind,
    pictures: Kind,
    header_bytes: usize,
    /// Where the first byte of a unit has its type.
    type_shift: u32,
    type_mask: u8,
}

const H264_SETS: Sets = Sets {
    videos: None,
    sequences: Kind {
        unit_type: 7,
        last: crate::encoders::h264::LAST_SEQUENCE_SET,
    },
    pictures: Kind {
        unit_type: 8,
        last: crate::encoders::h264::LAST_PICTURE_SET,
    },
    header_bytes: 1,
    type_shift: 0,
    type_mask: 0x1F,
};
const HEVC_SETS: Sets = Sets {
    videos: Some(Kind {
        unit_type: 32,
        last: crate::encoders::hevc::LAST_VIDEO_SET,
    }),
    sequences: Kind {
        unit_type: 33,
        last: crate::encoders::hevc::LAST_SEQUENCE_SET,
    },
    pictures: Kind {
        unit_type: 34,
        last: crate::encoders::hevc::LAST_PICTURE_SET,
    },
    header_bytes: 2,
    type_shift: 1,
    type_mask: 0x3F,
};

/// What the encoder needs to know of a sequence parameter set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Sequence {
    number: u32,
    size: (u32, u32),
    usability: Usability,
    tells_kept_back: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Matching {
    pub(super) codec: VideoCodec,
    /// H.264 has no use for that of the video.
    numbers: SetNumbers,
    look: Look,
    pub(super) size: (u32, u32),
}

fn refused(why: &str) -> Error {
    Error::Unsupported(format!("encoding at the cuts of a video {why}"))
}

/// The picture as it is shown, when the encoder makes such ones with as many blocks as the old stream has. Which sides are
/// cut does not matter, as every set of parameters tells it for its own pictures.
fn shown_size(size: (u32, u32), [left, right, top, bottom]: [u32; 4]) -> Result<(u32, u32)> {
    /// The smallest blocks of both codecs may be cut off in part only.
    const LARGEST_CUT: u32 = 16;
    let shown = |side: u32, cuts: [u32; 2]| {
        let [before, behind] = cuts;
        let cut = before.checked_add(behind)?.checked_mul(CROP_STEP);
        let cut = cut.filter(|&cut| cut < LARGEST_CUT)?;
        side.checked_sub(cut)
    };
    shown(size.0, [left, right])
        .zip(shown(size.1, [top, bottom]))
        .ok_or_else(|| refused("whose pictures have more around them than they show"))
}

fn check_samples(chroma: u32, more_depth: (u32, u32), may_have_fields: bool) -> Result<()> {
    if chroma != CHROMA_420 {
        return Err(refused("with anything but 4:2:0 samples"));
    }
    if more_depth != (0, 0) {
        return Err(refused("with more than 8 bits for a sample"));
    }
    if may_have_fields {
        return Err(refused("that may be interlaced"));
    }
    Ok(())
}

fn unknown() -> Error {
    refused("without settings that are known")
}

fn read_h264(unit: &[u8]) -> Result<Sequence> {
    const BLOCK: u32 = 16;
    let read = H264Sequence::read(unit).ok_or_else(unknown)?;
    check_samples(read.chroma, read.more_depth, read.may_have_fields)?;
    let size = (read.blocks.0.saturating_mul(BLOCK), read.blocks.1.saturating_mul(BLOCK));
    Ok(Sequence {
        number: read.number,
        size: shown_size(size, read.crop)?,
        usability: read.usability,
        tells_kept_back: read.kept_back.is_some(),
    })
}

fn read_hevc(unit: &[u8]) -> Result<Sequence> {
    let read = HevcSequence::read(unit).ok_or_else(unknown)?;
    check_samples(read.chroma, read.more_depth, read.has_fields)?;
    Ok(Sequence {
        number: read.number,
        size: shown_size(read.size, read.crop)?,
        usability: read.usability,
        tells_kept_back: true,
    })
}

impl Sets {
    const fn of(codec: VideoCodec) -> Self {
        if matches!(codec, VideoCodec::Hevc) {
            HEVC_SETS
        } else {
            H264_SETS
        }
    }

    fn units<'u>(self, units: &[&'u [u8]], kind: Kind) -> Vec<&'u [u8]> {
        let is_wanted = |unit: &&[u8]| {
            unit.first()
                .is_some_and(|header| header >> self.type_shift & self.type_mask == kind.unit_type)
        };
        units.iter().copied().filter(is_wanted).collect()
    }

    /// The units of one kind without their headers.
    fn bodies<'u>(self, units: &[&'u [u8]], kind: Kind) -> impl Iterator<Item = &'u [u8]> {
        let units = self.units(units, kind).into_iter();
        units.filter_map(move |unit| unit.get(self.header_bytes..))
    }

    /// The largest number of a kind that no set has.
    fn free(self, units: &[&[u8]], kind: Kind, number_of: impl Fn(&[u8]) -> Option<u32>) -> Result<u32> {
        let taken: Vec<_> = self.bodies(units, kind).filter_map(number_of).collect();
        (0..=kind.last)
            .rev()
            .find(|number| !taken.contains(number))
            .ok_or_else(|| refused("that uses all numbers for its settings"))
    }
}

impl Matching {
    pub(super) fn new(codec: VideoCodec, track: &Track, pictures: &Pictures) -> Result<Self> {
        /// Of the first byte, which begins with the number.
        const VIDEO_NUMBER_SHIFT: u32 = 4;
        let framing = framing_of(codec, &track.codec_config);
        let repeated = pictures.sets();
        let repeated = repeated.ok_or_else(|| refused("that changes its settings"))?;
        let mut units: Vec<&[u8]> = match framing {
            Framing::Length(_) => units_of_record(codec, &track.codec_config),
            Framing::StartCodes => NalUnits::new(&track.codec_config, framing, 0)
                .flatten()
                .map(|(_, unit)| unit)
                .collect(),
        };
        for data in repeated {
            units.extend(NalUnits::new(data, framing, 0).flatten().map(|(_, unit)| unit));
        }
        let sets = Sets::of(codec);
        let read = if codec == VideoCodec::Hevc {
            read_hevc
        } else {
            read_h264
        };
        let sequences: Result<Vec<Sequence>> = sets.bodies(&units, sets.sequences).map(read).collect();
        let sequences = sequences?;
        let first = *sequences.first().ok_or_else(unknown)?;
        if sequences
            .iter()
            .any(|other| (other.size, other.usability) != (first.size, first.usability))
        {
            return Err(refused("that changes its settings"));
        }
        let video = sets.videos.map(|videos| {
            let number_of = |unit: &[u8]| Some(u32::from(unit.first()? >> VIDEO_NUMBER_SHIFT));
            sets.free(&units, videos, number_of)
        });
        let numbers = SetNumbers {
            video: video.transpose()?.unwrap_or(0),
            sequence: sets.free(&units, sets.sequences, |unit| Some(read(unit).ok()?.number))?,
            picture: sets.free(&units, sets.pictures, |unit| {
                Some(golomb(&mut BitReader::new(&unescaped(unit))))
            })?,
        };
        Ok(Self {
            codec,
            numbers,
            look: Look {
                pixel_aspect: first.usability.pixel_aspect,
                full_range: first.usability.is_full_range,
                color_codes: first.usability.color_codes,
                // ffmpeg loses pictures when only the new stream tells it
                kept_back: if first.tells_kept_back {
                    pictures.kept_back() as u32
                } else {
                    0
                },
            },
            size: first.size,
        })
    }

    pub(super) fn encoder(&self, config: EncoderConfig) -> Result<Box<dyn VideoEncoder + Send>> {
        if self.codec == VideoCodec::Hevc {
            return encode::open_hevc_beside(config, self.numbers, self.look);
        }
        let numbers = crate::encoders::h264::SetNumbers {
            sequence: self.numbers.sequence,
            picture: self.numbers.picture,
        };
        encode::open_h264_beside(config, numbers, self.look)
    }

    /// The settings of both streams in one record.
    pub(super) fn record(&self, old: &[u8], config: EncoderConfig) -> Result<Vec<u8>> {
        if framing_of(self.codec, old) == Framing::StartCodes {
            return Err(refused("whose units have no lengths"));
        }
        let new = self.encoder(config)?.codec_config();
        let units = [old, &new].map(|record| units_of_record(self.codec, record)).concat();
        let sets = Sets::of(self.codec);
        let (sequences, pictures) = (sets.units(&units, sets.sequences), sets.units(&units, sets.pictures));
        let record = sets.videos.map_or_else(
            || avc_record(&sequences, &pictures),
            |videos| hevc_record([&sets.units(&units, videos), &sequences, &pictures]),
        );
        record.ok_or_else(|| refused("with settings that do not fit into one record"))
    }
}

/// A packet of the old stream divided like those of the encoder, which share one record with it.
pub(super) fn with_usual_lengths(data: Cow<'_, [u8]>, framing: Framing) -> Cow<'_, [u8]> {
    let usual = Framing::Length(LENGTH_BYTES);
    if framing == usual {
        return data;
    }
    let mut packet = Vec::with_capacity(data.len() + LENGTH_BYTES);
    for (_, unit) in NalUnits::new(&data, framing, 0).flatten() {
        usual.append(unit, &mut packet);
    }
    Cow::Owned(packet)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn less_than_a_block_may_be_cut_off() {
        assert_eq!(shown_size((64, 48), [1, 2, 3, 0]).unwrap(), (58, 42));
        for crop in [[4, 4, 0, 0], [0, 0, 0, 8], [u32::MAX, 1, 0, 0]] {
            shown_size((64, 48), crop).unwrap_err();
        }
    }

    #[test]
    fn short_lengths_become_usual_ones() {
        let short = [0, 2, 0x65, 7, 0, 1, 0x41];
        let usual = [0, 0, 0, 2, 0x65, 7, 0, 0, 0, 1, 0x41];
        assert_eq!(*with_usual_lengths(Cow::Borrowed(&short), Framing::Length(2)), usual);
        let same = with_usual_lengths(Cow::Borrowed(&usual), Framing::Length(4));
        assert!(matches!(same, Cow::Borrowed(data) if data == usual));
    }
}
