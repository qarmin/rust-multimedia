//! What can be wrong with a NAL unit.

use crate::decoders::common::error::Error;

pub(crate) type Result<T, E = Fault> = std::result::Result<T, E>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fault {
    Truncated,
    Invalid(&'static str),
    /// Nothing is wrong, this decoder lacks something.
    Unsupported(&'static str),
    /// Data is left in a slice whose macroblocks are complete.
    SurplusData,
    /// A slice goes on behind the last macroblock of the picture.
    SliceOutside,
    /// Macroblocks of the picture are in none of its slices.
    IncompletePicture,
}

impl Fault {
    pub(crate) fn at(self, offset: u64) -> Error {
        let what = match self {
            Self::Truncated => {
                return Error::Truncated {
                    what: "H.264 NAL unit",
                    offset,
                };
            }
            Self::Unsupported(what) => return Error::Unsupported(format!("H.264 {what}")),
            Self::Invalid(what) => what,
            Self::SurplusData => "H.264 slice: data behind its last macroblock",
            Self::SliceOutside => "H.264 slice: it goes on behind the picture",
            Self::IncompletePicture => "H.264 picture: macroblocks are missing",
        };
        Error::Malformed { what, offset }
    }
}
