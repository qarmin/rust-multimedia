//! Which slices of H.264 begin a picture where they may come in any order.

use super::{Slice, Stream};
use crate::media::VideoCodec;

/// So much of a unit has all that is read of a slice, and the settings of streams with slices in any order.
pub(crate) const HEAD: usize = 64;
/// Set in the first byte of a slice that begins at the first macroblock.
const FIRST_MACROBLOCK: u8 = 0x80;

/// Whether these are settings of the Baseline or Extended profile without the promise to keep to the Main profile, whose
/// slices are in order: ITU-T H.264 sections A.2.1 to A.2.3.
pub(crate) const fn may_come_in_any_order(unit: &[u8]) -> bool {
    const SEQUENCE: u8 = 7;
    const BASELINE: u8 = 66;
    const EXTENDED: u8 = 88;
    const FITS_MAIN: u8 = 0x40;
    matches!(unit, [header, BASELINE | EXTENDED, promises, ..] if *header & 0x1F == SEQUENCE && *promises & FITS_MAIN == 0)
}

/// Follows a stream from such settings on.
#[derive(Debug, Clone)]
pub(crate) struct Pictures {
    stream: Stream,
    last: Option<Slice>,
    has_first_macroblock: bool,
}

impl Pictures {
    pub(crate) fn new() -> Self {
        Self {
            stream: Stream::new(VideoCodec::H264),
            last: None,
            has_first_macroblock: false,
        }
    }

    /// Whether the unit begins another picture than the slice before, `None` when it is no slice that can be read. The
    /// rule is that of ITU-T H.264 section 7.4.1.2.4, but two slices at the first macroblock are two pictures even
    /// when nothing else tells them apart, as some encoders give all key pictures the same number.
    pub(crate) fn begins_with(&mut self, unit: &[u8]) -> Option<bool> {
        let slice = self.stream.read(unit.get(..HEAD).unwrap_or(unit))?;
        let is_first = unit.get(1).is_some_and(|first| first & FIRST_MACROBLOCK != 0);
        let begins = is_first && self.has_first_macroblock
            || self.last.as_ref().is_none_or(|last| last.identity != slice.identity);
        self.has_first_macroblock = is_first || self.has_first_macroblock && !begins;
        self.last = Some(slice);
        Some(begins)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_profiles_that_allow_it_have_slices_in_any_order() {
        assert!(may_come_in_any_order(&[0x67, 66, 0x80, 30]));
        assert!(may_come_in_any_order(&[0x67, 88, 0, 30]));
        assert!(!may_come_in_any_order(&[0x67, 66, 0xC0, 30]));
        assert!(!may_come_in_any_order(&[0x67, 77, 0, 30]));
        assert!(!may_come_in_any_order(&[0x68, 66, 0, 30]));
    }
}
