//! CRI ADX: a header in big endian, then blocks of 18 bytes for every channel in turn, up to the number of samples that the header tells. What follows is a mark of the end and padding.

use alloc::{format, vec};

use super::{
    ContainerFormat,
    blocks::{BlockFile, BlockFormat, Counts, SizeField},
};
use crate::{
    bytes::ByteReader,
    error::{Error, Result},
    input::Input,
    media::{AdpcmKind, Codec, Endian},
    problem::{Problem, Problems},
    samples::Channels,
};

const MAGIC: [u8; 2] = [0x80, 0];
/// It ends 4 bytes behind the offset that follows the first two bytes, where the sound begins.
const COPYRIGHT: [u8; 6] = *b"(c)CRI";
/// What the decoder needs: up to the frequency of the filter.
const CONFIG_BYTES: usize = 18;
/// Everything that all versions have.
const HEADER_BYTES: usize = 20;
const OFFSET_OF_SAMPLES: u64 = 12;
/// The encoding whose blocks all have the same filter.
pub(crate) const WITH_ONE_FILTER: u8 = 3;
pub(crate) const SAMPLE_BITS: u8 = 4;
/// Stands where the next block would have its step.
const END: [u8; 2] = [0x80, 1];

/// Its offset from the start of the header.
pub(crate) fn start_of_sound(start: &[u8]) -> Option<usize> {
    let [high, low] = *start.strip_prefix(&MAGIC)?.first_chunk()?;
    let sound = usize::from(u16::from_be_bytes([high, low])) + MAGIC.len() + size_of::<u16>();
    (sound >= HEADER_BYTES + COPYRIGHT.len()).then_some(sound)
}

pub(crate) fn is_start(start: &[u8]) -> bool {
    start_of_sound(start)
        .and_then(|sound| start.get(sound - COPYRIGHT.len()..sound))
        .is_some_and(|text| text == COPYRIGHT)
}

pub(super) fn read(input: &mut Input<'_>, start: u64, problems: &mut Problems) -> Result<BlockFile> {
    const WHAT: &str = "the header of ADX";
    let limits = input.control().limits;
    let header = input.exactly(start, HEADER_BYTES, WHAT)?;
    let sound = start_of_sound(header).ok_or_else(|| Error::damaged("the header of ADX is too short", start))?;
    let codec_config = header.get(..CONFIG_BYTES).unwrap_or_default().to_vec();
    let mut reader = ByteReader::new(header, start, Endian::Big, WHAT);
    reader.bytes(MAGIC.len() + size_of::<u16>())?;
    let [encoding, block_bytes, bits, channels] = reader.array()?;
    let sample_rate = reader.u32()?;
    let told = u64::from(reader.u32()?);
    let _cutoff = reader.u16()?;
    let [_version, flags] = reader.array()?;
    if !matches!(encoding, WITH_ONE_FILTER | AdpcmKind::ADX_WITH_FILTERS) {
        return Err(Error::unsupported(format!("ADX with the encoding {encoding}")));
    }
    if flags != 0 {
        return Err(Error::unsupported("encrypted ADX"));
    }
    if u64::from(block_bytes) != AdpcmKind::ADX_BLOCK_BYTES || bits != SAMPLE_BITS {
        return Err(Error::unsupported(format!(
            "ADX with blocks of {block_bytes} bytes and {bits} bits for a sample"
        )));
    }
    if channels == 0 || sample_rate == 0 {
        let what = "the header of ADX has no channels or no sample rate";
        return Err(Error::damaged(what, start));
    }
    if u16::from(channels) > limits.max_channels {
        return Err(Error::limit("the number of channels", limits.max_channels));
    }

    let codec = Codec::Adpcm(AdpcmKind::Adx);
    let block_bytes = u32::from(block_bytes) * u32::from(channels);
    let sound = start + sound as u64;
    let available = input.size().saturating_sub(sound);
    let block_samples = AdpcmKind::Adx.samples_in(u64::from(block_bytes), channels.into());
    let needed = told.div_ceil(block_samples) * u64::from(block_bytes);
    if told == 0 && available >= u64::from(block_bytes) {
        let error = Error::damaged("the number of samples was never written", start + OFFSET_OF_SAMPLES);
        problems.push(Problem::of_container(&error));
    } else if needed > available {
        let message = format!("{} of {needed} bytes of sound are missing", needed - available);
        problems.push(Problem::of_container(&Error::truncated(message, input.size())));
    }
    let mut bytes = if told == 0 { available } else { needed.min(available) };
    let last = bytes.saturating_sub(1) / u64::from(block_bytes) * u64::from(block_bytes);
    // ffmpeg counts the mark of the end as a block when there is one channel.
    if input.up_to(sound + last, END.len())? == END {
        bytes = last;
    }
    Ok(BlockFile {
        container: ContainerFormat::Adx,
        format: BlockFormat {
            codec,
            sample_rate,
            channels: Channels::new(channels.into()),
            block_bytes,
            codec_config,
        },
        start: sound,
        bytes,
        missing_bytes: 0,
        endian: Endian::Big,
        alignment: 1,
        sizes: vec![SizeField {
            offset: start + OFFSET_OF_SAMPLES,
            bytes: size_of::<u32>() as u8,
            counts: Counts::Samples,
        }],
        told_samples: Some(told),
    })
}
