//! Lists of edits, which tell what of a track is played.

use super::{
    boxes::BoxPlace,
    movie::{FULL_BOX_BYTES, SoundTrack},
};
use crate::{
    error::Result,
    input::Input,
    media::{Codec, TimeBase},
};

/// The part of a track that is to be played, in ticks of the track.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Edit {
    pub(crate) start: i64,
    pub(crate) end: Option<i64>,
}

impl Edit {
    /// Nothing is played before the first sample, whose time in a recording of a stream may be that of the stream.
    pub(super) fn begin_at(&mut self, first: i64) {
        self.start = self.start.max(first);
        self.end = self.end.filter(|&end| end > self.start);
    }
}

pub(super) struct Edits {
    pub(super) shown: Edit,
    /// `isomp4mux` of GStreamer lists only what is cut off the first and the last packet, as if nothing in between was played.
    pub(super) are_tiny_ends: bool,
}

impl SoundTrack {
    /// Corrects what GStreamer writes into the list of edits. All samples have to be known.
    pub(super) fn correct_edit(&mut self, has_fragments: bool) {
        let delay = self
            .time_base
            .ticks_of_samples(self.entry.delay.into(), self.entry.sample_rate);
        let Edit { start, end } = &mut self.edit;
        let old_end = self.table.end();
        if self.entry.codec == Codec::Opus && self.table.add_delay(delay) {
            *end = end.filter(|&end| end < old_end).map(|end| end.saturating_add(delay));
            if *start != delay {
                *start = start.saturating_add(delay);
            }
        }
        // It tells the length of the first fragment, and once a start of many hours.
        if has_fragments && end.is_some_and(|end| self.table.goes_on_behind(end)) {
            *end = None;
        }
        let table_end = self.table.end();
        if *start >= table_end && table_end > 0 {
            // A few packets may have nothing but the delay of their encoder.
            self.hides_sound |= *start - table_end > i64::from(self.time_base.denominator());
            self.edit = Edit::default();
        }
        self.edit.begin_at(self.table.start());
    }
}

pub(super) fn read(input: &mut Input<'_>, edits: &BoxPlace, movie_rate: u32, unit: TimeBase) -> Result<Edits> {
    /// Parts of a second. No person keeps two pieces that are shorter.
    const TINY: u32 = 10;
    let mut fields = edits.read(input, "the list of edits")?;
    let is_long = fields.array::<FULL_BOX_BYTES>()?.first() == Some(&1);
    let count = fields.u32()? as usize;
    let bytes = if is_long { 20 } else { 12 };
    let movie = TimeBase::of_samples(movie_rate);
    let is_exact = unit.in_unit(1, movie) >= 1 && movie.in_unit(unit.in_unit(1, movie), unit) == 1;
    // Between two edits, one of which was rounded up.
    let tolerance = if is_exact {
        0
    } else {
        2 * movie.in_unit(1, unit).unsigned_abs() + 1
    };
    let mut edit = None::<Edit>;
    let mut is_first_tiny = false;
    let mut are_tiny_ends = false;
    for _ in 0..count.min(fields.left() / bytes) {
        let (duration, start) = if is_long {
            (fields.u64()?, fields.u64()?.cast_signed())
        } else {
            (u64::from(fields.u32()?), i64::from(fields.u32()?.cast_signed()))
        };
        fields.u32()?;
        if start < 0 {
            // Silence in front of the sound, which only lines tracks up.
            continue;
        }
        // The duration is rounded to the ticks of the movie, which often are longer; 0 stands for everything.
        let ticks = i64::try_from(duration).ok().filter(|&duration| duration > 0);
        let end = ticks.map(|ticks| {
            let ticks = movie.in_unit(ticks.saturating_add(i64::from(!is_exact)), unit);
            start.saturating_add(ticks)
        });
        let is_tiny = duration > 0 && duration < u64::from(movie_rate / TINY);
        match &mut edit {
            None => {
                is_first_tiny = is_tiny;
                edit = Some(Edit { start, end });
            }
            Some(edit) if edit.end.is_some_and(|end| end.abs_diff(start) <= tolerance) => edit.end = end,
            Some(edit) => {
                let left_out = start.saturating_sub(edit.start);
                are_tiny_ends =
                    count == 2 && is_first_tiny && is_tiny && left_out > i64::from(unit.denominator() / TINY);
                edit.end = None;
                break;
            }
        }
    }
    Ok(Edits {
        shown: edit.unwrap_or_default(),
        are_tiny_ends,
    })
}

#[cfg(test)]
mod tests {
    use alloc::boxed::Box;

    use super::{super::boxes, *};
    use crate::control::Control;

    const MOVIE_RATE: u32 = 1000;
    const SAMPLE_RATE: u32 = 44_100;

    /// Durations in milliseconds and starts in samples.
    fn edits_of(edits: &[(u32, i32)]) -> Edits {
        let mut body = vec![0, 0, 0, 0];
        body.extend((edits.len() as u32).to_be_bytes());
        for (duration, start) in edits {
            body.extend(duration.to_be_bytes());
            body.extend(start.to_be_bytes());
            body.extend([0, 1, 0, 0]);
        }
        let data = [&(body.len() as u32 + 8).to_be_bytes()[..], b"elst", &body].concat();
        let size = data.len() as u64;
        let mut input = Input::new(Box::new(data), Control::default());
        let place = boxes::find(&mut input, &(0..size), &[*b"elst"]).unwrap().unwrap();
        read(&mut input, &place, MOVIE_RATE, TimeBase::of_samples(SAMPLE_RATE)).unwrap()
    }

    fn edit_of(edits: &[(u32, i32)]) -> (i64, Option<i64>) {
        let edit = edits_of(edits).shown;
        (edit.start, edit.end)
    }

    #[test]
    fn edits_that_go_on_are_one() {
        assert_eq!(edit_of(&[]), (0, None));
        assert_eq!(edit_of(&[(1000, 1024)]), (1024, Some(1024 + 44_144)));
        assert_eq!(edit_of(&[(50, -1), (1000, 1024)]), (1024, Some(1024 + 44_144)));
        assert_eq!(
            edit_of(&[(1000, 1024), (1000, 1024 + 44_100)]),
            (1024, Some(1024 + 44_100 + 44_144))
        );
        assert_eq!(edit_of(&[(1000, 1024), (0, 1024 + 44_100)]), (1024, None));
        assert_eq!(edit_of(&[(1000, 1024), (1000, 50_000)]), (1024, None));
        assert_eq!(edit_of(&[(1000, 1024), (1000, 0)]), (1024, None));
    }

    #[test]
    fn only_the_ends_are_listed() {
        assert!(edits_of(&[(7, 312), (6, 114_888)]).are_tiny_ends);
        assert!(!edits_of(&[(7, 312), (600, 114_888)]).are_tiny_ends);
        assert!(!edits_of(&[(7, 312), (6, 621)]).are_tiny_ends);
        assert!(!edits_of(&[(7, 312), (6, 40_000), (6, 80_000)]).are_tiny_ends);
    }
}
