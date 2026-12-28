//! AU, the files of Sun and `NeXT`: a header in big endian, a note of any length, then the sound up to the end of the file.

use alloc::{format, vec, vec::Vec};

use super::{
    ContainerFormat,
    blocks::{self, BlockFile, BlockFormat, Counts, SizeField},
};
use crate::{
    bytes::ByteReader,
    error::{Error, Result},
    input::Input,
    media::{AdpcmKind, Codec, Endian, PcmEncoding, PcmLayout},
    problem::{Problem, Problems},
    samples::Channels,
};

const MAGIC: [u8; 4] = *b".snd";
/// Up to the number of channels. Files should have a note behind it, but old ones do not.
const HEADER_BYTES: usize = 24;
const OFFSET_OF_SIZE: u64 = 8;
/// Written by programs that cannot go back to the start of the file.
const UNKNOWN_SIZE: u32 = u32::MAX;

fn start_of_sound(start: &[u8]) -> Option<u32> {
    let offset = u32::from_be_bytes(*start.strip_prefix(&MAGIC)?.first_chunk()?);
    (offset >= HEADER_BYTES as u32).then_some(offset)
}

pub(super) fn is_start(start: &[u8]) -> bool {
    start_of_sound(start).is_some()
}

fn codec_of(encoding: u32) -> Option<Codec> {
    let pcm = |encoding, bytes: u8| {
        Codec::Pcm(PcmLayout {
            encoding,
            endian: Endian::Big,
            bytes,
            bits: bytes * 8,
        })
    };
    let g726 = |bits| {
        Codec::Adpcm(AdpcmKind::G726 {
            bits,
            endian: Endian::Little,
        })
    };
    Some(match encoding {
        1 => pcm(PcmEncoding::MuLaw, 1),
        2 => pcm(PcmEncoding::Signed, 1),
        3 => pcm(PcmEncoding::Signed, 2),
        4 => pcm(PcmEncoding::Signed, 3),
        5 => pcm(PcmEncoding::Signed, 4),
        6 => pcm(PcmEncoding::Float, 4),
        7 => pcm(PcmEncoding::Float, 8),
        23 => g726(4),
        24 => Codec::Adpcm(AdpcmKind::G722),
        25 => g726(3),
        26 => g726(5),
        27 => pcm(PcmEncoding::ALaw, 1),
        _ => return None,
    })
}

/// Bytes of the smallest unit that ends with a whole byte.
const fn unit_bytes(codec: Codec) -> u32 {
    match codec {
        Codec::Pcm(layout) => layout.bytes as u32,
        // Eight samples.
        Codec::Adpcm(AdpcmKind::G726 { bits, .. }) => bits as u32,
        _ => 1,
    }
}

pub(super) fn read(input: &mut Input<'_>, start: u64, problems: &mut Problems) -> Result<BlockFile> {
    const WHAT: &str = "the header of AU";
    let limits = input.control().limits;
    let header = input.exactly(start, HEADER_BYTES, WHAT)?;
    let mut reader = ByteReader::new(header, start, Endian::Big, WHAT);
    reader.bytes(MAGIC.len())?;
    let sound = start_of_sound(header).ok_or_else(|| Error::damaged("the header of AU is too short", start))?;
    let _offset = reader.u32()?;
    let claimed = reader.u32()?;
    let encoding = reader.u32()?;
    let sample_rate = reader.u32()?;
    let channels = reader.u32()?;
    let codec = codec_of(encoding).ok_or_else(|| Error::unsupported(format!("AU with the encoding {encoding}")))?;
    if channels == 0 || sample_rate == 0 {
        let what = "the header of AU has no channels or no sample rate";
        return Err(Error::damaged(what, start));
    }
    let channels = u16::try_from(channels)
        .ok()
        .filter(|&channels| channels <= limits.max_channels)
        .ok_or_else(|| Error::limit("the number of channels", limits.max_channels))?;

    let sound = start + u64::from(sound);
    let available = blocks::available(input, sound);
    let bytes = if claimed == UNKNOWN_SIZE {
        available
    } else if claimed == 0 && available > 0 {
        let error = Error::damaged("the size of the sound was never written", start + OFFSET_OF_SIZE);
        problems.push(Problem::of_container(&error));
        available
    } else {
        u64::from(claimed).min(available)
    };
    let missing_bytes = match claimed {
        UNKNOWN_SIZE => 0,
        claimed => u64::from(claimed).saturating_sub(available),
    };
    if missing_bytes > 0 {
        let message = format!("{missing_bytes} of {claimed} bytes of sound are missing");
        problems.push(Problem::of_container(&Error::truncated(message, input.size())));
    }
    Ok(BlockFile {
        container: ContainerFormat::Au,
        format: BlockFormat {
            codec,
            sample_rate,
            channels: Channels::new(channels),
            block_bytes: unit_bytes(codec) * u32::from(channels),
            codec_config: Vec::new(),
        },
        start: sound,
        bytes,
        missing_bytes,
        endian: Endian::Big,
        alignment: 1,
        sizes: vec![SizeField {
            offset: start + OFFSET_OF_SIZE,
            bytes: size_of::<u32>() as u8,
            counts: Counts::Sound,
        }],
        told_samples: None,
    })
}

#[cfg(test)]
mod tests {
    use alloc::boxed::Box;

    use super::*;
    use crate::control::Control;

    fn file(numbers: [u32; 5], sound: &[u8]) -> Vec<u8> {
        let numbers = numbers.map(u32::to_be_bytes);
        [&MAGIC[..], numbers.as_flattened(), sound].concat()
    }

    fn read_all(data: &[u8]) -> (Result<BlockFile>, u64) {
        let mut problems = Problems::default();
        let mut input = Input::new(Box::new(data), Control::default());
        let file = read(&mut input, 0, &mut problems);
        (file, problems.count())
    }

    #[test]
    fn sizes_are_compared_with_the_file() {
        let of_size = |size| file([24, size, 3, 8000, 2], &[1; 12]);
        for (size, bytes, problems) in [(12, 12, 0), (UNKNOWN_SIZE, 12, 0), (8, 8, 0), (0, 12, 1), (20, 12, 1)] {
            let (read, count) = read_all(&of_size(size));
            assert_eq!((read.unwrap().bytes, count), (bytes, problems), "{size}");
        }
        assert_eq!(read_all(&file([24, 0, 3, 8000, 2], &[])).1, 0);
    }

    #[test]
    fn unknown_codecs_are_no_damage() {
        let (read, _) = read_all(&file([24, 4, 11, 8000, 1], &[1; 4]));
        assert!(!read.unwrap_err().is_damage());
        let (read, _) = read_all(&file([24, 4, 3, 0, 1], &[1; 4]));
        assert!(read.unwrap_err().is_damage());
        assert!(!is_start(&file([8, 4, 3, 8000, 1], &[])));
    }

    #[test]
    fn units_end_with_whole_bytes() {
        let (read, _) = read_all(&file([24, 7, 25, 8000, 1], &[1; 7]));
        let read = read.unwrap();
        assert_eq!((read.format.block_bytes, read.samples()), (3, Some(18)));
    }
}
