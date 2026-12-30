//! Tracks of files that lost the description of them: what the packets tell takes its place.

use crate::media::{Packet, Track, TrackKind};

/// Sound by the name that a container has to know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SoundName {
    Aac,
    Ac3,
    EnhancedAc3,
    /// With the number of the layer.
    Mpeg(u8),
    Opus,
    Flac,
    Dts,
    PlainText,
    /// Numbers without compression.
    Plain,
    /// The laws of ITU-T G.711.
    Law {
        is_a: bool,
    },
}

impl SoundName {
    /// From the header of a frame of MPEG audio.
    pub(crate) fn of_mpeg(frame: &[u8]) -> Option<Self> {
        const LAYERS: u8 = 4;
        Some(Self::Mpeg(LAYERS - (frame.get(1)? >> 1 & 3)))
    }
}

/// What a track must be, by its packets.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Description {
    pub(crate) track: u32,
    pub(crate) kind: TrackKind,
    /// `None` for video.
    pub(crate) sound: Option<SoundName>,
    pub(crate) config: Vec<u8>,
    /// Pictures a second, when their times are even.
    pub(crate) frame_rate: Option<f64>,
}

/// Packets from the beginning of what is left of a file.
pub(crate) struct Remains<'a> {
    pub(crate) tracks: Vec<Track>,
    /// In the order of the file.
    pub(crate) packets: Vec<Packet<'a>>,
}

/// Packets that tell enough about every track.
pub(crate) const MOST_PACKETS: usize = 4000;
/// Their data.
pub(crate) const MOST_BYTES: usize = 32 << 20;
