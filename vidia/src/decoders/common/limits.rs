use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use crate::decoders::common::error::{Error, Result};

const DEFAULT_MAX_PIXELS: u64 = 1 << 27;
const DEFAULT_MAX_PACKET_BYTES: u64 = 1 << 28;
const DEFAULT_MAX_INDEX_ENTRIES: u64 = 1 << 26;

/// Bounds on what a hostile file can make the library allocate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Luma samples of one frame.
    pub max_pixels: u64,
    pub max_packet_bytes: u64,
    /// Samples, blocks or chunks an index may describe.
    pub max_index_entries: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_pixels: DEFAULT_MAX_PIXELS,
            max_packet_bytes: DEFAULT_MAX_PACKET_BYTES,
            max_index_entries: DEFAULT_MAX_INDEX_ENTRIES,
        }
    }
}

impl Limits {
    pub fn check_frame_size(&self, width: u32, height: u32) -> Result<()> {
        if u64::from(width) * u64::from(height) > self.max_pixels {
            return Err(Error::LimitExceeded {
                what: "frame size in pixels",
                limit: self.max_pixels,
            });
        }
        Ok(())
    }
}

/// Shared flag polled by every long operation. Clones refer to the same flag.
#[derive(Debug, Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    /// Shares a flag the application already has, such as the stop flag of a scan.
    pub const fn from_flag(flag: Arc<AtomicBool>) -> Self {
        Self(flag)
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    pub fn check(&self) -> Result<()> {
        if self.is_cancelled() {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }
}
