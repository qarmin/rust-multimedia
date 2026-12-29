//! AVI: chunks of RIFF with sound and pictures in turns. Every stream of sound is put together again and read like a file of WAV.

mod index;
#[cfg(feature = "repair")]
mod keys;
mod languages;
#[cfg(feature = "repair")]
pub(crate) mod layout;
pub(crate) mod lost;
#[cfg(feature = "repair")]
pub(crate) mod refill;
#[cfg(feature = "repair")]
mod speed;
mod walk;
#[cfg(feature = "repair")]
pub(crate) mod writer;

use alloc::{boxed::Box, sync::Arc, vec::Vec};

use self::{
    lost::silent_byte,
    walk::{Found, walk},
};
#[cfg(feature = "std")]
use super::several::open_streams;
#[cfg(feature = "cut")]
use super::several::stream_beside;
use super::{
    ContainerFormat, Demuxer,
    blocks::{BlockFile, BlockFormat},
    described::Described,
    pieces::{self, Kind, Stream},
    riff::Chunks,
    wav,
};
#[cfg(feature = "aac")]
use crate::media::Codec;
use crate::{
    error::{Error, Result},
    input::Input,
    media::{Endian, TrackLabel},
    problem::Problems,
};

const CHUNKS: Chunks = Chunks::Riff(Endian::Little);
/// Read at the start of a long file whose length is only asked for.
const HEAD_BYTES: u64 = 1 << 20;
#[cfg(feature = "aac")]
const AAC_SAMPLES: u32 = 1024;

/// AAC without headers, of which every chunk holds one packet.
#[cfg(feature = "aac")]
fn open_packets<'a>(
    input: Input<'a>,
    found: &Found,
    format: BlockFormat,
    problems: Problems,
) -> Result<Box<dyn Demuxer + 'a>> {
    use super::{
        StatedLength,
        correction::correct_tracks,
        listed::{Entry, ListedDemuxer},
    };
    use crate::{
        codecs::aac::AacConfig,
        media::{TimeBase, Track},
        samples::SampleFormat,
    };
    if format.codec_config.is_empty() {
        return Err(Error::unsupported("AAC in AVI without its description"));
    }
    let known = AacConfig::parse(&format.codec_config).ok();
    let (sample_rate, channels) = known.map_or((format.sample_rate, format.channels), |config| {
        (config.sample_rate, config.channels())
    });
    let most_bytes = input.control().limits.max_packet_bytes as u64;
    let (pieces, size) = (&found.pieces, found.size);
    let ends = pieces.iter().skip(1).map(|piece| piece.in_stream).chain([size]);
    let mut entries = Vec::new();
    let mut time = 0;
    for (index, (piece, end)) in pieces.iter().zip(ends).enumerate() {
        input.control().cancel.check_step(index)?;
        let bytes = end.saturating_sub(piece.in_stream).min(most_bytes);
        time += found.lost_in_front_of(index) * u64::from(AAC_SAMPLES);
        entries.push(Entry {
            offset: piece.in_file,
            bytes: u32::try_from(bytes).unwrap_or(u32::MAX),
            time,
            duration: AAC_SAMPLES,
        });
        time += u64::from(AAC_SAMPLES);
    }
    let track = Track {
        id: 0,
        codec: Codec::Aac,
        sample_rate,
        channels,
        sample_format: SampleFormat::F32,
        time_base: TimeBase::of_samples(sample_rate),
        samples: Some(time),
        label: TrackLabel::NONE,
        coded_bytes: Some(size),
        codec_config: format.codec_config,
    };
    let mut demuxer = ListedDemuxer {
        input,
        format: ContainerFormat::Avi,
        tracks: [track],
        entries,
        delay: 0,
        verify: |_, _| Ok(()),
        next: 0,
        problems,
        stated: StatedLength::Unneeded,
    };
    correct_tracks(&mut demuxer)?;
    Ok(Box::new(demuxer))
}

/// The start of a stream in a long file, with the length that its header tells.
struct Head {
    found: Found,
    seconds: f64,
    bytes: u64,
}

impl Head {
    /// `None` when it has to be counted.
    fn new(found: Found, file_size: u64) -> Option<Self> {
        let length = found.length.filter(|_| !found.pieces.is_empty())?;
        let bytes = length.bytes(&found);
        // More than the file has room for was not written by a sound program.
        (found.size..=file_size).contains(&bytes).then(|| Self {
            found,
            seconds: length.seconds(),
            bytes,
        })
    }

    fn open(self, input: Input<'_>) -> Result<Box<dyn Demuxer + '_>> {
        Ok(Described::whole(
            open_found(input, self.found)?,
            self.seconds,
            self.bytes,
        ))
    }
}

/// The first stream of sound of a long file and the others. `None` when one of them has to be counted.
fn estimate(input: &mut Input<'_>, start: u64) -> Result<Option<(Head, Vec<Head>)>> {
    if !input.may_estimate(input.size().saturating_sub(start)) {
        return Ok(None);
    }
    let mut found = walk(input, start, start.saturating_add(HEAD_BYTES))?;
    if !found.is_head || !found.problems.is_empty() {
        return Ok(None);
    }
    let others = core::mem::take(&mut found.others);
    let size = input.size();
    let others: Option<Vec<_>> = others.into_iter().map(|other| Head::new(other, size)).collect();
    Ok(Head::new(found, size).zip(others))
}

pub(crate) fn open<'a>(mut input: Input<'a>, start: u64) -> Result<Box<dyn Demuxer + 'a>> {
    if let Some((first, others)) = estimate(&mut input, start)? {
        input.note_estimate();
        #[cfg(feature = "std")]
        return open_streams(input, first, others, |input, head| head.open(input));
        #[cfg(not(feature = "std"))]
        return first.open(input);
    }
    let mut found = walk(&mut input, start, u64::MAX)?;
    found.compare_with_index(&mut input)?;
    #[cfg(feature = "std")]
    {
        let mut others = core::mem::take(&mut found.others);
        others.retain(|other| other.size > 0);
        open_streams(input, found, others, open_found)
    }
    #[cfg(not(feature = "std"))]
    open_found(input, found)
}

/// Nothing but the stream of one track, with the number that the descriptions give to it.
#[cfg(feature = "cut")]
pub(crate) fn open_track(mut input: Input<'_>, start: u64, track: u32) -> Result<(Box<dyn Demuxer + '_>, u16)> {
    let mut found = walk(&mut input, start, u64::MAX)?;
    found.compare_with_index(&mut input)?;
    if track > 0 {
        let mut others = core::mem::take(&mut found.others);
        others.retain(|other| other.size > 0);
        found = stream_beside(&mut input, others, track, |input, other| {
            open_found(input, other.same_stream()).map(drop)
        })?;
    }
    let number = found.stream_number().unwrap_or(0);
    Ok((open_found(input, found)?, number))
}

fn open_found(input: Input<'_>, mut found: Found) -> Result<Box<dyn Demuxer + '_>> {
    let label = core::mem::take(&mut found.label);
    let demuxer = open_sound(input, found)?;
    Ok(if label == TrackLabel::NONE {
        demuxer
    } else {
        Described::labelled(demuxer, &label)
    })
}

fn open_sound(mut input: Input<'_>, mut found: Found) -> Result<Box<dyn Demuxer + '_>> {
    let Some((_, format)) = found.sound.clone() else {
        return Err(Error::unsupported("AVI without sound"));
    };
    let start = found.pieces.first().map_or(0, |piece| piece.in_file);
    let kind = wav::framed(&mut input, &format, start)?;
    let silent_seconds = if kind == Some(Kind::Mpeg) {
        found.skip_silence(&mut input, format.block_bytes)?
    } else {
        0.0
    };
    #[cfg(feature = "aac")]
    if kind.is_none()
        && let Some(codec_config) = wav::config_of_packets(&format)
    {
        let format = BlockFormat { codec_config, ..format };
        let problems = core::mem::take(&mut found.problems);
        return open_packets(input, &found, format, problems);
    }
    let silent_byte = silent_byte(format.codec).filter(|_| kind.is_none());
    if silent_byte.is_some() {
        found.fill_gaps();
    }
    #[cfg(feature = "mpegts")]
    let told_times = found.told_times();
    let stream = Stream::new(
        input,
        Arc::new(found.pieces),
        found.size,
        #[cfg(feature = "mpegts")]
        Arc::new(told_times),
    )
    .with_silence(silent_byte.unwrap_or(0));
    if let Some(kind) = kind {
        let demuxer = pieces::open(stream, (ContainerFormat::Avi, kind), found.problems)?;
        return Ok(if silent_seconds > 0.0 {
            Described::later(demuxer, silent_seconds)
        } else {
            demuxer
        });
    }
    let file = BlockFile {
        container: ContainerFormat::Avi,
        format,
        start: 0,
        bytes: found.size,
        missing_bytes: 0,
        endian: Endian::Little,
        alignment: CHUNKS.alignment(),
        sizes: Vec::new(),
        told_samples: None,
    };
    Ok(pieces::open_blocks(stream, file, found.problems))
}
