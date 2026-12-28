//! Counting the pictures of H.264 by a cycle of the sequence, ITU-T H.264 section 8.2.1.2.

use super::sets::{golomb, signed_golomb};
use crate::decoders::common::bit_reader::BitReader;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Cycle {
    /// Whether slices tell how far their picture is from the place that the cycle gives.
    pub(crate) has_deltas: bool,
    other_than_reference: i64,
    top_to_bottom: i64,
    /// The steps from one reference frame to the next, added up.
    places: Vec<i64>,
}

/// What a slice tells about the place of its picture.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Told {
    pub(crate) frame_number: u32,
    /// One more than the greatest number of a frame.
    pub(crate) numbers: i64,
    pub(crate) delta: i64,
    pub(crate) is_reference: bool,
    pub(crate) is_bottom: bool,
}

/// The last picture: frames before its number began anew, and the number.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Last {
    before: i64,
    frame_number: u32,
}

impl Cycle {
    /// `None` when it is longer than the standard allows.
    pub(crate) fn read(reader: &mut BitReader<'_>) -> Option<Self> {
        const MOST_STEPS: u32 = 255;
        let has_deltas = !reader.flag();
        let other_than_reference = signed_golomb(reader);
        let top_to_bottom = signed_golomb(reader);
        let steps = Some(golomb(reader)).filter(|&steps| steps <= MOST_STEPS)?;
        let places = (0..steps).scan(0, |place, _| {
            *place += signed_golomb(reader);
            Some(*place)
        });
        Some(Self {
            has_deltas,
            other_than_reference,
            top_to_bottom,
            places: places.collect(),
        })
    }

    pub(crate) fn count(&self, told: Told, last: &mut Last) -> i64 {
        if told.frame_number < last.frame_number {
            last.before += told.numbers;
        }
        last.frame_number = told.frame_number;
        let frames = last.before + i64::from(told.frame_number) - i64::from(!told.is_reference);
        let mut count = told.delta;
        if let Some(&length) = self.places.last()
            && frames > 0
        {
            let steps = self.places.len() as i64;
            let within = self.places.get(((frames - 1) % steps) as usize).copied();
            count += (frames - 1) / steps * length + within.unwrap_or_default();
        }
        if !told.is_reference {
            count += self.other_than_reference;
        }
        if told.is_bottom {
            count += self.top_to_bottom;
        }
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_between_two_is_shown_before_the_second() {
        let cycle = Cycle {
            has_deltas: false,
            other_than_reference: -2,
            top_to_bottom: 1,
            places: vec![4],
        };
        let mut last = Last::default();
        let mut count = |frame_number, is_reference| {
            let told = Told {
                frame_number,
                numbers: 4,
                delta: 0,
                is_reference,
                is_bottom: false,
            };
            cycle.count(told, &mut last)
        };
        let decoded = [
            (0, true),
            (1, true),
            (2, false),
            (2, true),
            (3, false),
            (3, true),
            (0, false),
            (0, true),
        ];
        assert_eq!(
            decoded.map(|(number, is_reference)| count(number, is_reference)),
            [0, 4, 2, 8, 6, 12, 10, 16]
        );
    }
}
