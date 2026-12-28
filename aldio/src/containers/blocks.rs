//! Files whose sound is one piece of blocks of the same size, behind headers that only have to be read once: WAV and its relatives, AIFF, ADX, AU, DSF and DSDIFF, or without any headers: GSM.

use alloc::{borrow::Cow, format, vec::Vec};

#[cfg(any(feature = "wav", feature = "aiff"))]
use super::riff::{Chunk, Chunks, UNKNOWN_SIZE, is_plausible_id};
use super::{ContainerFormat, Demuxer};
use crate::{
    error::{Error, Result},
    input::Input,
    media::{Codec, CodecId, DsdLayout, Endian, Packet, TimeBase, Track, TrackLabel, Trim},
    problem::{Problem, Problems},
    samples::{Channels, SampleFormat},
};

const TRACK_ID: u32 = 0;
/// Samples of one channel in a packet of codecs without blocks: short enough for the caches of the processor.
const PACKET_SAMPLES: u32 = 4096;
/// Stands for the length of a stream whose end is not known. No file is that long, and the number of its bits fits 64 bits.
const ENDLESS_BYTES: u64 = 1 << 56;

/// What the headers say about the samples.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BlockFormat {
    pub(super) codec: Codec,
    pub(super) sample_rate: u32,
    pub(super) channels: Channels,
    /// Bytes of the smallest unit of the codec; for PCM one sample of every channel. Never 0.
    pub(super) block_bytes: u32,
    /// What other codecs than PCM need.
    pub(super) codec_config: Vec<u8>,
}

/// A number in the headers that depends on the length of the sound.
#[derive(Debug, Clone, Copy)]
#[cfg_attr(
    not(all(
        feature = "repair",
        any(feature = "adx", feature = "au", feature = "dsd", feature = "wav", feature = "aiff")
    )),
    allow(
        dead_code,
        clippy::allow_attributes,
        reason = "a repair corrects sizes, which bare frames do not have"
    )
)]
pub(super) struct SizeField {
    pub(super) offset: u64,
    /// 4 or 8.
    pub(super) bytes: u8,
    pub(super) counts: Counts,
}

#[derive(Debug, Clone, Copy)]
#[cfg_attr(
    not(all(
        feature = "repair",
        any(feature = "adx", feature = "au", feature = "dsd", feature = "wav", feature = "aiff")
    )),
    allow(
        dead_code,
        clippy::allow_attributes,
        reason = "a repair corrects sizes, which bare frames do not have"
    )
)]
pub(super) enum Counts {
    /// Bytes of the file from an offset on.
    FileFrom(u64),
    /// Bytes from an offset to the end of the sound.
    SoundFrom(u64),
    /// Bytes of the sound.
    Sound,
    /// Nothing: all bits are set and the size is somewhere else.
    Elsewhere,
    /// Packets of the codec, which are samples of PCM.
    Blocks,
    /// Samples of one channel, when the codec tells them.
    Samples,
    /// Bits of one channel of DSD.
    Bits,
    /// The place of something behind the sound, counted from the start of the file, which is here in the old one. 0 when it is gone.
    Behind(u64),
}

/// A file as its headers describe it.
#[derive(Debug)]
#[cfg_attr(
    not(feature = "repair"),
    allow(dead_code, clippy::allow_attributes, reason = "a repair corrects sizes")
)]
pub(crate) struct BlockFile {
    pub(super) container: ContainerFormat,
    pub(super) format: BlockFormat,
    pub(crate) start: u64,
    /// Bytes of sound that are in the file, whatever its headers claim.
    pub(super) bytes: u64,
    /// Bytes of sound that the headers claim and that are not there.
    pub(super) missing_bytes: u64,
    pub(super) endian: Endian,
    pub(super) alignment: u64,
    pub(super) sizes: Vec<SizeField>,
    /// Samples of one channel as the headers tell them, for codecs that fill up the last block.
    pub(super) told_samples: Option<u64>,
}

impl BlockFile {
    /// Blocks of sound; the last one may be shorter when the codec can use what is left of it.
    pub(super) fn blocks(&self) -> u64 {
        let block_bytes = u64::from(self.format.block_bytes);
        let whole = self.bytes / block_bytes;
        let channels = self.format.channels.count();
        let rest = self
            .format
            .codec
            .samples_in(self.bytes % block_bytes, block_bytes, channels);
        whole + u64::from(rest.is_some_and(|samples| samples > 0))
    }

    /// Bytes of all blocks.
    pub(super) fn block_bytes(&self) -> u64 {
        self.bytes.min(self.blocks() * u64::from(self.format.block_bytes))
    }

    /// Samples of one channel that are to be played.
    pub(super) fn samples(&self) -> Option<u64> {
        let BlockFormat {
            codec,
            channels,
            block_bytes,
            ..
        } = &self.format;
        let samples_in = |bytes| codec.samples_in(bytes, u64::from(*block_bytes), channels.count());
        let Some(all) = samples_in(self.block_bytes()) else {
            // A name is only given to what was found inside of PCM, whose length is known.
            return self
                .told_samples
                .filter(|_| matches!(codec, Codec::Other(CodecId::Named(_))));
        };
        // Numbers that do not fit the sound are left over from something else.
        let without_last = samples_in(self.blocks().saturating_sub(1) * u64::from(*block_bytes))?;
        let told = self.told_samples.filter(|&told| !self.is_pcm() && told > without_last);
        Some(told.map_or(all, |told| told.min(all)))
    }

    pub(super) const fn is_pcm(&self) -> bool {
        matches!(self.format.codec, Codec::Pcm(_))
    }
}

/// Bytes from a place to the end of the file.
#[cfg(any(feature = "au", feature = "wav", feature = "aiff"))]
pub(super) const fn available(input: &Input<'_>, start: u64) -> u64 {
    if input.is_endless() {
        ENDLESS_BYTES
    } else {
        input.size().saturating_sub(start)
    }
}

#[cfg(any(feature = "wav", feature = "aiff"))]
/// Bytes of sound that are in the file and those that are missing. `data` is the chunk with the size that the headers claim.
pub(super) fn bytes_of_sound(
    input: &mut Input<'_>,
    chunks: Chunks,
    data: Chunk,
    problems: &mut Problems,
) -> Result<(u64, u64)> {
    let available = available(input, data.start);
    let claimed = data.size;
    if claimed == UNKNOWN_SIZE || is_wrapped(chunks, claimed, available) {
        return Ok((available, 0));
    }
    if claimed == 0 && !is_followed_by_chunk(input, chunks, data)? {
        // A recording that was never finished; the size would have been written at its end.
        let error = Error::damaged("the size of the sound was never written", data.start);
        problems.push(Problem::of_container(&error));
        return Ok((available, 0));
    }
    let missing = claimed.saturating_sub(available);
    if missing > 0 {
        let message = format!("{missing} of {claimed} bytes of sound are missing");
        let error = Error::truncated(message, input.size());
        problems.push(Problem::of_container(&error));
    }
    Ok((claimed.min(available), missing))
}

#[cfg(any(feature = "wav", feature = "aiff"))]
/// Programs that know nothing of the limit of 4 GiB write what is left of a longer size.
fn is_wrapped(chunks: Chunks, claimed: u64, available: u64) -> bool {
    const LIMIT: u64 = 1 << 32;
    matches!(chunks, Chunks::Riff(_)) && available >= LIMIT && claimed == available % LIMIT
}

#[cfg(any(feature = "wav", feature = "aiff"))]
/// Whether an empty chunk is really empty: nothing or another chunk comes next.
fn is_followed_by_chunk(input: &mut Input<'_>, chunks: Chunks, data: Chunk) -> Result<bool> {
    let next = chunks.read(input, data.start)?;
    Ok(next.is_none_or(|next| is_plausible_id(next.id) && next.end() <= input.size()))
}

#[derive(Debug)]
pub(super) struct BlockDemuxer<'a> {
    input: Input<'a>,
    container: ContainerFormat,
    tracks: [Track; 1],
    start: u64,
    /// Blocks of sound in the file.
    blocks: u64,
    block_bytes: u32,
    /// Bytes of all blocks.
    bytes: u64,
    /// Samples of one channel in a block, when they are known.
    block_samples: Option<u64>,
    blocks_per_packet: u64,
    next_block: u64,
    /// The sound comes from a stream that may end before all announced blocks came.
    may_end: bool,
    problems: Problems,
}

impl<'a> BlockDemuxer<'a> {
    pub(super) fn new(input: Input<'a>, file: BlockFile, problems: Problems) -> Self {
        let blocks_per_packet = match file.format.codec {
            Codec::Pcm(_) => u64::from(PACKET_SAMPLES),
            Codec::Adpcm(kind) if kind.is_stream() => {
                let samples = kind.samples_in(file.format.block_bytes.into(), file.format.channels.count());
                u64::from(PACKET_SAMPLES) / samples.max(1)
            }
            Codec::Dsd(_) => {
                let block_bytes = u64::from(file.format.block_bytes);
                let samples = DsdLayout::samples_in(block_bytes, file.format.channels.count());
                u64::from(PACKET_SAMPLES) / samples.max(1)
            }
            _ => 1,
        };
        let blocks = file.blocks();
        let (bytes, samples) = (file.block_bytes(), file.samples());
        // The headers of a stream that was not finished yet do not tell its length.
        let is_length_known = file.bytes < ENDLESS_BYTES;
        let BlockFormat {
            codec,
            sample_rate,
            channels,
            block_bytes,
            codec_config,
        } = file.format;
        let track = Track {
            id: TRACK_ID,
            codec,
            sample_rate,
            channels,
            sample_format: match codec {
                Codec::Pcm(layout) => layout.sample_format(),
                Codec::Adpcm(kind) => SampleFormat::Int {
                    bits: kind.sample_bits(),
                },
                Codec::Dsd(_) => SampleFormat::F32,
                _ => SampleFormat::I16,
            },
            time_base: TimeBase::of_samples(sample_rate),
            samples: samples.filter(|_| is_length_known),
            label: TrackLabel::NONE,
            coded_bytes: is_length_known.then_some(file.bytes),
            codec_config,
        };
        let block_samples = codec.samples_in(u64::from(block_bytes), u64::from(block_bytes), channels.count());
        Self {
            may_end: input.is_endless() || !is_length_known,
            input,
            container: file.container,
            tracks: [track],
            start: file.start,
            blocks,
            block_bytes,
            bytes,
            block_samples: block_samples.filter(|&samples| samples > 0),
            blocks_per_packet: blocks_per_packet.max(1),
            next_block: 0,
            problems,
        }
    }

    /// Ends the sound where a stream ends. Whole blocks are kept, also when more were announced.
    fn look_for_end(&mut self) -> Result<()> {
        let block_bytes = u64::from(self.block_bytes);
        let from = self.next_block * block_bytes;
        let wanted = (self.blocks_per_packet * block_bytes).min(self.bytes.saturating_sub(from));
        let there = self.input.up_to(self.start + from, wanted as usize)?.len() as u64;
        if there == wanted {
            return Ok(());
        }
        let end = from + there / block_bytes.max(1) * block_bytes;
        if self.tracks[0].samples.is_some() {
            let missing = self.bytes - end;
            let error = Error::truncated(format!("{missing} bytes of sound are missing"), self.start + end);
            self.problems.push(Problem::of_container(&error));
        }
        self.may_end = false;
        self.bytes = end;
        self.blocks = end / block_bytes.max(1);
        Ok(())
    }

    /// Samples up to a place in the sound.
    fn samples_until(&self, bytes: u64) -> Option<u64> {
        let [Track { codec, channels, .. }] = &self.tracks;
        codec.samples_in(bytes, u64::from(self.block_bytes), channels.count())
    }
}

impl Demuxer for BlockDemuxer<'_> {
    fn format(&self) -> ContainerFormat {
        self.container
    }

    fn source_size(&self) -> u64 {
        self.input.size()
    }

    fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    fn next_packet(&mut self) -> Result<Option<Packet<'_>>> {
        if self.may_end {
            self.look_for_end()?;
        }
        let first = self.next_block;
        let blocks = self.blocks_per_packet.min(self.blocks.saturating_sub(first));
        if blocks == 0 {
            return Ok(None);
        }
        self.next_block += blocks;
        let from = first * u64::from(self.block_bytes);
        let to = (from + blocks * u64::from(self.block_bytes)).min(self.bytes);
        let (time, end) = (self.samples_until(from), self.samples_until(to));
        let unwanted = end
            .unwrap_or(0)
            .saturating_sub(self.tracks[0].samples.unwrap_or(u64::MAX));
        let offset = self.start + from;
        let data = self.input.exactly(offset, (to - from) as usize, "the sound")?;
        Ok(Some(Packet {
            track: TRACK_ID,
            offset,
            time: time.map(u64::cast_signed),
            duration: time.zip(end).map(|(time, end)| end - time),
            trim: Trim {
                start: 0,
                end: unwanted as u32,
            },
            new_track: None,
            data: Cow::Borrowed(data),
        }))
    }

    fn seek(&mut self, _track: u32, time: i64) -> Result<()> {
        let Some(block_samples) = self.block_samples else {
            return Err(Error::unsupported(format!(
                "seeking in {} in a {} file",
                self.tracks[0].codec, self.container
            )));
        };
        self.next_block = (u64::try_from(time).unwrap_or(0) / block_samples).min(self.blocks);
        Ok(())
    }

    fn take_problems(&mut self) -> Problems {
        core::mem::take(&mut self.problems)
    }
}

#[cfg(all(test, feature = "wav"))]
mod tests {
    use crate::{Control, Source, containers};

    /// A file of 5 GiB, of which only the start is not zero.
    struct Long(Vec<u8>, Vec<u8>);

    const SIZE: u64 = 5 << 30;

    impl Source for Long {
        fn size(&self) -> u64 {
            SIZE
        }

        fn read_at(&mut self, offset: u64, len: usize) -> crate::Result<&[u8]> {
            let start = usize::try_from(offset).unwrap_or(usize::MAX).min(self.0.len());
            let len = (len as u64).min(SIZE.saturating_sub(offset)) as usize;
            self.1.clear();
            self.1.extend(self.0.iter().skip(start).take(len));
            self.1.resize(len, 0);
            Ok(&self.1)
        }
    }

    #[test]
    fn a_wrapped_size_is_seen_through() {
        let mut start = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x02\0\x40\x1f\0\0\0\x7d\0\0\x04\0\x10\0data".to_vec();
        let bytes = SIZE - start.len() as u64 - 4;
        start.extend((bytes as u32).to_le_bytes());
        let mut demuxer = containers::open(Long(start, Vec::new()), &Control::default()).unwrap();
        assert_eq!(demuxer.tracks()[0].samples, Some(bytes / 4));
        assert!(demuxer.take_problems().is_empty());
    }
}
