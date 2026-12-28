use core::time::Duration;

use crate::samples::{AudioBuffer, AudioSpec};

/// Interleaved samples of all channels.
#[derive(Debug, Clone, Copy)]
pub struct Block<'r, S = f32> {
    pub samples: &'r [S],
    pub spec: AudioSpec,
    /// Samples of one channel in front of this block.
    pub position: u64,
}

impl<S> Block<'_, S> {
    pub fn time(&self) -> Duration {
        self.spec.time_of(self.position)
    }
}

/// Samples as the codec produced them.
#[derive(Debug, Clone, Copy)]
pub struct NativeBlock<'r> {
    pub samples: &'r AudioBuffer,
    /// Samples of one channel in front of this block.
    pub position: u64,
}

impl NativeBlock<'_> {
    pub fn time(&self) -> Duration {
        self.samples.spec().time_of(self.position)
    }
}

/// A block with the reason for its silence.
pub(super) struct Piece<'r> {
    pub(super) block: NativeBlock<'r>,
    /// Silence in the place of damaged or missing sound.
    pub(super) is_lost: bool,
}

/// Sound that is ready to be handed out: silence, then a copy of what was lost, then the decoded packet.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Pending {
    pub(super) silence: u64,
    pub(super) copy: bool,
    pub(super) decoded: bool,
}

impl Pending {
    pub(super) const fn is_empty(self) -> bool {
        self.silence == 0 && !self.copy && !self.decoded
    }
}

/// Silence that waits for the next packet, which may have a copy of the lost sound.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Postponed {
    pub(super) silence: u64,
    /// Of its first sample.
    pub(super) position: u64,
}

impl Postponed {
    pub(super) const fn add(&mut self, silence: u64, position: u64) {
        if self.silence == 0 {
            self.position = position;
        }
        self.silence += silence;
    }
}
