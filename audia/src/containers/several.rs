//! Several streams of one file, each with a demuxer of its own, as one file with several tracks.

use alloc::{borrow::Cow, boxed::Box, vec::Vec};

use super::{ContainerFormat, Demuxer, StatedLength};
#[cfg(all(feature = "cut", any(feature = "avi", feature = "mpegts")))]
use crate::error::Error;
use crate::{
    error::{ErrorKind, Result},
    input::Input,
    media::{Packet, Track},
    problem::{Problem, Problems},
};

struct Stream<'a> {
    demuxer: Box<dyn Demuxer + 'a>,
    /// Place of the last packet. The stream that is the furthest behind goes on, so that the file is read from its start to its end.
    reached: u64,
    is_finished: bool,
}

/// Every stream has one track, whose number is that of the stream here.
pub(super) struct Several<'a> {
    streams: Vec<Stream<'a>>,
    tracks: Vec<Track>,
    problems: Problems,
}

/// Opens the stream that is played unless another one is asked for, and those beside it. One of the latter that cannot be read is left out, because the first one says enough about the file.
pub(super) fn open_streams<'a, T>(
    input: Input<'a>,
    first: T,
    others: Vec<T>,
    open: impl Fn(Input<'a>, T) -> Result<Box<dyn Demuxer + 'a>>,
) -> Result<Box<dyn Demuxer + 'a>> {
    if others.is_empty() {
        return open(input, first);
    }
    let (input, inputs) = input.share_among(others.len());
    let first = open(input, first)?;
    let mut opened = Vec::new();
    for (input, other) in inputs.into_iter().zip(others) {
        match open(input, other) {
            Ok(other) => opened.push(other),
            Err(error) if matches!(error.kind(), ErrorKind::Cancelled | ErrorKind::Io) => return Err(error),
            Err(_) => {}
        }
    }
    Ok(Several::join(first, opened))
}

/// The stream beside the first one that has the number `track` in the file opened by [`open_streams`]. `open` tells whether it can be read.
#[cfg(all(feature = "cut", any(feature = "avi", feature = "mpegts")))]
pub(super) fn stream_beside<T>(
    input: &mut Input<'_>,
    others: Vec<T>,
    track: u32,
    open: impl Fn(Input<'_>, &T) -> Result<()>,
) -> Result<T> {
    let mut last = 0;
    for other in others {
        match open(input.lend(), &other) {
            Ok(()) => last += 1,
            Err(error) if matches!(error.kind(), ErrorKind::Cancelled | ErrorKind::Io) => return Err(error),
            Err(_) => continue,
        }
        if last == track {
            return Ok(other);
        }
    }
    Err(Error::new(ErrorKind::InvalidRequest, "the file has no such track"))
}

impl<'a> Several<'a> {
    fn join(first: Box<dyn Demuxer + 'a>, others: Vec<Box<dyn Demuxer + 'a>>) -> Box<dyn Demuxer + 'a> {
        if others.is_empty() {
            return first;
        }
        let streams: Vec<_> = core::iter::once(first)
            .chain(others)
            .map(|demuxer| Stream {
                demuxer,
                reached: 0,
                is_finished: false,
            })
            .collect();
        let tracks = streams.iter().zip(0..).filter_map(|(stream, id)| {
            let track = stream.demuxer.tracks().first()?;
            Some(Track { id, ..track.clone() })
        });
        Box::new(Self {
            tracks: tracks.collect(),
            streams,
            problems: Problems::default(),
        })
    }
}

impl Demuxer for Several<'_> {
    fn format(&self) -> ContainerFormat {
        let first = self.streams.first();
        first.map_or(ContainerFormat::MpegTs, |stream| stream.demuxer.format())
    }

    fn source_size(&self) -> u64 {
        self.streams.first().map_or(0, |stream| stream.demuxer.source_size())
    }

    fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    fn next_packet(&mut self) -> Result<Option<Packet<'_>>> {
        loop {
            let waiting = self.streams.iter_mut().zip(0_u32..);
            let next = waiting
                .filter(|(stream, _)| !stream.is_finished)
                .min_by_key(|(stream, _)| stream.reached);
            let Some((stream, index)) = next else {
                return Ok(None);
            };
            let Packet {
                offset,
                time,
                duration,
                trim,
                mut new_track,
                data,
                ..
            } = match stream.demuxer.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => {
                    stream.is_finished = true;
                    continue;
                }
                // Whoever plays the first stream is not disturbed by the others.
                Err(error) if index > 0 && error.is_damage() => {
                    self.problems.push(Problem::of_container(&error).in_track(index));
                    continue;
                }
                Err(error) if index > 0 && error.kind() == ErrorKind::Unsupported => {
                    stream.is_finished = true;
                    continue;
                }
                Err(error) => return Err(error),
            };
            let data = Cow::Owned(data.into_owned());
            stream.reached = offset;
            if let Some(track) = &mut new_track {
                track.id = index;
                if let Some(told) = self.tracks.get(index as usize) {
                    track.label = told.label.clone();
                }
            }
            return Ok(Some(Packet {
                track: index,
                offset,
                time,
                duration,
                trim,
                new_track,
                data,
            }));
        }
    }

    fn seek(&mut self, track: u32, time: i64) -> Result<()> {
        let Some(wanted) = self.tracks.get(track as usize) else {
            return Ok(());
        };
        let samples = wanted.time_base.to_samples(time, wanted.sample_rate);
        for (stream, other) in self.streams.iter_mut().zip(&self.tracks) {
            let own_time = if other.id == track {
                time
            } else {
                let samples =
                    i128::from(samples) * i128::from(other.sample_rate) / i128::from(wanted.sample_rate.max(1));
                let samples = i64::try_from(samples).unwrap_or(i64::MAX);
                other.time_base.ticks_of_samples(samples, other.sample_rate)
            };
            let id = stream.demuxer.tracks().first().map_or(0, |track| track.id);
            stream.demuxer.seek(id, own_time)?;
            stream.reached = 0;
            stream.is_finished = false;
        }
        Ok(())
    }

    fn stated_length(&self) -> StatedLength {
        let first = self.streams.first();
        first.map_or(StatedLength::Unneeded, |stream| stream.demuxer.stated_length())
    }

    fn take_problems(&mut self) -> Problems {
        let mut problems = core::mem::take(&mut self.problems);
        for stream in &mut self.streams {
            problems.append(&mut stream.demuxer.take_problems());
        }
        problems
    }

    fn verify_whole(&mut self) -> Result<()> {
        self.streams
            .iter_mut()
            .try_for_each(|stream| stream.demuxer.verify_whole())
    }
}
