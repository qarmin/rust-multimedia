//! FFV1, versions 0, 1 and 3, written from RFC 9043.

#![expect(
    clippy::indexing_slicing,
    reason = "indices come from tables and from sizes checked before; a mistake is caught by `Guarded`"
)]
#![expect(
    clippy::inline_always,
    reason = "what a row needs has to be a part of the function that is compiled for AVX2"
)]

mod coder;
#[cfg(all(test, feature = "containers"))]
mod corpus_tests;
mod golomb;
mod parameters;
mod picture;
mod slice;

use std::collections::VecDeque;

use coder::{INITIAL_STATE, RangeCoder, Transitions};
use parameters::{Parameters, Version};
use picture::{Area, Picture, SliceSamples};
use slice::{Header, Memory};

use crate::decoders::common::{
    VideoDecoder,
    error::{Error, Result},
    limits::Limits,
    media::{Frame, Packet, VideoTrack},
    parallel,
};

const MISSING_KEY: &str = "FFV1 picture without the key frame before it";

pub fn starts_with_key_frame(data: &[u8]) -> bool {
    RangeCoder::new(data, &Transitions::default()).bit(&mut INITIAL_STATE.clone())
}

pub struct Ffv1Decoder {
    size: (u32, u32),
    has_record: bool,
    parameters: Option<Parameters>,
    memories: Vec<Memory>,
    /// The last picture, whose samples stand in for lost ones.
    last: Option<Picture>,
    threads: usize,
    ready: VecDeque<Frame>,
}

impl Ffv1Decoder {
    pub fn new(video: &VideoTrack, config: &[u8], limits: Limits) -> Result<Self> {
        limits.check_frame_size(video.width, video.height)?;
        if video.width == 0 || video.height == 0 {
            return Err(Error::Malformed {
                what: "size of an FFV1 picture",
                offset: 0,
            });
        }
        let parameters = if config.is_empty() {
            None
        } else {
            Some(Parameters::parse_record(config)?)
        };
        Ok(Self {
            size: (video.width, video.height),
            has_record: !config.is_empty(),
            parameters,
            memories: Vec::new(),
            last: None,
            threads: 1,
            ready: VecDeque::new(),
        })
    }

    fn decode(&mut self, packet: &Packet<'_>) -> Result<()> {
        let data = &*packet.data;
        let defaults = Transitions::default();
        let mut coder = RangeCoder::new(data, &defaults);
        let is_key = coder.bit(&mut INITIAL_STATE.clone());
        let malformed = |what, at: usize| Error::Malformed {
            what,
            offset: packet.offset + at as u64,
        };
        if is_key {
            self.memories.clear();
            if !self.has_record {
                self.parameters = None;
                let parameters = Parameters::parse(&mut coder, false).map_err(|error| match error {
                    Error::Malformed { what, .. } => malformed(what, 0),
                    error => error,
                })?;
                self.parameters = Some(parameters);
            }
        }
        let parameters = self.parameters.as_ref().ok_or(malformed(MISSING_KEY, 0))?;
        if !is_key && self.last.is_none() {
            return Err(malformed(MISSING_KEY, 0));
        }
        let mut picture = self
            .last
            .take()
            .filter(|last| last.fits(self.size, parameters))
            .unwrap_or_else(|| Picture::new(self.size, parameters));
        let mut state = Slices {
            parameters,
            is_key,
            threads: self.threads,
            memories: std::mem::take(&mut self.memories),
            covered: 0,
        };
        let mut fault = None;
        let mut is_damaged = false;
        if parameters.version == Version::Early {
            let slice = Slice {
                coder,
                data,
                header: Header::WHOLE,
            };
            let result = state.decode_one(slice, &mut picture);
            is_damaged = !matches!(result, Ok(true));
            fault = result.err().map(|what| (what, 0));
        } else if let Some(slices) = slice::split(data, parameters.has_checksums) {
            let mut offset = 0;
            let offsets = slices.iter().map(|data| {
                let start = offset;
                offset += data.len();
                start
            });
            let offsets: Vec<_> = offsets.collect();
            for (result, offset) in state.decode(&slices, &mut picture).into_iter().zip(offsets) {
                is_damaged |= !matches!(result, Ok(true));
                fault = fault.or(result.err().map(|what| (what, offset)));
            }
            if fault.is_none() && state.covered != parameters.raster.0 * parameters.raster.1 {
                is_damaged = true;
                fault = Some(("FFV1 slices do not fill the picture", 0));
            }
        } else {
            is_damaged = true;
            fault = Some(("sizes of FFV1 slices", 0));
        }
        self.memories = state.memories;
        self.ready.push_back(picture.to_frame(packet.pts, is_damaged));
        self.last = Some(picture);
        fault.map_or(Ok(()), |(what, at)| Err(malformed(what, at)))
    }
}

/// A slice whose header was read.
struct Slice<'a> {
    coder: RangeCoder<'a>,
    data: &'a [u8],
    header: Header,
}

impl<'a> Slice<'a> {
    fn parse(data: &'a [u8], is_first: bool, parameters: &'a Parameters) -> Result<Self, &'static str> {
        let data = slice::content(data, parameters.has_checksums)?;
        let mut coder = RangeCoder::new(data, &parameters.transitions);
        if is_first {
            coder.bit(&mut INITIAL_STATE.clone());
        }
        let header = Header::parse(&mut coder, parameters)?;
        Ok(Self { coder, data, header })
    }
}

/// A slice with everything that it takes to decode it.
struct Job<'a> {
    slice: Slice<'a>,
    memory: Memory,
    areas: Vec<Area>,
}

impl Job<'_> {
    fn run(mut self, parameters: &Parameters) -> Decoded {
        let mut samples = SliceSamples::new(&self.areas, parameters.bits);
        let Slice { coder, data, header } = self.slice;
        let result = slice::decode(
            coder,
            data,
            parameters,
            &header,
            &mut self.memory,
            &self.areas,
            &mut samples,
        );
        Decoded {
            samples,
            memory: result.map(|()| self.memory),
        }
    }
}

struct Decoded {
    samples: SliceSamples,
    /// For the next picture, or why the slice is damaged.
    memory: Result<Memory, &'static str>,
}

/// The slices of one picture.
struct Slices<'a> {
    parameters: &'a Parameters,
    is_key: bool,
    threads: usize,
    /// Without those of slices that could not be read.
    memories: Vec<Memory>,
    /// Places of the raster that slices were read for.
    covered: u32,
}

impl<'a> Slices<'a> {
    /// Returns for every slice what [`decode_one`](Self::decode_one) does.
    fn decode(&mut self, slices: &[&'a [u8]], picture: &mut Picture) -> Vec<Result<bool, &'static str>> {
        let parameters = self.parameters;
        let parse = |(index, &data)| Slice::parse(data, index == 0, parameters);
        if self.threads <= 1 {
            let slices = slices.iter().enumerate().map(parse);
            return slices.map(|slice| self.decode_one(slice?, picture)).collect();
        }
        let slices = parallel::map(self.threads, slices.iter().enumerate().collect(), parse);
        if !are_apart(&slices, parameters.raster) {
            // damaged streams have slices that follow one another at the same place
            let slices = slices.into_iter();
            return slices.map(|slice| self.decode_one(slice?, picture)).collect();
        }
        let jobs = slices.into_iter().map(|slice| Ok(self.prepare(slice?, picture)));
        let jobs: Vec<Result<Option<Job<'_>>, _>> = jobs.collect();
        let decoded = parallel::map(self.threads, jobs, |job| {
            job.map(|job| job.map(|job| job.run(parameters)))
        });
        let finish = |decoded: Result<Option<Decoded>, _>| match decoded? {
            Some(decoded) => self.finish(decoded, picture).map(|()| true),
            None => Ok(false),
        };
        decoded.into_iter().map(finish).collect()
    }

    /// Returns false for a slice that lacks what an earlier one should have left.
    fn decode_one(&mut self, slice: Slice<'a>, picture: &mut Picture) -> Result<bool, &'static str> {
        let Some(job) = self.prepare(slice, picture) else {
            return Ok(false);
        };
        self.finish(job.run(self.parameters), picture).map(|()| true)
    }

    fn prepare(&mut self, slice: Slice<'a>, picture: &Picture) -> Option<Job<'a>> {
        let place = slice.header.place;
        self.covered = self.covered.saturating_add(place.width * place.height);
        let known = self.memories.iter().position(|memory| memory.place == place);
        let memory = match known {
            Some(index) => self.memories.swap_remove(index),
            None if self.is_key => Memory::new(&slice.header, self.parameters),
            None => return None,
        };
        let areas = picture.areas(place, self.parameters);
        Some(Job { slice, memory, areas })
    }

    fn finish(&mut self, decoded: Decoded, picture: &mut Picture) -> Result<(), &'static str> {
        picture.place(&decoded.samples);
        self.memories.push(decoded.memory?);
        Ok(())
    }
}

/// Whether no place of the raster belongs to two slices.
fn are_apart(slices: &[Result<Slice<'_>, &'static str>], raster: (u32, u32)) -> bool {
    let columns = raster.0 as usize;
    let mut is_taken = vec![false; columns * raster.1 as usize];
    slices.iter().flatten().all(|slice| {
        let place = slice.header.place;
        let across = place.x as usize..(place.x + place.width) as usize;
        let mut rows = is_taken
            .chunks_mut(columns)
            .skip(place.y as usize)
            .take(place.height as usize);
        rows.all(|row| {
            row[across.clone()]
                .iter_mut()
                .all(|taken| !std::mem::replace(taken, true))
        })
    })
}

impl VideoDecoder for Ffv1Decoder {
    fn send(&mut self, packet: &Packet<'_>) -> Result<()> {
        if let Some(config) = &packet.new_config {
            self.parameters = Some(Parameters::parse_record(config)?);
            self.has_record = true;
            self.last = None;
        }
        // AVI files have empty packets for repeated pictures
        if packet.data.is_empty() {
            return Ok(());
        }
        self.decode(packet)
    }

    fn receive(&mut self) -> Option<Frame> {
        self.ready.pop_front()
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }

    fn set_threads(&mut self, count: usize) {
        self.threads = count;
    }
}
