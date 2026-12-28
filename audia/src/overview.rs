//! What a list of songs shows of a file, in one call.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use crate::{
    error::{ErrorKind, Result},
    input::Input,
    media::Track,
    problem::{Problem, ProblemKind},
    source::Source,
    tags::{self, TagOptions, Tags},
    whole::{Info, describe},
};

/// Tags, length and bit rate of a file. In a damaged file one of both parts may be missing while the other one is there.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Overview {
    pub info: Result<Info>,
    /// The length was not counted, see [`overview`].
    pub is_estimated: bool,
    /// Empty when the file has none. When they could not be read, [`Tags::problems`] tells why.
    pub tags: Tags,
}

impl Overview {
    /// The first track of sound, which is also the one that is decoded unless another one is asked for.
    pub fn track(&self) -> Option<&Track> {
        self.info.as_ref().ok()?.tracks.first()
    }

    /// Of the sound without the delay of the encoder. `None` when the file does not tell it.
    pub fn duration(&self) -> Option<Duration> {
        self.track()?.duration()
    }

    /// Average bits (not kilobits) per second of the sound alone, without tags and pictures.
    pub fn bit_rate(&self) -> Option<u64> {
        self.track()?.bit_rate()
    }

    /// The bit rate in whole kilobits, as players show it.
    pub fn kilobits(&self) -> Option<u32> {
        self.track()?.kilobits()
    }
}

/// Reads tags, length and bit rate without decoding, for lists of many files.
///
/// Some files, such as MP3 without the numbers of its encoder, do not tell their length. [`crate::probe`] counts all of their frames; here that is only done up to 16 MiB, and a longer file is estimated from frames in 32 places. A `WavPack` file above 1 MiB has the length that its first block tells, and all of its bytes count as sound. MPEG-TS and Flash Video above 16 MiB have the length that the times at both ends tell, and a bit rate from a few places; they are only read as a whole when they are damaged there or their times go back.
///
/// Fails when the operation was stopped, when the file cannot be read or when its format is unknown.
pub fn overview(mut source: impl Source, options: &TagOptions) -> Result<Overview> {
    let is_estimated = Arc::new(AtomicBool::new(false));
    let input = Input::new(Box::new(&mut source), options.control.clone());
    let info = describe(input.with_estimate(Arc::clone(&is_estimated)));
    if let Err(error) = &info
        && matches!(
            error.kind(),
            ErrorKind::Cancelled | ErrorKind::Io | ErrorKind::UnknownFormat
        )
    {
        return Err(error.clone());
    }
    let tags = match tags::read(source, options) {
        Err(error) if matches!(error.kind(), ErrorKind::Cancelled | ErrorKind::Io) => return Err(error),
        Err(error) => {
            let mut tags = Tags::default();
            tags.problems.push(Problem::new(ProblemKind::Tag, &error));
            tags
        }
        Ok(tags) => tags,
    };
    Ok(Overview {
        info,
        is_estimated: is_estimated.load(Ordering::Relaxed),
        tags,
    })
}
