//! Which pictures of a part are encoded and which packets of it are copied.

use std::ops::Range;

use crate::edit::pictures::{Entry, Pictures};

/// A part of a video: pictures that are encoded, packets that are copied, and pictures that are encoded again.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct Patch {
    /// When the pictures are shown that lie before the first key picture.
    pub(super) head: Vec<i64>,
    /// Packets in the order of decoding.
    pub(super) copied: Range<usize>,
    /// Packets among them that are left out.
    pub(super) skipped: Vec<usize>,
    /// Pictures at the end that need one behind it.
    pub(super) tail: Vec<i64>,
}

/// Where a part lies in the new file.
#[derive(Debug, Clone, Copy)]
pub(super) struct Position {
    /// Nothing comes before it, which some places to start need.
    pub(super) is_first: bool,
    pub(super) is_last: bool,
}

/// What matters of a picture here.
#[derive(Debug, Clone, Copy)]
struct Candidate {
    pts: Option<i64>,
    entry: Entry,
    is_open_key: bool,
}

/// Divides pictures, given in the order of decoding.
fn divide(pictures: &[Candidate], shown: &Range<i64>, position: Position) -> Option<Patch> {
    let inside = |pts: &i64| shown.contains(pts);
    let told = || {
        (0..)
            .zip(pictures)
            .filter_map(|(index, picture)| Some((index, picture.pts?, picture.entry)))
    };
    let first = told().map(|(_, pts, _)| pts).filter(inside).min()?;
    let is_start = |pts: i64, entry: Entry| {
        entry == Entry::Anywhere || position.is_first && entry == Entry::Beginning && pts == first
    };
    let key = told()
        .filter(|&(_, pts, entry)| inside(&pts) && is_start(pts, entry))
        .min_by_key(|&(_, pts, _)| pts);
    let sorted = |times: &mut Vec<i64>| times.sort_unstable();
    let without_copies = || {
        let mut head: Vec<i64> = told().map(|(_, pts, _)| pts).filter(inside).collect();
        sorted(&mut head);
        Patch {
            head,
            ..Patch::default()
        }
    };
    let Some((key, key_time, _)) = key else {
        return Some(without_copies());
    };
    let mut patch = Patch::default();
    let mut copied: Vec<(usize, i64)> = Vec::new();
    let mut rest = Vec::new();
    let mut is_over = false;
    for (index, pts, _) in told() {
        is_over |= index > key && pts >= shown.end;
        if pts < key_time {
            if inside(&pts) {
                patch.head.push(pts);
            }
            if index > key && !is_over {
                patch.skipped.push(index);
            }
        } else if inside(&pts) {
            if index >= key && !is_over {
                copied.push((index, pts));
            } else {
                rest.push(pts);
            }
        }
    }
    // what is copied has to be over before anything that is not
    let latest: Vec<i64> = copied
        .iter()
        .scan(i64::MIN, |latest, &(_, pts)| {
            *latest = pts.max(*latest);
            Some(*latest)
        })
        .collect();
    let mut earliest = rest.iter().copied().min().unwrap_or(i64::MAX);
    let mut count = copied.len();
    while count > 1 && latest.get(count - 1).is_some_and(|&latest| latest >= earliest) {
        count -= 1;
        let (_, pts) = *copied.get(count)?;
        earliest = earliest.min(pts);
    }
    rest.extend(copied.drain(count..).map(|(_, pts)| pts));
    // ffmpeg loses a key picture that follows right behind an open one, whose references it makes up
    let is_open_key = pictures.get(key).is_some_and(|picture| picture.is_open_key);
    let is_alone = patch.head.is_empty() && rest.is_empty() && position.is_first && position.is_last;
    if is_open_key && copied.len() == 1 && !is_alone {
        return Some(without_copies());
    }
    patch.copied = key..copied.last()?.0 + 1;
    patch.skipped.retain(|index| patch.copied.contains(index));
    patch.tail = rest;
    sorted(&mut patch.head);
    sorted(&mut patch.tail);
    Some(patch)
}

/// `None` when no picture is shown in this time.
pub(super) fn patch(pictures: &Pictures, shown: &Range<i64>, position: Position) -> Option<Patch> {
    let list: Vec<_> = (0..)
        .zip(&pictures.list)
        .map(|(index, picture)| Candidate {
            pts: pictures.shown_with(index).0,
            entry: picture.entry,
            is_open_key: picture.is_open_key,
        })
        .collect();
    divide(&list, shown, position)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two groups in the order of decoding, whose second one starts with `entry`.
    fn groups(entry: Entry, is_open_key: bool) -> Vec<Candidate> {
        let times = [0, 4, 2, 1, 3, 8, 6, 5, 7, 9, 13, 11, 10, 12, 15, 14];
        let entry_at = |time| match time {
            0 => Entry::Anywhere,
            9 => entry,
            _ => Entry::No,
        };
        times
            .iter()
            .map(|&time| Candidate {
                pts: Some(time),
                entry: entry_at(time),
                is_open_key: is_open_key && time == 9,
            })
            .collect()
    }

    const ONLY: Position = Position {
        is_first: true,
        is_last: true,
    };
    const SECOND: Position = Position {
        is_first: false,
        is_last: true,
    };

    fn patch(head: Range<i64>, copied: Range<usize>, tail: Range<i64>) -> Patch {
        Patch {
            head: head.collect(),
            copied,
            skipped: Vec::new(),
            tail: tail.collect(),
        }
    }

    #[test]
    fn only_the_ends_are_encoded() {
        let pictures = groups(Entry::Anywhere, false);
        let divided = |shown| divide(&pictures, &shown, ONLY).unwrap();
        assert_eq!(divided(0..16), patch(0..0, 0..16, 0..0));
        assert_eq!(divided(6..16), patch(6..9, 9..16, 0..0));
        assert_eq!(divided(6..14), patch(6..9, 9..14, 0..0));
        // the pictures before 13 need it
        assert_eq!(divided(9..13), patch(0..0, 9..10, 10..13));
        assert_eq!(divided(0..7), patch(0..0, 0..5, 5..7));
        assert_eq!(divided(1..4), patch(1..4, 0..0, 0..0));
        assert_eq!(divide(&pictures, &(20..30), ONLY), None);
    }

    #[test]
    fn open_groups_only_begin_a_file() {
        let pictures = groups(Entry::Beginning, false);
        assert_eq!(divide(&pictures, &(9..16), ONLY), Some(patch(0..0, 9..16, 0..0)));
        assert_eq!(divide(&pictures, &(9..16), SECOND), Some(patch(9..16, 0..0, 0..0)));
        assert_eq!(divide(&pictures, &(8..16), ONLY), Some(patch(8..16, 0..0, 0..0)));
    }

    #[test]
    fn an_open_key_picture_is_not_copied_without_a_picture_behind_it() {
        let pictures = groups(Entry::Anywhere, true);
        assert_eq!(divide(&pictures, &(6..14), ONLY), Some(patch(6..9, 9..14, 0..0)));
        assert_eq!(divide(&pictures, &(9..13), ONLY), Some(patch(9..13, 0..0, 0..0)));
        assert_eq!(divide(&pictures, &(9..10), ONLY), Some(patch(0..0, 9..10, 0..0)));
        assert_eq!(divide(&pictures, &(9..10), SECOND), Some(patch(9..10, 0..0, 0..0)));
    }
}
