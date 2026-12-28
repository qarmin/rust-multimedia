//! The encoder: 4:2:0 of the profiles Main and Main 10 with IDR, P and B pictures, written from ITU-T H.265.

mod ahead;
mod analysis;
mod arithmetic;
mod bitwriter;
mod block;
mod cabac;
#[expect(dead_code, reason = "generated for all of the syntax")]
mod context_tables;
mod crew;
mod deblock;
mod effort;
mod encoder;
mod frame;
mod headers;
mod inter;
mod inter_candidate;
mod inter_unit;
mod intra;
mod intra_unit;
mod kernels;
mod motion;
mod picture;
mod pixel;
mod plan;
mod prediction;
mod rate;
mod rdoq;
mod reference;
mod residual;
mod sao;
mod scan;
mod steady;
mod syntax;
mod transform;
mod wave;

pub use effort::Effort;
pub use encoder::Encoder;

use crate::encoders::common::{Budget, BufferLevel, FrameDuration, Look, Speed};

/// The average size that pictures should come near to.
#[derive(Clone, Copy, Debug)]
pub struct Bitrate {
    pub budget: Budget,
    pub frame_duration: FrameDuration,
    /// Of a player, where pictures have to be in time.
    pub buffer: Option<BufferLevel>,
}

/// The largest numbers that parameter sets of videos, sequences and pictures may have (7.4.3.1 to 7.4.3.3).
pub const LAST_VIDEO_SET: u32 = 15;
pub const LAST_SEQUENCE_SET: u32 = 15;
pub const LAST_PICTURE_SET: u32 = 63;

/// Numbers of the parameter sets. Two streams in one track need different ones.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SetNumbers {
    pub video: u32,
    pub sequence: u32,
    pub picture: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub width: usize,
    pub height: usize,
    pub qp: u8,
    /// Distance between IDR pictures; 0 keeps a single IDR at the start.
    pub idr_interval: usize,
    /// Number of B pictures between two anchors (P or IDR); 0 is low delay.
    pub b_frames: usize,
    pub deblock: bool,
    pub sao: bool,
    /// Moves `qp` from picture to picture.
    pub bitrate: Option<Bitrate>,
    /// Threads for a picture and for several of them side by side; the output is the same for every number.
    pub threads: usize,
    /// The default says nothing about it.
    pub look: Look,
    pub numbers: SetNumbers,
    pub effort: Effort,
}

impl Default for Config {
    /// Constant quantiser 28 without B pictures and with the in-loop filters on; the size has to be set.
    fn default() -> Self {
        Self {
            width: 0,
            height: 0,
            qp: 28,
            idr_interval: 0,
            b_frames: 0,
            deblock: true,
            sao: true,
            bitrate: None,
            threads: 1,
            look: Look::default(),
            numbers: SetNumbers::default(),
            effort: Effort::of(Speed::Slow),
        }
    }
}

/// One coded picture; `data` is Annex B without parameter sets.
pub struct Packet {
    pub data: Vec<u8>,
    pub display_index: usize,
    #[cfg(test)]
    pub reconstruction: Vec<u8>,
    /// Of all samples against the source.
    pub squared_error: f64,
}
