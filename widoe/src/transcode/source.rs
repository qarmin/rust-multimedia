//! What the old video is, and which of its pictures go where.

use std::ops::Range;

use super::{Thinning, ticks_of};
use crate::{
    edit::plan::Plan,
    media::{HdrInfo, Scanning, Track},
};

/// What is known about the video to encode again.
#[derive(Debug, Clone)]
pub(super) struct Source {
    pub(super) track: Track,
    /// When its pictures are shown, in rising order.
    pub(super) times: Vec<i64>,
    /// When those are shown that decoding can start with, in rising order.
    pub(super) entries: Vec<i64>,
    /// The packets tell other times than those.
    pub(super) has_decoding_times: bool,
    /// Of several pictures with the same time only the last one is seen.
    pub(super) leaves_out: bool,
    /// Ticks that a picture is usually shown.
    pub(super) step: i64,
    /// Which field comes first in pictures that are to become progressive.
    pub(super) top_first: Option<bool>,
    /// Such pictures become two, one for each field.
    pub(super) shows_both_fields: bool,
    pub(super) scanning: Option<Scanning>,
    pub(super) hdr: HdrInfo,
    /// Bytes of the packets by the times at which they are shown.
    pub(super) sizes: Vec<(i64, u32)>,
    /// Bytes of the pictures that stay.
    pub(super) bytes: u64,
}

/// A part of the old time line in ticks of the video, and where it goes.
#[derive(Debug, Clone)]
pub(super) struct Place {
    pub(super) old: Range<i64>,
    pub(super) start: i64,
}

impl Source {
    /// New pictures for each old one; a clock that counts whole pictures has no time for a second one.
    pub(super) const fn multiple(&self) -> u32 {
        if self.shows_both_fields && self.top_first.is_some() && self.step > 1 {
            2
        } else {
            1
        }
    }

    /// What the new container says about fields that are still in the pictures, which the encoders do not mark.
    pub(super) fn fields_left(&self, is_cropped: bool, new_height: u32) -> Option<Scanning> {
        let old_height = self.track.video()?.height;
        // a scaled picture has no lines that belong to one field, and encoders may take an odd line off
        let has_same_lines = !is_cropped && old_height & !1 == new_height & !1;
        self.scanning.filter(|scanning| {
            has_same_lines && self.top_first.is_none() && matches!(scanning, Scanning::Interlaced { .. })
        })
    }

    /// New pictures a second.
    pub(super) fn rate(&self) -> f64 {
        const USUAL: f64 = 25.0;
        let old = self.track.frame_rate().filter(|&rate| rate > 0.0).unwrap_or(USUAL);
        old * f64::from(self.multiple())
    }

    /// Ticks that a new picture is usually shown.
    pub(super) fn new_step(&self) -> i64 {
        (self.step / i64::from(self.multiple())).max(1)
    }

    /// When the second field of a picture is shown in the old video, if it becomes a picture of its own.
    pub(super) fn second_field(&self, time: i64, place: &Place) -> Option<i64> {
        if self.multiple() == 1 {
            return None;
        }
        let next = self.times.partition_point(|&other| other <= time);
        let until_next = self.times.get(next).map_or(self.step, |next| next - time);
        // a picture that is held for long was not taken later
        let second = time + until_next.min(self.step) / 2;
        (second > time && second < place.old.end).then_some(second)
    }

    pub(super) fn places(&self, plan: &Plan) -> Vec<Place> {
        let ticks = |seconds: f64| ticks_of(self.track.time_base, seconds);
        let parts = plan.changes.parts.iter();
        parts
            .map(|part| Place {
                old: ticks(part.old.start)..ticks(part.old.end),
                start: ticks(part.start),
            })
            .collect()
    }

    /// Pictures that stay when there are at most so many a second.
    pub(super) fn thinned(&self, plan: &Plan, most: Option<f64>) -> u64 {
        let Some(mut thinning) = Thinning::new(self, most) else {
            return self.pictures_of(plan) as u64 * u64::from(self.multiple());
        };
        let places = self.places(plan);
        let times = places.iter().flat_map(|place| {
            let kept = self.times.iter().filter(|time| place.old.contains(time));
            kept.flat_map(move |&time| [Some(time), self.second_field(time, place)])
                .flatten()
                .map(move |time| time - place.old.start + place.start)
        });
        times
            .filter(|&time| thinning.keeps(self.track.time_base.seconds(time)))
            .count() as u64
    }

    /// How long the pictures that stay are shown; sound may go on behind them.
    pub(super) fn seconds(&self, plan: &Plan) -> f64 {
        let lengths = self.places(plan).into_iter().filter_map(|place| {
            let first = self.times.partition_point(|&time| time < place.old.start);
            let end = self.times.partition_point(|&time| time < place.old.end);
            let shown = self.times.get(first..end)?;
            Some(shown.last()?.saturating_sub(*shown.first()?).saturating_add(self.step))
        });
        self.track.time_base.seconds(lengths.sum())
    }

    /// Bytes of the old pictures that are shown in this part.
    pub(super) fn bytes_in(&self, part: &Range<i64>) -> u64 {
        let first = self.sizes.partition_point(|&(time, _)| time < part.start);
        let end = self.sizes.partition_point(|&(time, _)| time < part.end);
        let sizes = self.sizes.get(first..end).unwrap_or_default();
        sizes.iter().map(|&(_, size)| u64::from(size)).sum()
    }

    /// Bytes of an old picture in these parts on average.
    pub(super) fn mean_bytes(&self, places: &[Place]) -> f64 {
        let before = |end: i64| self.times.partition_point(|&time| time < end);
        let pictures = |part: &Range<i64>| before(part.end).saturating_sub(before(part.start));
        let bytes: u64 = places.iter().map(|place| self.bytes_in(&place.old)).sum();
        let pictures: usize = places.iter().map(|place| pictures(&place.old)).sum();
        bytes as f64 / pictures.max(1) as f64
    }

    pub(super) fn pictures_of(&self, plan: &Plan) -> usize {
        let places = self.places(plan);
        let is_kept = |time: &&i64| places.iter().any(|place| place.old.contains(time));
        self.times.iter().filter(is_kept).count()
    }
}
