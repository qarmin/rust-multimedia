//! Frames of FLAC carry their place in the stream, which is another one in the new file.

use std::borrow::Cow;

#[cfg(feature = "flac")]
use crate::containers::flac::Numbering;
use crate::{
    codecs::flac::{
        FrameHeader, StreamInfo,
        rewrite::{MAX_NUMBER, number_by_samples, renumber},
    },
    error::{Error, Result},
    media::{Codec, Track},
};

/// Gives frames that follow each other new numbers.
pub(super) struct Renumbering {
    /// Length of all frames when they are counted.
    block: Option<u64>,
    /// Every frame gets the number of its first sample, even when the old ones were counted.
    is_by_samples: bool,
    samples: u64,
}

impl Renumbering {
    /// `None` for codecs whose packets have no numbers.
    pub(super) fn new(track: &Track) -> Result<Option<Self>> {
        if track.codec != Codec::Flac {
            return Ok(None);
        }
        let info = StreamInfo::parse(&track.codec_config, 0)?;
        Ok(Some(Self {
            block: Some(u64::from(info.max_block).max(1)),
            is_by_samples: false,
            samples: 0,
        }))
    }

    /// For a native file, whose demuxer knows how the frames are numbered. Old encoders number samples without marking it.
    #[cfg(feature = "flac")]
    pub(super) fn of_stream(numbering: Numbering) -> Self {
        Self {
            block: numbering.block().map(u64::from),
            is_by_samples: false,
            samples: 0,
        }
    }

    /// For a first frame that is shorter than the others, before it is written.
    #[cfg(feature = "flac")]
    pub(super) const fn count_samples(&mut self) {
        self.is_by_samples = self.block.is_some();
    }

    pub(super) fn apply<'f>(&mut self, frame: Cow<'f, [u8]>, offset: u64) -> Result<Cow<'f, [u8]>> {
        let header = FrameHeader::parse(&frame);
        let header = header.ok_or_else(|| Error::damaged("the header of a frame is broken", offset))?;
        let is_counted = !header.counts_samples && !self.is_by_samples;
        let block = self.block.filter(|_| is_counted).unwrap_or(1);
        let number = self.samples / block;
        let is_known = self.samples.is_multiple_of(block);
        if !is_known || number > MAX_NUMBER {
            let error = Error::unsupported("cutting a stream whose numbered frames have different lengths");
            return Err(error.at_offset(offset));
        }
        self.samples += u64::from(header.block_size);
        if header.number == number && (header.counts_samples || !self.is_by_samples) {
            return Ok(frame);
        }
        let mut new = Vec::with_capacity(frame.len() + size_of::<u64>());
        if self.is_by_samples {
            number_by_samples(&frame, &header, number, &mut new);
        } else {
            renumber(&frame, &header, number, &mut new);
        }
        Ok(Cow::Owned(new))
    }
}

/// The description of a FLAC stream without the numbers that tell something about the whole sound.
#[cfg(any(feature = "mp4", feature = "matroska", feature = "flv"))]
pub(super) fn config_of_part(track: &Track) -> Option<Vec<u8>> {
    let is_flac = track.codec == Codec::Flac;
    is_flac
        .then(|| crate::codecs::flac::rewrite::without_totals(&track.codec_config))
        .flatten()
}

/// Applies a numbering when the codec has one.
pub(super) fn renumbered<'f>(
    numbering: &mut Option<Renumbering>,
    frame: Cow<'f, [u8]>,
    offset: u64,
) -> Result<Cow<'f, [u8]>> {
    match numbering {
        Some(numbering) => numbering.apply(frame, offset),
        None => Ok(frame),
    }
}
