//! The first packet of Speex in Ogg.

use alloc::{vec, vec::Vec};
/// What it begins with.
pub(crate) const MAGIC: &[u8] = b"Speex   ";

const NO_HEAD: &str = "the description of the Speex stream is broken";
const MOST_CHANNELS: u32 = 2;
/// Of a frame of the narrow form; each of the wider ones has twice as many.
const FRAME_SAMPLES: u32 = 160;
/// 40 ms at 48 kHz, more than any mode has.
const MOST_FRAME_SAMPLES: u32 = 1920;
/// Of a packet, far more than a second.
pub(super) const MOST_FRAMES: u32 = 100;
#[cfg(feature = "repair")]
const FRAME_BITS: u32 = 5;

/// The comments, and others that no known encoder writes.
pub(crate) fn headers_behind(packet: &[u8]) -> u32 {
    const MORE_HEADERS: usize = 68;
    const MOST: u32 = 16;
    let more = packet.get(MORE_HEADERS..).and_then(|rest| rest.first_chunk());
    1 + more.map_or(0, |more| u32::from_le_bytes(*more)).min(MOST)
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Head {
    pub(crate) sample_rate: u32,
    pub(crate) channels: u16,
    pub(crate) packet_samples: u32,
    /// Of every packet.
    pub(super) frames: u32,
    /// Bands above the narrow one.
    pub(super) layers: u32,
    version: u32,
}

impl Head {
    pub(crate) fn parse(packet: &[u8]) -> Result<Self, &'static str> {
        /// Two texts of 8 and 20 bytes stand in front of the numbers.
        const RATE: usize = 36;
        const LAYERS: usize = 40;
        const VERSION: usize = 44;
        const CHANNELS: usize = 48;
        const SAMPLES: usize = 56;
        const FRAMES: usize = 64;
        let number = |place: usize| {
            let bytes = packet.get(place..).and_then(|rest| rest.first_chunk()).ok_or(NO_HEAD)?;
            Ok(u32::from_le_bytes(*bytes))
        };
        let (sample_rate, channels) = (number(RATE)?, number(CHANNELS)?);
        let frame_samples = number(SAMPLES)?;
        // Old encoders leave it out.
        let frames = number(FRAMES)?.max(1);
        let is_possible = sample_rate > 0
            && (1..=MOST_CHANNELS).contains(&channels)
            && (1..=MOST_FRAME_SAMPLES).contains(&frame_samples)
            && frames <= MOST_FRAMES;
        if !packet.starts_with(MAGIC) || !is_possible {
            return Err(NO_HEAD);
        }
        let head = Self {
            sample_rate,
            channels: channels as u16,
            packet_samples: frame_samples * frames,
            frames,
            layers: number(LAYERS)?,
            version: number(VERSION)?,
        };
        if head.is_known() && frame_samples != FRAME_SAMPLES << head.layers {
            return Err(NO_HEAD);
        }
        Ok(head)
    }

    /// Whether it is the version of the format that all releases since 1.0 write.
    pub(super) const fn is_known(&self) -> bool {
        const VERSION: u32 = 4;
        const MOST_LAYERS: u32 = 2;
        self.version == VERSION && self.layers <= MOST_LAYERS
    }

    /// A packet whose frames all say that nothing was sent.
    #[cfg(feature = "repair")]
    pub(crate) fn empty_packet(&self) -> Vec<u8> {
        let bits = self.frames * FRAME_BITS;
        let mut packet = vec![0; bits.div_ceil(8) as usize];
        // What is left of the last byte is a zero and ones.
        if let (Some(last), 1..) = (packet.last_mut(), bits % 8) {
            *last = u8::MAX.unbounded_shr(bits % 8 + 1);
        }
        packet
    }
}
