//! Essence that lies in a single element as a whole, all pictures or all sound of a track behind one key.

use std::ops::Range;

use super::{index::Layout, metadata::Source};
#[cfg(any(
    feature = "h264",
    feature = "hevc",
    feature = "mpeg2",
    feature = "mpeg4",
    feature = "vc1"
))]
use crate::containers::{Demuxer, ElementaryDemuxer};
use crate::{
    error::{Error, Result},
    limits::{Cancel, Limits},
    media::VideoCodec,
};

/// Packets that a second of uncompressed sound is cut into.
const SOUND_PACKETS: u32 = 25;

/// How to find the borders of the pictures.
#[derive(Debug, Clone)]
enum Cutting<'a> {
    /// Uncompressed sound, bytes of a packet and of all channels for one moment.
    Samples {
        packet: usize,
        block: usize,
    },
    /// Every frame of `ProRes` begins with its size; holds the file.
    Sizes(&'a [u8]),
    Index,
    #[cfg(any(
        feature = "h264",
        feature = "hevc",
        feature = "mpeg2",
        feature = "mpeg4",
        feature = "vc1"
    ))]
    Stream(Box<ElementaryDemuxer<'a>>),
}

/// A packet inside of the element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Piece {
    pub(super) place: Range<usize>,
    /// Edit units in front of it.
    pub(super) unit: i64,
}

#[derive(Debug, Clone)]
pub(super) struct Clip<'a> {
    /// Which of the sources it belongs to.
    pub(super) source: usize,
    body: u32,
    /// What the file has of the value.
    place: Range<usize>,
    position: usize,
    /// Edit units in front of the element and of the next piece.
    first_unit: i64,
    pub(super) unit: i64,
    cutting: Cutting<'a>,
}

impl<'a> Clip<'a> {
    /// `unit` counts those that came in elements before.
    #[cfg_attr(
        not(any(
            feature = "h264",
            feature = "hevc",
            feature = "mpeg2",
            feature = "mpeg4",
            feature = "vc1"
        )),
        expect(clippy::unnecessary_wraps, reason = "only bare streams can fail")
    )]
    pub(super) fn new(
        file: &'a [u8],
        place: Range<usize>,
        (number, source): (usize, &Source),
        (codec, unit): (Option<VideoCodec>, i64),
        (limits, cancel): (Limits, &Cancel),
    ) -> Result<Self> {
        let cutting = match (source.described.samples, codec) {
            (Some((rate, block)), _) => Cutting::Samples {
                packet: ((rate / SOUND_PACKETS).max(1) as usize).saturating_mul(block as usize),
                block: block as usize,
            },
            (None, Some(VideoCodec::Prores)) => Cutting::Sizes(file),
            #[cfg(any(
                feature = "h264",
                feature = "hevc",
                feature = "mpeg2",
                feature = "mpeg4",
                feature = "vc1"
            ))]
            (
                None,
                Some(
                    codec @ (VideoCodec::H264
                    | VideoCodec::Hevc
                    | VideoCodec::Mpeg1
                    | VideoCodec::Mpeg2
                    | VideoCodec::Mpeg4Part2
                    | VideoCodec::Vc1),
                ),
            ) => {
                let data = file.get(place.clone()).unwrap_or_default();
                let stream = ElementaryDemuxer::new(data, codec, limits, cancel).map_err(|error| match error {
                    Error::Cancelled => error,
                    _ => Error::Unsupported(format!("MXF with a clip of {codec} without settings")),
                })?;
                Cutting::Stream(Box::new(stream))
            }
            _ => {
                let _ = (limits, cancel);
                Cutting::Index
            }
        };
        Ok(Self {
            source: number,
            body: source.body,
            position: place.start,
            place,
            first_unit: unit,
            unit,
            cutting,
        })
    }

    /// The next packet, `None` at the end of the element.
    pub(super) fn next(&mut self, layout: &Layout<'_>) -> Result<Option<Piece>> {
        if self.position >= self.place.end {
            return Ok(None);
        }
        let start = self.position;
        let unit = self.unit;
        let end = match &mut self.cutting {
            Cutting::Samples { packet, block } => {
                let end = start.saturating_add(*packet).min(self.place.end);
                self.unit += ((end - start) / *block) as i64;
                end
            }
            Cutting::Sizes(file) => {
                let size = file.get(start..).and_then(|rest| rest.first_chunk());
                let size = size.map_or(0, |size| u32::from_be_bytes(*size) as usize);
                let end = start.saturating_add(size);
                if size <= size_of::<u32>() || end > self.place.end {
                    self.position = self.place.end;
                    return Err(Error::Malformed {
                        what: "size of a frame in MXF",
                        offset: start as u64,
                    });
                }
                self.unit += 1;
                end
            }
            Cutting::Index => {
                let end = self.place_of(layout, unit + 1);
                if layout.count(self.body).is_none() && end.is_none() {
                    self.position = self.place.end;
                    return Err(Error::Unsupported(
                        "MXF with a clip of pictures without an index".to_owned(),
                    ));
                }
                self.unit += 1;
                end.unwrap_or(self.place.end).clamp(start, self.place.end)
            }
            #[cfg(any(
                feature = "h264",
                feature = "hevc",
                feature = "mpeg2",
                feature = "mpeg4",
                feature = "vc1"
            ))]
            Cutting::Stream(stream) => {
                let Some(packet) = stream.next_packet()? else {
                    self.position = self.place.end;
                    return Ok(None);
                };
                let start = self.place.start + packet.offset as usize;
                let unit = self.first_unit + packet.dts.unwrap_or(0);
                self.unit = unit + 1;
                return Ok(Some(Piece {
                    place: start..start + packet.data.len(),
                    unit,
                }));
            }
        };
        self.position = end;
        Ok(Some(Piece {
            place: start..end,
            unit,
        }))
    }

    /// Place of an edit unit of the container, in which this element may not be the first.
    fn place_of(&self, layout: &Layout<'_>, unit: i64) -> Option<usize> {
        let before = layout.offset_of(self.body, self.first_unit)?;
        let inside = layout.offset_of(self.body, unit)?.checked_sub(before)?;
        self.place.start.checked_add(usize::try_from(inside).ok()?)
    }

    /// Goes on with the packet that has this edit unit in it. `is_key` tells whether decoding can begin with a packet; the
    /// last such one up to the wanted unit counts.
    #[cfg_attr(
        not(any(
            feature = "h264",
            feature = "hevc",
            feature = "mpeg2",
            feature = "mpeg4",
            feature = "vc1"
        )),
        expect(clippy::unnecessary_wraps, reason = "only bare streams can fail")
    )]
    pub(super) fn seek(
        &mut self,
        (file, layout): (&[u8], &Layout<'_>),
        unit: i64,
        is_key: impl Fn(&[u8]) -> bool,
    ) -> Result<()> {
        let wanted = unit.saturating_sub(self.first_unit).max(0);
        self.position = self.place.start;
        self.unit = self.first_unit;
        match &mut self.cutting {
            Cutting::Samples { packet, block } => {
                let packets = usize::try_from(wanted).unwrap_or(usize::MAX) / (*packet / *block);
                let last = (self.place.len() / *packet).min(packets);
                self.position += last * *packet;
                self.unit += (last * (*packet / *block)) as i64;
            }
            #[cfg(any(
                feature = "h264",
                feature = "hevc",
                feature = "mpeg2",
                feature = "mpeg4",
                feature = "vc1"
            ))]
            Cutting::Stream(stream) => {
                let track = stream.info().tracks.first().map_or(0, |track| track.id);
                stream.seek(track, wanted)?;
            }
            _ => {
                let mut target = (self.position, self.unit);
                while self.unit - self.first_unit <= wanted {
                    let before = (self.position, self.unit);
                    match self.next(layout) {
                        Ok(Some(piece)) if is_key(file.get(piece.place.clone()).unwrap_or_default()) => target = before,
                        Ok(Some(_)) => {}
                        Ok(None) | Err(_) => break,
                    }
                }
                (self.position, self.unit) = target;
            }
        }
        Ok(())
    }
}
