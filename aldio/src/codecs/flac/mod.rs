//! FLAC (RFC 9639).

mod header;
mod predictor;
#[cfg(feature = "repair")]
pub(crate) mod rewrite;
mod subframe;

use alloc::vec::Vec;

pub(crate) use header::{FrameHeader, StreamFormat, StreamInfo, channel_layout};

use self::{header::ChannelMode, subframe::Word};
use super::Decoder;
use crate::{
    bits::BitReader,
    crc::Crc16,
    error::{Error, Result},
    media::{Packet, Track},
    samples::{AudioBuffer, Channels},
};

const CHECKSUM_BYTES: usize = 2;

/// Decodes single frames. Keeps room for the difference of two channels when it needs more than 32 bits.
#[derive(Debug, Default)]
pub(crate) struct FrameDecoder {
    wide: Vec<i64>,
}

/// What is wrong with a frame.
type Fault = &'static str;

impl FrameDecoder {
    /// Decodes the frame at the start of `data` and returns its length in bytes, which its checksum has confirmed.
    pub(crate) fn decode(
        &mut self,
        data: &[u8],
        stream: Option<StreamFormat>,
        channels: Option<Channels>,
        out: &mut AudioBuffer,
    ) -> Result<usize, Fault> {
        let header = FrameHeader::parse(data).ok_or("the header of a frame is broken")?;
        let format = header
            .format(stream)
            .ok_or("a frame does not tell its rate or number of bits")?;
        let layout = channel_layout(format.channels);
        let layout = channels
            .filter(|channels| channels.count() == layout.count())
            .unwrap_or(layout);
        let body = data.get(header.bytes..).unwrap_or_default();
        let mut reader = BitReader::new(body);
        let block = usize::from(header.block_size);
        let outputs = out.start_int(format.sample_rate, layout, format.bits, block);
        self.decode_channels(&mut reader, header.mode, u32::from(format.bits), outputs)?;

        let end = header.bytes + reader.align() + CHECKSUM_BYTES;
        let frame = data.get(..end).ok_or("a frame ends inside of its samples")?;
        if !Crc16::of(frame).is_zero() {
            return Err("the checksum of a frame is wrong");
        }
        Ok(end)
    }

    fn decode_channels<'o>(
        &mut self,
        reader: &mut BitReader<'_>,
        mode: ChannelMode,
        bits: u32,
        mut outputs: impl Iterator<Item = &'o mut [i32]>,
    ) -> Result<(), &'static str> {
        if let ChannelMode::Independent(_) = mode {
            return outputs.try_for_each(|output| subframe::decode(reader, bits, output));
        }
        let (Some(first), Some(second)) = (outputs.next(), outputs.next()) else {
            return Err("a frame of two channels has fewer");
        };
        // The difference of two channels has one bit more than they have.
        if bits < i32::BITS {
            let (first_bits, second_bits) = match mode {
                ChannelMode::SideRight => (bits + 1, bits),
                _ => (bits, bits + 1),
            };
            subframe::decode(reader, first_bits, first)?;
            subframe::decode(reader, second_bits, second)?;
            match mode {
                ChannelMode::SideRight => side_right(first, second),
                ChannelMode::MidSide => mid_side(first, second),
                _ => left_side(first, second),
            }
            return Ok(());
        }
        self.wide.resize(first.len(), 0);
        if mode == ChannelMode::SideRight {
            subframe::decode(reader, bits + 1, &mut self.wide)?;
            subframe::decode(reader, bits, second)?;
            for ((left, &right), &side) in first.iter_mut().zip(&*second).zip(&self.wide) {
                *left = i32::from_wide(i64::from(right).wrapping_add(side));
            }
            return Ok(());
        }
        subframe::decode(reader, bits, first)?;
        subframe::decode(reader, bits + 1, &mut self.wide)?;
        for ((left, right), &side) in first.iter_mut().zip(second).zip(&self.wide) {
            if mode == ChannelMode::MidSide {
                *left = i32::from_wide(i64::from(*left).wrapping_add(half_of_side(side)));
            }
            *right = i32::from_wide(i64::from(*left).wrapping_sub(side));
        }
        Ok(())
    }
}

/// What has to be added to the middle to get the left channel. The middle was rounded down, the lowest bit of the difference tells whether it was odd.
const fn half_of_side(side: i64) -> i64 {
    (side >> 1).wrapping_add(side & 1)
}

fn left_side(left: &[i32], side: &mut [i32]) {
    for (&left, side) in left.iter().zip(side) {
        *side = left.wrapping_sub(*side);
    }
}

fn side_right(side: &mut [i32], right: &[i32]) {
    for (side, &right) in side.iter_mut().zip(right) {
        *side = side.wrapping_add(right);
    }
}

fn mid_side(mid: &mut [i32], side: &mut [i32]) {
    for (mid, side) in mid.iter_mut().zip(side) {
        let left = mid.wrapping_add(*side >> 1).wrapping_add(*side & 1);
        *side = left.wrapping_sub(*side);
        *mid = left;
    }
}

#[derive(Debug)]
pub(super) struct FlacDecoder {
    stream: StreamFormat,
    channels: Channels,
    frames: FrameDecoder,
}

impl FlacDecoder {
    pub(super) fn new(track: &Track) -> Result<Self> {
        Ok(Self {
            stream: StreamInfo::parse(&track.codec_config, 0)?.format,
            channels: track.channels,
            frames: FrameDecoder::default(),
        })
    }
}

impl Decoder for FlacDecoder {
    fn decode(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> Result<()> {
        self.frames
            .decode(&packet.data, Some(self.stream), Some(self.channels), out)
            .map(drop)
            .map_err(|fault| Error::damaged(fault, packet.offset))
    }

    fn reset(&mut self) {}
}
