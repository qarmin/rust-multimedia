//! How a packet is split into frames: RFC 6716, section 3 and appendix B.

use alloc::vec::Vec;

use super::Fault;

/// Samples of a channel in a millisecond at 48 kHz.
pub(super) const PER_MILLISECOND: u32 = 48;
/// 120 ms
pub(crate) const MAX_SAMPLES: u32 = 120 * PER_MILLISECOND;
const MAX_FRAME_BYTES: usize = 1275;
const TOO_SHORT: Fault = "a packet is cut off";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    /// Linear prediction, for speech.
    Silk,
    /// Linear prediction below 8 kHz and a transform above.
    Hybrid,
    /// Transform.
    Celt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Bandwidth {
    /// 4 kHz
    Narrow,
    /// 6 kHz
    Medium,
    /// 8 kHz
    Wide,
    /// 12 kHz
    SuperWide,
    /// 20 kHz
    Full,
}

impl Bandwidth {
    /// Bands of the transform.
    pub(super) const fn bands(self) -> usize {
        match self {
            Self::Narrow => 13,
            Self::Medium | Self::Wide => 17,
            Self::SuperWide => 19,
            Self::Full => 21,
        }
    }
}

/// The first byte of a packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Kind {
    pub(super) mode: Mode,
    pub(super) bandwidth: Bandwidth,
    /// Samples of a frame at 48 kHz.
    pub(super) samples: u32,
    pub(super) is_stereo: bool,
}

impl Kind {
    const fn parse(byte: u8) -> Self {
        let config = byte >> 3;
        let (mode, bandwidth) = match config {
            0..4 => (Mode::Silk, Bandwidth::Narrow),
            4..8 => (Mode::Silk, Bandwidth::Medium),
            8..12 => (Mode::Silk, Bandwidth::Wide),
            12..14 => (Mode::Hybrid, Bandwidth::SuperWide),
            14..16 => (Mode::Hybrid, Bandwidth::Full),
            16..20 => (Mode::Celt, Bandwidth::Narrow),
            20..24 => (Mode::Celt, Bandwidth::Wide),
            24..28 => (Mode::Celt, Bandwidth::SuperWide),
            _ => (Mode::Celt, Bandwidth::Full),
        };
        let samples = match mode {
            Mode::Silk => match config & 3 {
                0 => 10 * PER_MILLISECOND,
                1 => 20 * PER_MILLISECOND,
                2 => 40 * PER_MILLISECOND,
                _ => 60 * PER_MILLISECOND,
            },
            Mode::Hybrid => (10 * PER_MILLISECOND) << (config & 1),
            Mode::Celt => (5 * PER_MILLISECOND / 2) << (config & 3),
        };
        Self {
            mode,
            bandwidth,
            samples,
            is_stereo: byte & 4 != 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Frames<'a> {
    pub(super) kind: Kind,
    /// An empty one was not sent.
    pub(super) frames: Vec<&'a [u8]>,
}

struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn byte(&mut self) -> Result<u8, Fault> {
        let (&byte, rest) = self.0.split_first().ok_or(TOO_SHORT)?;
        self.0 = rest;
        Ok(byte)
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], Fault> {
        let (taken, rest) = self.0.split_at_checked(len).ok_or(TOO_SHORT)?;
        self.0 = rest;
        Ok(taken)
    }

    /// The length of a frame in one or two bytes.
    fn length(&mut self) -> Result<usize, Fault> {
        const LONGEST_IN_ONE_BYTE: u8 = 251;
        let first = self.byte()?;
        if first <= LONGEST_IN_ONE_BYTE {
            return Ok(usize::from(first));
        }
        Ok(usize::from(self.byte()?) * 4 + usize::from(first))
    }

    fn padding(&mut self) -> Result<usize, Fault> {
        let mut len = 0;
        loop {
            match self.byte()? {
                u8::MAX => len += usize::from(u8::MAX) - 1,
                last => return Ok(len + usize::from(last)),
            }
        }
    }
}

impl<'a> Frames<'a> {
    /// Splits a packet that fills `data`.
    pub(super) fn parse(data: &'a [u8]) -> Result<Self, Fault> {
        Self::split(data, false).map(|(frames, _)| frames)
    }

    /// Splits a packet that tells its length, and returns what follows it.
    pub(super) fn parse_delimited(data: &'a [u8]) -> Result<(Self, &'a [u8]), Fault> {
        Self::split(data, true)
    }

    fn split(data: &'a [u8], is_delimited: bool) -> Result<(Self, &'a [u8]), Fault> {
        const COUNT_BITS: u8 = 0x3f;
        const HAS_PADDING: u8 = 0x40;
        const HAS_LENGTHS: u8 = 0x80;
        let mut bytes = Bytes(data);
        let first = bytes.byte()?;
        let kind = Kind::parse(first);
        let mut padding = 0;
        let (count, has_lengths) = match first & 3 {
            0 => (1, false),
            1 => (2, false),
            2 => (2, true),
            _ => {
                let flags = bytes.byte()?;
                if flags & HAS_PADDING != 0 {
                    padding = bytes.padding()?;
                }
                (usize::from(flags & COUNT_BITS), flags & HAS_LENGTHS != 0)
            }
        };
        if count == 0 {
            return Err("a packet has no frames");
        }
        if count as u32 * kind.samples > MAX_SAMPLES {
            return Err("a packet is longer than 120 ms");
        }
        let mut lengths = Vec::with_capacity(count);
        if has_lengths {
            for _ in 1..count {
                lengths.push(bytes.length()?);
            }
        }
        if is_delimited {
            let last = bytes.length()?;
            lengths.resize(count, last);
        } else {
            let rest = bytes.0.len().checked_sub(padding).ok_or(TOO_SHORT)?;
            if has_lengths {
                let known = lengths.iter().sum();
                lengths.push(rest.checked_sub(known).ok_or(TOO_SHORT)?);
            } else if rest.is_multiple_of(count) {
                lengths.resize(count, rest / count);
            } else {
                return Err("the frames of a packet do not have the same size");
            }
        }
        if lengths.iter().any(|&len| len > MAX_FRAME_BYTES) {
            return Err("a frame is too long");
        }
        let frames = lengths
            .into_iter()
            .map(|len| bytes.take(len))
            .collect::<Result<_, _>>()?;
        bytes.take(padding)?;
        Ok((Self { kind, frames }, bytes.0))
    }

    /// Samples of a channel at 48 kHz.
    pub(super) fn samples(&self) -> u32 {
        self.kind.samples * self.frames.len() as u32
    }
}

/// Samples of a packet at 48 kHz, which its first two bytes tell.
pub(crate) fn duration(packet: &[u8]) -> Option<u32> {
    let kind = Kind::parse(*packet.first()?);
    let count = match packet.first()? & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => u32::from(packet.get(1)? & 0x3f),
    };
    Some(count * kind.samples).filter(|samples| (1..=MAX_SAMPLES).contains(samples))
}

/// A packet like another one whose frames are all empty, which stands for lost sound: the decoder fades out.
#[cfg(feature = "repair")]
pub(crate) fn empty(like: &[u8], streams: usize) -> Option<Vec<u8>> {
    let first = *like.first()?;
    let samples = duration(like)?;
    let count = (samples / Kind::parse(first).samples) as u8;
    let mut packet = Vec::new();
    for _ in 1..streams {
        // All streams but the last one tell the length of their frames.
        packet.extend([first | 3, count, 0]);
    }
    packet.extend([first | 3, count]);
    Some(packet)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lengths(data: &[u8]) -> Result<Vec<usize>, Fault> {
        Ok(Frames::parse(data)?.frames.iter().map(|frame| frame.len()).collect())
    }

    #[test]
    fn frames_have_the_right_lengths() {
        const WIDE_20: u8 = 9 << 3;
        assert_eq!(lengths(&[WIDE_20]), Ok(vec![0]));
        assert_eq!(lengths(&[WIDE_20 | 1, 1, 2]), Ok(vec![1, 1]));
        lengths(&[WIDE_20 | 1, 1, 2, 3]).unwrap_err();
        assert_eq!(lengths(&[WIDE_20 | 2, 1, 2, 3, 4]), Ok(vec![1, 2]));
        lengths(&[WIDE_20 | 2, 252]).unwrap_err();
        lengths(&[WIDE_20 | 2, 2, 0]).unwrap_err();
        // three frames of the same length, two bytes of padding
        assert_eq!(lengths(&[WIDE_20 | 3, 0x43, 2, 1, 2, 3, 0, 0]), Ok(vec![1, 1, 1]));
        lengths(&[WIDE_20 | 3, 0x43, 9, 1, 2, 3, 0, 0]).unwrap_err();
        assert_eq!(lengths(&[WIDE_20 | 3, 0x83, 1, 0, 7, 8, 9]), Ok(vec![1, 0, 2]));
        lengths(&[WIDE_20 | 3, 0]).unwrap_err();
        lengths(&[WIDE_20 | 3, 7]).unwrap_err();
        lengths(&[]).unwrap_err();
    }

    #[test]
    fn delimited_packets_end_before_the_next_one() {
        let packet = [9 << 3 | 1, 2, 1, 2, 3, 4, 5];
        let (frames, rest) = Frames::parse_delimited(&packet).unwrap();
        assert_eq!(frames.frames, [[1, 2], [3, 4]]);
        assert_eq!(rest, [5]);
        assert_eq!(duration(&packet), Some(1920));
    }
}
