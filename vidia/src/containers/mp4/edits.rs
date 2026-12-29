//! Edit lists, which tell when the samples of a track are shown.

use super::boxes::Mp4Box;
use crate::{error::Result, reader::ByteReader};

/// Media time of an edit that shows nothing.
const EMPTY_EDIT: i64 = -1;

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Edit {
    duration: u64,
    media_time: i64,
}

/// Some writers count edits that are not there, so the end of the box ends the list too.
pub(super) fn parse_edits(elst: &Mp4Box<'_>) -> Result<Vec<Edit>> {
    let mut reader = ByteReader::new(elst.payload, elst.payload_offset, "elst box");
    let version = reader.u8()?;
    reader.skip(3)?;
    let count = reader.u32_be()? as usize;
    let mut read = || -> Result<Edit> {
        let edit = if version == 0 {
            Edit {
                duration: u64::from(reader.u32_be()?),
                media_time: i64::from(reader.i32_be()?),
            }
        } else {
            Edit {
                duration: reader.u64_be()?,
                media_time: reader.i64_be()?,
            }
        };
        reader.skip(4)?;
        Ok(edit)
    };
    Ok((0..count).map_while(|_| read().ok()).collect())
}

/// What is added to the times of samples from one time of the media on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Shift {
    from: i64,
    change: Change,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    By(i64),
    /// The samples are hidden: all get the time at which the next piece starts.
    HeldAt(i64),
}

/// What is added to the times of samples. Times that follow each other in the media never change their order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Shifts {
    first: i64,
    /// Behind each pause and around what is left out.
    others: Vec<Shift>,
}

impl Shifts {
    /// The one for a sample at this time of the media.
    pub(super) fn at(&self, time: i64) -> i64 {
        let behind = self.others.partition_point(|shift| shift.from <= time);
        let shift = behind.checked_sub(1).and_then(|index| self.others.get(index));
        match shift.map(|shift| shift.change) {
            None => self.first,
            Some(Change::By(by)) => by,
            Some(Change::HeldAt(shown)) => shown.saturating_sub(time),
        }
    }

    /// Whether nothing of a track that ends at this time of the media is shown.
    pub(super) fn hide_all_until(&self, end: i64) -> bool {
        end > 0 && end.saturating_add(self.at(end)) <= 0
    }

    /// The one for the last piece.
    pub(super) fn last(&self) -> i64 {
        let moved = self.others.iter().rev().find_map(|shift| match shift.change {
            Change::By(by) => Some(by),
            Change::HeldAt(_) => None,
        });
        moved.unwrap_or(self.first)
    }

    fn push(&mut self, from: i64, change: Change) {
        self.others.push(Shift { from, change });
    }
}

/// `isomp4mux` of GStreamer lists only what is cut off the first and the last packet of a track of sound, as if nothing in between was shown.
/// Returns whether it was so.
pub(super) fn join_tiny_ends(edits: &mut Vec<Edit>, movie_scale: u32, media_scale: u32) -> bool {
    /// Parts of a second. No person keeps two pieces that are shorter.
    const TINY: u32 = 10;
    let is_tiny = |edit: &Edit| edit.media_time >= 0 && edit.duration < u64::from(movie_scale / TINY);
    let [first, last] = edits.as_slice() else {
        return false;
    };
    let left_out = last.media_time.saturating_sub(first.media_time);
    let are_tiny_ends = is_tiny(first) && is_tiny(last) && left_out > i64::from(media_scale / TINY);
    if are_tiny_ends {
        let between = u128::from(left_out.unsigned_abs()) * u128::from(movie_scale) / u128::from(media_scale.max(1));
        let duration = u64::try_from(between).unwrap_or(u64::MAX).saturating_add(last.duration);
        let media_time = first.media_time;
        *edits = vec![Edit { duration, media_time }];
    }
    are_tiny_ends
}

/// Leading empty edits delay the track, the first real edit cuts its beginning.
fn first_shift(edits: &[Edit], movie_scale: u32, media_scale: u32) -> i64 {
    let mut delay = 0_u64;
    for edit in edits {
        if edit.media_time != EMPTY_EDIT {
            return in_media(delay, movie_scale, media_scale).saturating_sub(edit.media_time);
        }
        delay = delay.saturating_add(edit.duration);
    }
    0
}

/// Ticks of the movie in those of a track.
fn in_media(ticks: u64, movie_scale: u32, media_scale: u32) -> i64 {
    let ticks = u128::from(ticks) * u128::from(media_scale) / u128::from(movie_scale.max(1));
    i64::try_from(ticks).unwrap_or(i64::MAX)
}

/// How long all samples of a track last. Muxers often count up to the end of the last picture shown, which is later by the delay that pictures
/// shown in another order need, while an edit that only hides this delay has the length itself.
pub(super) fn length_of_samples(edits: &[Edit], movie_scale: u32, media_scale: u32, announced: u64) -> u64 {
    let [edit] = edits else { return announced };
    let shown = in_media(edit.duration, movie_scale, media_scale).unsigned_abs();
    let hidden = u64::try_from(edit.media_time).unwrap_or(0);
    match announced.checked_sub(shown) {
        Some(delay) if shown > 0 && delay < hidden => shown,
        _ => announced,
    }
}

/// Whether the edits last as long as all samples together. Then none is meant to be hidden at the end, although `mp4mux` of GStreamer does so
/// when pictures are shown in another order than they are coded and do not last equally long.
#[cfg(feature = "edit")]
pub(super) fn last_as_long(edits: &[Edit], movie_scale: u32, media_scale: u32, ticks: u64) -> bool {
    let shown = edits.iter().filter(|edit| edit.media_time != EMPTY_EDIT);
    let shown = shown.fold(0_u64, |sum, edit| sum.saturating_add(edit.duration));
    in_media(shown.saturating_add(1), movie_scale, media_scale).unsigned_abs() >= ticks
}

/// Where the edits end the track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LastShown {
    /// Everything up to the last sample is shown.
    Everything,
    /// Nothing from this time on, which counts like those of the packets.
    Until(i64),
    /// Like `Until`, but edits also leave something out in the middle.
    Cut(i64),
    /// Edits change the order or show a piece several times.
    SeveralPieces,
}

/// The times of a track whose pieces come in the order of the media, maybe with pauses in between or with something left
/// out. Of others only the first piece counts.
pub(super) fn apply_edits(edits: &[Edit], movie_scale: u32, media_scale: u32) -> (Shifts, LastShown) {
    /// Ticks of the media by which one edit may miss the end of the one before, besides one of the movie.
    const ROUNDING: i64 = 1;
    let mut shifts = Shifts {
        first: first_shift(edits, movie_scale, media_scale),
        others: Vec::new(),
    };
    let allowed = in_media(1, movie_scale, media_scale).saturating_add(ROUNDING);
    let mut last_shown = LastShown::Everything;
    let mut is_cut = false;
    let mut start = 0_u64;
    let mut is_paused = false;
    let mut media_end: Option<i64> = None;
    for edit in edits.iter().filter(|edit| edit.duration > 0) {
        let end = start.saturating_add(edit.duration);
        if edit.media_time == EMPTY_EDIT {
            is_paused = true;
        } else {
            if let Some(media_end) = media_end {
                let shown = in_media(start, movie_scale, media_scale);
                let by = shown.saturating_sub(edit.media_time);
                if edit.media_time < media_end.saturating_sub(allowed) {
                    shifts.others.clear();
                    return (shifts, LastShown::SeveralPieces);
                }
                if edit.media_time > media_end.saturating_add(allowed) {
                    is_cut = true;
                    shifts.push(media_end, Change::HeldAt(shown));
                    shifts.push(edit.media_time, Change::By(by));
                } else if is_paused {
                    shifts.push(edit.media_time, Change::By(by.max(shifts.last())));
                }
            }
            is_paused = false;
            media_end = Some(
                edit.media_time
                    .saturating_add(in_media(edit.duration, movie_scale, media_scale)),
            );
            let end = in_media(end, movie_scale, media_scale);
            last_shown = if is_cut {
                LastShown::Cut(end)
            } else {
                LastShown::Until(end)
            };
        }
        start = end;
    }
    (shifts, last_shown)
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn edit(duration: u64, media_time: i64) -> Edit {
        Edit { duration, media_time }
    }

    fn apply(edits: &[Edit]) -> (Shifts, LastShown) {
        apply_edits(edits, 1000, 12800)
    }

    #[test]
    fn edits_delay_and_cut_the_start() {
        let shift = |edits: &[Edit]| apply(edits).0.last();
        assert_eq!(shift(&[edit(4000, 2048)]), -2048);
        assert_eq!(shift(&[edit(500, EMPTY_EDIT), edit(4000, 2048)]), 6400 - 2048);
        assert_eq!(shift(&[]), 0);
    }

    #[test]
    fn a_hidden_delay_is_no_part_of_the_length() {
        let length = |edits: &[Edit], announced| length_of_samples(edits, 1000, 12800, announced);
        assert_eq!(length(&[], 13312), 13312);
        assert_eq!(length(&[edit(1000, 1024)], 13312), 12800);
        assert_eq!(length(&[edit(1000, 1024)], 12800), 12800);
        // the beginning is cut off, a part is shown, or all there is
        assert_eq!(length(&[edit(1000, 1024)], 13824), 13824);
        assert_eq!(length(&[edit(500, 1024)], 13312), 13312);
        assert_eq!(length(&[edit(0, 1024)], 512), 512);
    }

    #[test]
    fn edits_end_the_track() {
        let last_shown = |edits: &[Edit]| apply(edits).1;
        assert_eq!(last_shown(&[]), LastShown::Everything);
        assert_eq!(last_shown(&[edit(0, 1024)]), LastShown::Everything);
        assert_eq!(last_shown(&[edit(500, 1024)]), LastShown::Until(6400));
        let delayed = [edit(500, EMPTY_EDIT), edit(500, 0), edit(1000, 6400)];
        assert_eq!(last_shown(&delayed), LastShown::Until(25600));
        assert_eq!(last_shown(&[edit(500, 0), edit(500, 12800)]), LastShown::Cut(12800));
        assert_eq!(last_shown(&[edit(500, 12800), edit(500, 0)]), LastShown::SeveralPieces);
        assert_eq!(last_shown(&[edit(500, 0), edit(500, 0)]), LastShown::SeveralPieces);
    }

    #[test]
    fn only_the_ends_of_a_track_are_listed() {
        let joined = |edits: &[Edit]| {
            let mut edits = edits.to_vec();
            join_tiny_ends(&mut edits, 1000, 48000);
            apply_edits(&edits, 1000, 48000).1
        };
        assert_eq!(
            joined(&[edit(7, 312), edit(6, 114_888)]),
            LastShown::Until(115_176 - 312)
        );
        assert!(matches!(joined(&[edit(7, 312), edit(500, 114_888)]), LastShown::Cut(_)));
        assert_eq!(joined(&[edit(7, 312), edit(6, 648)]), LastShown::Until(13 * 48));
    }

    #[cfg(feature = "edit")]
    #[test]
    fn edits_as_long_as_the_samples_hide_nothing_at_the_end() {
        let last_as_long = |edits: &[Edit]| last_as_long(edits, 1000, 12800, 25600);
        assert!(last_as_long(&[edit(2000, 1024)]) && last_as_long(&[edit(500, EMPTY_EDIT), edit(1999, 1024)]));
        assert!(!last_as_long(&[edit(500, EMPTY_EDIT), edit(1500, 1024)]));
    }

    #[test]
    fn edits_behind_the_end_hide_everything() {
        let all_hidden = |edits: &[Edit]| apply(edits).0.hide_all_until(25600);
        assert!(all_hidden(&[edit(1000, 1_275_069_150)]));
        assert!(!all_hidden(&[edit(1000, 25599)]) && !all_hidden(&[]));
        assert!(!all_hidden(&[edit(500, EMPTY_EDIT), edit(1000, 26000)]));
    }

    #[test]
    fn a_pause_moves_what_comes_behind_it() {
        let paused = [edit(500, 1024), edit(250, EMPTY_EDIT), edit(500, 7424)];
        let (shifts, last_shown) = apply(&paused);
        assert_eq!(last_shown, LastShown::Until(16000));
        assert_eq!([0, 7423].map(|time| shifts.at(time)), [-1024; 2]);
        // it is shown when 750 ms are over
        assert_eq!([7424, 100_000].map(|time| shifts.at(time)), [9600 - 7424; 2]);
        let without = [edit(500, 1024), edit(500, 7425)];
        assert!(apply(&without).0.others.is_empty());
        let cut = [edit(500, 0), edit(250, EMPTY_EDIT), edit(500, 6400), edit(500, 0)];
        let (shifts, last_shown) = apply(&cut);
        assert_eq!((shifts.at(6400), last_shown), (0, LastShown::SeveralPieces));
    }

    #[test]
    fn what_is_left_out_takes_no_time() {
        let shown = |edits: &[Edit], times: [i64; 6]| {
            let shifts = apply(edits).0;
            times.map(|time| time + shifts.at(time))
        };
        let times = [0, 6399, 6400, 12799, 12800, 13000];
        let cut = [edit(500, 0), edit(500, 12800)];
        assert_eq!(shown(&cut, times), [0, 6399, 6400, 6400, 6400, 6600]);
        assert_eq!(apply(&cut).0.last(), -6400);
        // the second piece starts when 750 ms are over
        let paused = [edit(500, 0), edit(250, EMPTY_EDIT), edit(500, 12800)];
        assert_eq!(shown(&paused, times), [0, 6399, 9600, 9600, 9600, 9800]);
        assert_eq!(apply(&paused).1, LastShown::Cut(16000));
        let twice = [edit(500, 0), edit(250, 9600), edit(500, 19200)];
        let times = [6399, 6400, 9600, 12799, 12800, 19300];
        assert_eq!(shown(&twice, times), [6399, 6400, 6400, 9599, 9600, 9700]);
    }
}
