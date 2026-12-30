//! Decoding pictures with settings that may be wrong, up to the first fault.

use std::panic::{AssertUnwindSafe, catch_unwind};

use super::{settings::Settings, units::Picture};
use crate::decoders::h264::{decoder::Decoder, decoding::Rules, fault::Fault};

const CONTRADICTION: Fault = Fault::Invalid("other references are kept than there is room for");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Outcome {
    /// Pictures in front of the first fault.
    pub(super) pictures: usize,
    /// Those of the picture with the fault that could be read.
    pub(super) macroblocks: u32,
    fault: Option<Fault>,
}

impl Outcome {
    const FAILED: Self = Self {
        pictures: 0,
        macroblocks: 0,
        fault: Some(Fault::Truncated),
    };

    pub(super) const fn is_good(&self) -> bool {
        self.fault.is_none()
    }

    /// Nothing is wrong except that the data ends before the last row.
    pub(super) fn lacks_macroblocks(&self) -> bool {
        self.fault == Some(Fault::IncompletePicture)
    }

    /// Nothing is wrong with a picture that is taken for lower than it is.
    pub(super) fn is_readable(&self) -> bool {
        const ENDS: [Fault; 2] = [Fault::SliceOutside, Fault::IncompletePicture];
        self.fault.is_none_or(|fault| ENDS.contains(&fault))
    }
}

fn rules(needs_references: bool) -> Rules {
    Rules {
        stops_at_fault: true,
        has_no_samples: true,
        needs_references,
        ..Rules::default()
    }
}

/// Reads the first slice of a picture.
pub(super) fn of_first_rows(settings: &Settings, picture: &Picture<'_>) -> Outcome {
    decode_slices(settings, &[(picture.set, &picture.slices[..1])], true)
}

/// Without the need for references every picture can be read for itself.
pub(super) fn decode(settings: &Settings, pictures: &[&Picture<'_>], needs_references: bool) -> Outcome {
    let slices: Vec<_> = (pictures.iter())
        .map(|picture| (picture.set, picture.slices.as_slice()))
        .collect();
    decode_slices(settings, &slices, needs_references)
}

fn decode_slices(settings: &Settings, pictures: &[(u32, &[&[u8]])], needs_references: bool) -> Outcome {
    let run = || {
        let mut decoder = Decoder::with_rules(rules(needs_references));
        let mut numbers: Vec<_> = pictures.iter().map(|&(set, _)| set).collect();
        numbers.sort_unstable();
        numbers.dedup();
        for set in settings.sets(&numbers) {
            if decoder.decode(&set, 0, None).is_err() {
                return Outcome::FAILED;
            }
        }
        for (count, (_, slices)) in pictures.iter().enumerate() {
            let result = slices.iter().try_for_each(|slice| decoder.decode(slice, 0, None));
            decoder.finish_picture();
            let fault = result
                .err()
                .or_else(|| decoder.take_faults().first().map(|&(fault, _)| fault));
            let fault = fault.or_else(|| (needs_references && decoder.has_contradiction()).then_some(CONTRADICTION));
            if let Some(fault) = fault {
                return Outcome {
                    pictures: count,
                    macroblocks: decoder.macroblocks_before_fault(),
                    fault: Some(fault),
                };
            }
            while decoder.skip_frame() {}
        }
        Outcome {
            pictures: pictures.len(),
            macroblocks: u32::MAX,
            fault: None,
        }
    };
    catch_unwind(AssertUnwindSafe(run)).unwrap_or(Outcome::FAILED)
}
