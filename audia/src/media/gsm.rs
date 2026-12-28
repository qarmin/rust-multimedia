//! The two forms in which files hold the frames of GSM 06.10.

/// How the bits of a frame with 160 samples lie in a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum GsmPacking {
    /// One frame in 33 bytes behind a mark of 4 bits, the highest bit of every number first, as in `.gsm`, QuickTime, AIFF and CAF.
    Bytes33,
    /// Two frames in 65 bytes without a mark, the lowest bit of every number first, as in the files of Microsoft.
    Bytes65,
}

impl GsmPacking {
    /// Of the smallest unit that ends with a whole byte.
    pub const fn packet_bytes(self) -> u32 {
        match self {
            Self::Bytes33 => 33,
            Self::Bytes65 => 65,
        }
    }

    /// In [`Self::packet_bytes`].
    pub const fn packet_samples(self) -> u32 {
        const FRAME_SAMPLES: u32 = 160;
        match self {
            Self::Bytes33 => FRAME_SAMPLES,
            Self::Bytes65 => 2 * FRAME_SAMPLES,
        }
    }
}
