//! Monkey's Audio from version 3.93 on. A packet is one frame, which needs nothing of the ones before it.

mod filter;
mod numbers;
mod prediction;
#[cfg(feature = "repair")]
pub(crate) mod rewrite;

use alloc::{boxed::Box, format, vec, vec::Vec};

use self::{
    numbers::{ENDS, Numbers, Size},
    prediction::{Arithmetic, Interim, Prediction, Usual, Wide},
};
use super::Decoder;
use crate::{
    control::Cancel,
    error::{Error, Result},
    media::{Packet, Track},
    samples::{AudioBuffer, Channels, SampleFormat},
};

/// What is wrong with a frame.
type Fault = &'static str;

/// 1000 times the version of the format, which is older than most programs that write it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Version(pub(crate) u16);

impl Version {
    /// Frames may say that they are silent.
    const SPECIAL_FRAMES: Self = Self(3821);
    /// Older ones have other filters and no range coder, or another one.
    const OLDEST_DECODED: Self = Self(3930);
    /// The other channel is part of the prediction.
    const NEW_PREDICTION: Self = Self(3950);
    /// The steps of the long filters follow the loudness.
    const NEW_STEPS: Self = Self(3980);
    const NEW_NUMBERS: Self = Self(3990);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Level {
    Fast,
    Normal,
    High,
    ExtraHigh,
    Insane,
}

impl Level {
    const fn of(number: u16) -> Option<Self> {
        Some(match number {
            1000 => Self::Fast,
            2000 => Self::Normal,
            3000 => Self::High,
            4000 => Self::ExtraHigh,
            5000 => Self::Insane,
            _ => return None,
        })
    }

    /// Lengths and scales of the long filters, in the order in which they are undone.
    const fn filters(self) -> &'static [(usize, u32)] {
        match self {
            Self::Fast => &[],
            Self::Normal => &[(16, 11)],
            Self::High => &[(64, 11)],
            Self::ExtraHigh => &[(32, 10), (256, 13)],
            Self::Insane => &[(16, 11), (256, 13), (1280, 15)],
        }
    }
}

pub(crate) fn write_config(version: Version, level: u16) -> Vec<u8> {
    [version.0.to_le_bytes(), level.to_le_bytes()].concat()
}

/// The start of a frame. Its bytes are in the order in which they are read, not in that of the file.
#[derive(Debug, Clone, Copy)]
struct FrameHeader {
    checksum: u32,
    special: u32,
}

impl FrameHeader {
    const HAS_SPECIAL: u32 = 1 << 31;
    /// Also the only bit for one channel.
    const LEFT_IS_SILENT: u32 = 1;
    const RIGHT_IS_SILENT: u32 = 1 << 1;
    const SAME_CHANNELS: u32 = 1 << 2;

    fn parse(data: &[u8], version: Version) -> Option<(Self, &[u8])> {
        let (&checksum, mut rest) = data.split_first_chunk()?;
        let mut checksum = u32::from_be_bytes(checksum);
        let mut special = 0;
        if version >= Version::SPECIAL_FRAMES {
            if checksum & Self::HAS_SPECIAL != 0 {
                let (&found, behind) = rest.split_first_chunk()?;
                (special, rest) = (u32::from_be_bytes(found), behind);
            }
            checksum &= !Self::HAS_SPECIAL;
        }
        Some((Self { checksum, special }, rest))
    }

    const fn is_silent(self, channels: u16) -> bool {
        let needed = match channels {
            1 => Self::LEFT_IS_SILENT,
            2 => Self::LEFT_IS_SILENT | Self::RIGHT_IS_SILENT,
            _ => return false,
        };
        self.special & needed == needed
    }
}

/// Samples of each channel that are decoded in one go, between two looks at the flag of the application.
const WRONG_CHECKSUM: Fault = "the checksum of a frame of Monkey's Audio is wrong";
const PART: usize = 1 << 10;

/// Decodes the next samples of the channels, as many as `parts` have.
#[inline(always)]
fn decode_part<A: Arithmetic>(
    numbers: &mut Numbers<'_>,
    channels: &mut [Channel<A>],
    is_old: bool,
    parts: &mut [Vec<i32>],
) -> Result<(), Fault> {
    if let ([first, second], [middle, side], false) = (&mut *channels, &mut *parts, is_old) {
        for (middle, side) in middle.iter_mut().zip(side) {
            let (side_number, middle_number) = (numbers.next(&mut second.size)?, numbers.next(&mut first.size)?);
            *side = second.prediction.undo(side_number, first.prediction.last_sample());
            *middle = first.prediction.undo(middle_number, *side);
        }
        return Ok(());
    }
    for index in 0..parts.first().map_or(0, Vec::len) {
        for (channel, part) in channels.iter_mut().zip(parts.iter_mut()) {
            let sample = channel.prediction.undo(numbers.next(&mut channel.size)?, 0);
            if let Some(to) = part.get_mut(index) {
                *to = sample;
            }
        }
    }
    Ok(())
}

#[derive(Debug)]
struct Channel<A: Arithmetic> {
    size: Size,
    prediction: Prediction<A>,
}

/// Decodes the parts of a frame, whatever the arithmetic.
trait FrameDecoder: Send + core::fmt::Debug {
    fn start(&mut self);
    /// Only the first channels are coded when there are fewer `parts`.
    fn decode_part(&mut self, numbers: &mut Numbers<'_>, parts: &mut [Vec<i32>]) -> Result<(), Fault>;
}

#[derive(Debug)]
struct Predictions<A: Arithmetic> {
    is_old: bool,
    channels: Vec<Channel<A>>,
}

impl<A: Arithmetic> Predictions<A> {
    fn new(form: &Form) -> Self {
        let new = |_| Channel {
            size: Size::default(),
            prediction: Prediction::new(form.level, form.version),
        };
        Self {
            is_old: form.version < Version::NEW_PREDICTION,
            channels: (0..form.channels.count()).map(new).collect(),
        }
    }
}

impl<A: Arithmetic> FrameDecoder for Predictions<A> {
    fn start(&mut self) {
        for channel in &mut self.channels {
            channel.size = Size::default();
            channel.prediction.reset();
        }
    }

    fn decode_part(&mut self, numbers: &mut Numbers<'_>, parts: &mut [Vec<i32>]) -> Result<(), Fault> {
        let is_old = self.is_old;
        let channels = self.channels.get_mut(..parts.len()).unwrap_or_default();
        crate::simd::dispatch!(
            [A: Arithmetic] decode_part,
            (
                numbers: &mut Numbers<'_>,
                channels: &mut [Channel<A>],
                is_old: bool,
                parts: &mut [Vec<i32>]
            ) -> Result<(), Fault>
        )
    }
}

/// Makes two channels of their middle and their difference, where the encoder joins them.
fn separate(parts: &mut [Vec<i32>], bits: u8) {
    let pairs: &[[usize; 2]] = match (parts.len(), bits) {
        (2, _) => &[[0, 1]],
        (_, 8 | 32) => return,
        (4, _) => &[[0, 1], [2, 3]],
        (6 | 7, _) => &[[0, 1], [4, 5]],
        (8.., _) => &[[0, 1], [4, 5], [6, 7]],
        _ => return,
    };
    for &pair in pairs {
        let Ok([first, second]) = parts.get_disjoint_mut(pair) else {
            continue;
        };
        for (first, second) in first.iter_mut().zip(second) {
            *first = first.wrapping_sub(*second / 2);
            *second = second.wrapping_add(*first);
        }
    }
}

/// How the bytes of a sample are changed before floating point is coded like integers.
const fn to_float(sample: i32) -> f32 {
    const FLIPPED: i32 = 0x3c00_0000;
    let bits = sample ^ FLIPPED;
    f32::from_bits((if bits < 0 { bits ^ i32::MAX } else { bits }).cast_unsigned())
}

enum Planes<'a> {
    Int(Vec<&'a mut [i32]>),
    Float(Vec<&'a mut [f32]>),
}

fn write_part<T>(planes: &mut [&mut [T]], parts: &[Vec<i32>], place: usize, convert: impl Fn(i32) -> T) {
    for (plane, part) in planes.iter_mut().zip(parts) {
        for (to, &sample) in plane.iter_mut().skip(place).zip(part) {
            *to = convert(sample);
        }
    }
}

/// The checksum covers the bytes that a WAV file would have.
#[derive(Debug, Default)]
struct Checksum {
    hasher: crc32fast::Hasher,
    bytes: Vec<u8>,
}

impl Checksum {
    fn add(&mut self, parts: &[Vec<i32>], bits: u8) {
        const MIDDLE_OF_8_BITS: i32 = 128;
        let sample_bytes = usize::from(bits / 8);
        self.bytes.clear();
        for index in 0..parts.first().map_or(0, Vec::len) {
            for part in parts {
                let sample = part.get(index).copied().unwrap_or_default();
                let sample = if bits == 8 {
                    sample.wrapping_add(MIDDLE_OF_8_BITS)
                } else {
                    sample
                };
                self.bytes
                    .extend_from_slice(sample.to_le_bytes().get(..sample_bytes).unwrap_or_default());
            }
        }
        self.hasher.update(&self.bytes);
    }

    /// The lowest bit had to make room for a mark.
    fn finish(self) -> u32 {
        self.hasher.finalize() >> 1
    }
}

/// What is the same for all frames of a file.
#[derive(Debug, Clone, Copy)]
struct Form {
    version: Version,
    level: Level,
    sample_rate: u32,
    channels: Channels,
    bits: u8,
    is_float: bool,
}

#[derive(Debug)]
pub(super) struct ApeDecoder {
    form: Form,
    cancel: Cancel,
    decoder: Box<dyn FrameDecoder>,
    /// The other arithmetic for samples of 24 bits.
    fallback: Option<Box<dyn FrameDecoder>>,
    parts: Vec<Vec<i32>>,
}

impl ApeDecoder {
    pub(super) fn new(track: &Track, cancel: &Cancel) -> Result<Self> {
        let config = track.codec_config.as_slice();
        let (Some(&version), Some(&level)) = (config.first_chunk(), config.last_chunk()) else {
            return Err(Error::damaged("the description of Monkey's Audio is too short", 0));
        };
        let version = Version(u16::from_le_bytes(version));
        if version < Version::OLDEST_DECODED {
            return Err(Error::unsupported(format!(
                "version {}.{:02} of Monkey's Audio",
                version.0 / 1000,
                version.0 % 1000 / 10
            )));
        }
        let level = u16::from_le_bytes(level);
        let level = Level::of(level)
            .filter(|&level| version >= Version::NEW_PREDICTION || level != Level::Insane)
            .ok_or_else(|| Error::unsupported(format!("the level {level} of Monkey's Audio {}", version.0)))?;
        let (bits, is_float) = match track.sample_format {
            SampleFormat::Int {
                bits: bits @ (8 | 16 | 24 | 32),
            } => (bits, false),
            SampleFormat::F32 => (32, true),
            other => return Err(Error::unsupported(format!("Monkey's Audio with samples of {other}"))),
        };
        let form = Form {
            version,
            level,
            sample_rate: track.sample_rate,
            channels: track.channels,
            bits,
            is_float,
        };
        let decoder: Box<dyn FrameDecoder> = if bits == 32 {
            Box::new(Predictions::<Wide>::new(&form))
        } else {
            Box::new(Predictions::<Usual>::new(&form))
        };
        let fallback: Option<Box<dyn FrameDecoder>> = if bits == 24 && version >= Version::NEW_PREDICTION {
            Some(Box::new(Predictions::<Interim>::new(&form)))
        } else {
            None
        };
        Ok(Self {
            form,
            cancel: cancel.clone(),
            decoder,
            fallback,
            parts: vec![Vec::new(); track.channels.count().into()],
        })
    }

    fn checksum_of_silence(&mut self, len: usize) -> Result<u32> {
        let mut checksum = Checksum::default();
        for place in (0..len).step_by(PART) {
            self.cancel.check()?;
            for part in &mut self.parts {
                part.clear();
                part.resize(PART.min(len - place), 0);
            }
            checksum.add(&self.parts, self.form.bits);
        }
        Ok(checksum.finish())
    }

    fn decode_frame(&mut self, header: FrameHeader, data: &[u8], len: usize, out: &mut AudioBuffer) -> Result<()> {
        let form = self.form;
        let channels = form.channels.count();
        let faulty = |fault| Error::damaged(fault, 0);
        let coded = match channels {
            _ if header.is_silent(channels) => 0,
            2 if header.special & FrameHeader::SAME_CHANNELS != 0 => 1,
            _ => channels.into(),
        };
        // Every number takes more than one bit, so a few bytes cannot ask for much memory.
        if data.len().saturating_mul(8) < len.saturating_mul(coded) {
            return Err(faulty(ENDS));
        }
        // A silent frame has no numbers, so its checksum has to confirm the length before there is memory for it.
        if coded == 0 && self.checksum_of_silence(len)? != header.checksum {
            return Err(faulty(WRONG_CHECKSUM));
        }
        let mut numbers = Numbers::new(data, form.version).map_err(faulty)?;
        self.decoder.start();
        let mut planes = if form.is_float {
            Planes::Float(out.start_f32(form.sample_rate, form.channels, len).collect())
        } else {
            Planes::Int(out.start_int(form.sample_rate, form.channels, form.bits, len).collect())
        };
        let mut checksum = Checksum::default();
        let unused = i32::BITS - u32::from(form.bits);
        for place in (0..len).step_by(PART) {
            self.cancel.check()?;
            for part in &mut self.parts {
                part.clear();
                part.resize(PART.min(len - place), 0);
            }
            if coded > 0 {
                self.decoder
                    .decode_part(&mut numbers, self.parts.get_mut(..coded).unwrap_or_default())
                    .map_err(faulty)?;
                if numbers.is_behind_end() {
                    return Err(faulty(ENDS));
                }
            }
            separate(&mut self.parts, form.bits);
            checksum.add(&self.parts, form.bits);
            match &mut planes {
                Planes::Int(planes) => write_part(planes, &self.parts, place, |sample| sample << unused >> unused),
                Planes::Float(planes) => write_part(planes, &self.parts, place, to_float),
            }
        }
        if checksum.finish() == header.checksum {
            Ok(())
        } else {
            Err(faulty(WRONG_CHECKSUM))
        }
    }
}

impl Decoder for ApeDecoder {
    fn decode(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> Result<()> {
        let faulty = |fault| Error::damaged(fault, packet.offset);
        let len = packet
            .duration
            .and_then(|samples| usize::try_from(samples).ok())
            .ok_or_else(|| faulty("a frame of Monkey's Audio has no length"))?;
        let (header, data) = FrameHeader::parse(&packet.data, self.form.version).ok_or_else(|| faulty(ENDS))?;
        let Err(error) = self.decode_frame(header, data, len, out) else {
            return Ok(());
        };
        if error.is_damage()
            && let Some(fallback) = &mut self.fallback
        {
            core::mem::swap(&mut self.decoder, fallback);
            match self.decode_frame(header, data, len, out) {
                Err(error) if error.is_damage() => self.fallback.iter_mut().for_each(|fallback| {
                    core::mem::swap(&mut self.decoder, fallback);
                }),
                result => return result,
            }
        }
        Err(error.at_offset(packet.offset))
    }

    fn reset(&mut self) {}
}
