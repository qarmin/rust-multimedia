//! AC-3 and E-AC-3 (Dolby Digital and Dolby Digital Plus).

mod allocation;
mod block;
mod coded;
#[cfg(all(feature = "repair", feature = "mp4"))]
pub(crate) mod describe;
mod extension;
pub(crate) mod header;
mod joining;
mod lines;
mod noise;
mod plan;
#[cfg(feature = "repair")]
pub(crate) mod rewrite;
mod tables;
mod transform;
mod vectors;

#[cfg(all(feature = "repair", any(feature = "mp4", feature = "caf")))]
use self::header::Group;
use self::{
    block::{Blocks, Spectrum},
    header::{BLOCK_SAMPLES, FrameHeader, Stream},
    plan::Plan,
    transform::Transform,
};
use super::Decoder;
use crate::{
    bits::BitReader,
    crc::Crc16,
    error::{Error, Result},
    media::Packet,
    samples::{AudioBuffer, Channels, Speakers},
};

/// What is wrong with a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    Damaged(&'static str),
    Unsupported(&'static str),
}

/// A frame whose sound is played.
struct Frame<'a> {
    header: FrameHeader,
    data: &'a [u8],
    offset: usize,
    /// First sample in the packet.
    start: usize,
    /// Place in the list of streams.
    stream: usize,
}

/// End of the last block for each channel of a stream.
type Rests = Vec<[f32; BLOCK_SAMPLES]>;

#[derive(Default)]
pub(crate) struct Ac3Decoder {
    transform: Transform,
    /// The first program and those with more channels for it.
    streams: Vec<Rests>,
}

impl Ac3Decoder {
    fn decode_packet(&mut self, data: &[u8], out: &mut AudioBuffer) -> Result<(), (Fault, usize)> {
        const NO_PLACES: Fault = Fault::Damaged("a frame has other channels than it lists");
        let (frames, samples) = split(data)?;
        let mut speakers = 0;
        let mut places = Vec::with_capacity(frames.len());
        for frame in &frames {
            let found = frame.header.places().ok_or((NO_PLACES, frame.offset))?;
            speakers = found.iter().fold(speakers, |all, place| all | place);
            places.push(found);
        }
        let Some(first) = frames.first() else {
            return Err((Fault::Damaged("a packet has no frame"), 0));
        };
        let layout = Channels::at_speakers(Speakers::from_mask(speakers));
        let mut planes: Vec<_> = out.start_f32(first.header.sample_rate, layout, samples).collect();
        for plane in &mut planes {
            plane.fill(0.0);
        }
        for (frame, places) in frames.iter().zip(places) {
            // Where the channels go; those of a later stream take the place of earlier ones.
            let targets: Vec<_> = places
                .iter()
                .map(|&place| (place != 0).then(|| (speakers & (place - 1)).count_ones() as usize))
                .collect();
            self.decode_frame(frame, &targets, &mut planes)
                .map_err(|fault| (fault, frame.offset))?;
        }
        Ok(())
    }

    fn decode_frame(
        &mut self,
        frame: &Frame<'_>,
        targets: &[Option<usize>],
        planes: &mut [&mut [f32]],
    ) -> Result<(), Fault> {
        const CUT: Fault = Fault::Damaged("a frame has not enough bits for its sound");
        /// Behind the last block stand two flags and the checksum.
        const END_BITS: usize = 18;
        let Frame { header, data, .. } = frame;
        // The one at the end covers the whole frame. It would hide everything behind it from a fuzzer.
        if !cfg!(fuzzing) && !is_checksum_right(data) {
            return Err(Fault::Damaged("the checksum of a frame is wrong"));
        }
        let mut reader = BitReader::new(data);
        let plan = if header.is_enhanced {
            Plan::enhanced(header, &mut reader)?
        } else {
            Plan::plain(header, &mut reader)
        };
        let seed = data.last_chunk().map_or(0, |bytes| u32::from_le_bytes(*bytes));
        let mut blocks = Blocks::new(seed);
        while self.streams.len() <= frame.stream {
            self.streams.push(Rests::default());
        }
        let Some(rests) = self.streams.get_mut(frame.stream) else {
            return Ok(());
        };
        if rests.len() != targets.len() {
            *rests = vec![[0.0; BLOCK_SAMPLES]; targets.len()];
        }
        for block in 0..header.blocks {
            blocks.read(header, &plan, block, &mut reader)?;
            if reader.position() + END_BITS > data.len() * 8 {
                return Err(CUT);
            }
            let start = frame.start + block * BLOCK_SAMPLES;
            let spectra = blocks.finish(header, &plan);
            for ((Spectrum { lines, is_split }, rest), target) in spectra.zip(&mut *rests).zip(targets) {
                self.transform.run(lines, is_split, rest);
                let plane = target.and_then(|target| planes.get_mut(target));
                if let Some(samples) = plane.and_then(|plane| plane.get_mut(start..start + BLOCK_SAMPLES)) {
                    samples.copy_from_slice(lines);
                }
            }
        }
        Ok(())
    }
}

pub(crate) fn is_checksum_right(frame: &[u8]) -> bool {
    Crc16::of(frame.get(header::SYNC.len()..).unwrap_or_default()) == Crc16::default()
}

/// The first group of frames in `data` with the length and the samples of a whole packet, which has as many blocks as a frame of AC-3; `None` when a checksum is wrong.
#[cfg(all(feature = "repair", any(feature = "mp4", feature = "caf")))]
pub(crate) fn whole_packet(data: &[u8]) -> Option<(Group, usize, usize)> {
    const SAMPLES: usize = header::MOST_BLOCKS * BLOCK_SAMPLES;
    let first = Group::parse(data)?;
    let (mut bytes, mut samples) = (0, 0);
    while samples < SAMPLES {
        let rest = data.get(bytes..)?;
        let group = Group::parse(rest).filter(|group| group.is_same_stream(&first))?;
        let mut frames = rest.get(..group.bytes)?;
        while !frames.is_empty() {
            let (frame, others) = frames.split_at_checked(FrameHeader::parse(frames)?.bytes)?;
            if !is_checksum_right(frame) {
                return None;
            }
            frames = others;
        }
        bytes += group.bytes;
        samples += group.first.samples();
    }
    Some((first, bytes, samples))
}

/// Lists the frames of the first program, and the samples of one channel.
fn split(data: &[u8]) -> Result<(Vec<Frame<'_>>, usize), (Fault, usize)> {
    let mut frames: Vec<Frame<'_>> = Vec::new();
    let mut samples = 0;
    let mut offset = 0;
    let mut start = 0;
    let mut stream = None;
    while let Some(rest) = data.get(offset..).filter(|rest| !rest.is_empty()) {
        // Some programs fill packets up with zeros.
        if offset > 0 && rest.iter().all(|&byte| byte == 0) {
            break;
        }
        let header = FrameHeader::parse(rest).ok_or((Fault::Damaged("the header of a frame is broken"), offset))?;
        let frame = rest.get(..header.bytes);
        let frame = frame.ok_or((Fault::Damaged("a frame is cut off"), offset))?;
        stream = match header.stream {
            Stream::Dependent => stream.map(|stream| stream + 1),
            Stream::Independent | Stream::Converted if header.number == 0 => {
                start = samples;
                samples += header.samples();
                Some(0)
            }
            // Another program.
            _ => None,
        };
        if let Some(stream) = stream {
            let is_other = |first: &Frame<'_>| first.header.sample_rate != header.sample_rate;
            if frames.first().is_some_and(is_other) || start + header.samples() > samples {
                return Err((Fault::Damaged("frames of a packet do not fit each other"), offset));
            }
            frames.push(Frame {
                header,
                data: frame,
                offset,
                start,
                stream,
            });
        }
        offset += header.bytes;
    }
    Ok((frames, samples))
}

impl Decoder for Ac3Decoder {
    fn decode(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> Result<()> {
        self.decode_packet(&packet.data, out).map_err(|(fault, place)| {
            // What the next frame would be joined with is not known.
            self.reset();
            let offset = packet.offset + place as u64;
            match fault {
                Fault::Damaged(what) => Error::damaged(what, offset),
                Fault::Unsupported(what) => Error::unsupported(what).at_offset(offset),
            }
        })
    }

    fn reset(&mut self) {
        self.streams.clear();
    }

    fn preroll(&self) -> u32 {
        BLOCK_SAMPLES as u32
    }
}
