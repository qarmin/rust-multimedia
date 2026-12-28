//! What can be wrong with a stream, without the place, which only the caller knows.

use crate::decoders::common::error::Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Truncated,
    Invalid(&'static str),
    Unsupported(&'static str),
}

pub type Outcome<T, E = Fault> = std::result::Result<T, E>;

impl Fault {
    pub fn at(self, offset: u64) -> Error {
        match self {
            Self::Truncated => Error::Truncated {
                what: "HEVC NAL unit",
                offset,
            },
            Self::Invalid(what) => Error::Malformed { what, offset },
            Self::Unsupported(what) => Error::Unsupported(format!("HEVC {what}")),
        }
    }
}

/// `Err` with this description unless the condition holds.
#[inline]
pub const fn ensure(condition: bool, what: &'static str) -> Outcome<()> {
    if condition { Ok(()) } else { Err(Fault::Invalid(what)) }
}
