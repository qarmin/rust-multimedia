//! AIFF and its extension for coded sound, AIFF-C.

mod header;

use alloc::vec;

use self::header::Common;
use crate::{
    bytes::ByteReader,
    containers::{
        ContainerFormat,
        blocks::{BlockFile, Counts, SizeField, bytes_of_sound},
        channel_order::{ChannelOrder, LAYOUT_BYTES},
        riff::{Chunk, ChunkId, Chunks, is_plausible_id},
    },
    error::{Error, Result},
    input::Input,
    media::{Codec, Endian},
    problem::Problems,
};

const CHUNKS: Chunks = Chunks::Riff(Endian::Big);
const COMMON: ChunkId = *b"COMM";
const SOUND: ChunkId = *b"SSND";
const LAYOUT: ChunkId = *b"CHAN";
/// `FORM`, a size and the kind of the file.
const FORM_HEADER_BYTES: u64 = 12;
const FORM_BODY: u64 = 8;
const SIZE_BYTES: u64 = 4;
/// Offset and block size in front of the samples.
const SOUND_HEADER_BYTES: u64 = 8;
/// Fixed fields and the name of the codec.
const MAX_COMMON_BYTES: u64 = 22 + 256;

/// Kind of an AIFF-C file.
const FORM_AIFC: ChunkId = *b"AIFC";

/// Reads all chunks of the file that starts at `start`; they may come in any order.
pub(super) fn read(input: &mut Input<'_>, start: u64, problems: &mut Problems) -> Result<BlockFile> {
    let header = input.exactly(start, FORM_HEADER_BYTES as usize, "the header of the file")?;
    let is_aifc = header.ends_with(&FORM_AIFC);
    let mut common = None;
    let mut sound = None;
    let mut order = None;
    let mut chunk = CHUNKS.read(input, start + FORM_HEADER_BYTES)?;
    while let Some(current) = chunk {
        match current.id {
            COMMON if common.is_none() => {
                let len = current.size.min(MAX_COMMON_BYTES) as usize;
                let limits = input.control().limits;
                let data = input.up_to(current.start, len)?;
                common = Some((Common::parse(data, current.start, is_aifc, &limits)?, current.start));
            }
            LAYOUT => {
                let len = current.size.min(LAYOUT_BYTES as u64) as usize;
                order = ChannelOrder::parse(input.up_to(current.start, len)?);
            }
            SOUND if sound.is_none() => sound = Some(current),
            id if !is_plausible_id(id) => break,
            _ => {}
        }
        if common.is_some() && sound.is_some_and(|sound| sound.end() >= input.size() || sound.size == 0) {
            break;
        }
        chunk = CHUNKS.next(input, current)?;
    }
    let size = input.size();
    let (common, common_start) = common.ok_or_else(|| {
        // Without the sound the file was cut, otherwise it lacks what every file has to have.
        let what = "the file does not describe its sound";
        if sound.is_some_and(|sound| sound.end() <= size) {
            Error::damaged(what, start)
        } else {
            Error::truncated(what, size)
        }
    })?;
    let mut file = BlockFile {
        container: ContainerFormat::Aiff,
        format: common.format,
        start: size,
        bytes: 0,
        missing_bytes: 0,
        endian: CHUNKS.endian(),
        alignment: CHUNKS.alignment(),
        told_samples: None,
        sizes: vec![
            SizeField {
                offset: start + SIZE_BYTES,
                bytes: SIZE_BYTES as u8,
                counts: Counts::FileFrom(start + FORM_BODY),
            },
            SizeField {
                offset: common_start + header::FRAMES_OFFSET,
                bytes: SIZE_BYTES as u8,
                counts: Counts::Blocks,
            },
        ],
    };
    if let Some(order) = order {
        let format = &mut file.format;
        let is_pcm = matches!(format.codec, Codec::Pcm(_));
        order.describe(is_pcm, &mut format.channels, &mut format.codec_config);
    }
    let Some(sound) = sound else {
        // The chunk may be left out when there are no samples.
        return if common.frames == 0 {
            Ok(file)
        } else {
            Err(Error::truncated("the file ends before the sound", size))
        };
    };
    file.sizes.push(SizeField {
        offset: sound.start - SIZE_BYTES,
        bytes: SIZE_BYTES as u8,
        counts: Counts::SoundFrom(sound.start),
    });
    find_samples(input, &mut file, sound, common.frames, problems)?;
    Ok(file)
}

/// Goes from the chunk of the sound to the samples in it.
fn find_samples(
    input: &mut Input<'_>,
    file: &mut BlockFile,
    sound: Chunk,
    frames: u32,
    problems: &mut Problems,
) -> Result<()> {
    let header = input.up_to(sound.start, SOUND_HEADER_BYTES as usize)?;
    // Samples may start later, so that blocks are aligned on a disc.
    let offset = ByteReader::new(header, sound.start, Endian::Big, "the header of the sound")
        .u32()
        .unwrap_or_default();
    let skipped = SOUND_HEADER_BYTES + u64::from(offset);
    let samples = Chunk {
        start: sound.start.saturating_add(skipped).min(input.size()),
        size: sound.size.saturating_sub(skipped),
        ..sound
    };
    file.start = samples.start;
    (file.bytes, file.missing_bytes) = bytes_of_sound(input, CHUNKS, samples, problems)?;
    if file.is_pcm() && frames > 0 {
        // Some files have bytes behind the samples that the description does not count.
        file.bytes = file.bytes.min(u64::from(frames) * u64::from(file.format.block_bytes));
    }
    Ok(())
}
