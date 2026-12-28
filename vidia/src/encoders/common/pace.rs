//! How many pictures make a group, by how much they differ from each other.
//!
//! Where little happens, long groups save the most, as fewer pictures have to be coded well. Where much happens, a picture far away predicts
//! little, and short groups are smaller.

use crate::encoders::common::{cuts::Change, group::LONGEST_GROUP};

/// Pictures of the shortest group that is chosen.
pub const SHORT_GROUP: usize = 4;
/// Pictures of a group when nothing tells of another length.
pub const USUAL_GROUP: usize = 8;

/// Mean differences of shrunk samples to the picture before. Between them, groups of 8 and of other lengths have about the same size.
const CALM_BELOW: f32 = 2.0;
const BUSY_ABOVE: f32 = 2.5;
/// Of what the pictures cost alone. A larger share is a fade or a flat picture, whatever the difference is.
const CALM_SHARE: f32 = 0.3;
const FADE_SHARE: f32 = 0.5;
/// Differences that count for nothing in pictures without any content.
const NO_DIFFERENCE: f32 = 0.05;

/// Mean differences of some pictures.
#[derive(Clone, Copy)]
struct Motion {
    moved: f32,
    alone: f32,
}

impl Motion {
    /// `None` without a picture that follows another one.
    fn of(changes: impl Iterator<Item = Change>) -> Option<Self> {
        let (mut moved, mut alone, mut count) = (0.0, 0.0, 0.0);
        for change in changes {
            if let Change::Within(difference) = change {
                moved += difference.moved;
                alone += difference.alone;
                count += 1.0;
            }
        }
        (count > 0.0).then(|| Self {
            moved: moved / count,
            alone: alone / count,
        })
    }

    fn is_calm(self) -> bool {
        self.moved < CALM_BELOW && self.moved <= CALM_SHARE * self.alone + NO_DIFFERENCE
    }

    fn is_busy(self) -> bool {
        self.moved > BUSY_ABOVE && self.moved < FADE_SHARE * self.alone
    }
}

/// The pictures of a group that is not complete yet.
#[derive(Debug, Default)]
pub struct Pace {
    changes: Vec<Change>,
}

impl Pace {
    pub fn add(&mut self, change: Change) {
        self.changes.push(change);
    }

    /// Begins the next group.
    pub fn clear(&mut self) {
        self.changes.clear();
    }

    /// Whether the group is better off without the pictures that come, as far as they are known.
    pub fn is_complete(&self, coming: impl Iterator<Item = Change> + Clone) -> bool {
        let coming = coming.take_while(|&change| change != Change::Cut);
        let around = || Motion::of(self.changes.iter().copied().chain(coming.clone()));
        match self.changes.len() {
            SHORT_GROUP => around().is_some_and(Motion::is_busy),
            USUAL_GROUP => !around().is_some_and(Motion::is_calm),
            length if length < LONGEST_GROUP => {
                length > USUAL_GROUP && Motion::of(coming.clone()).is_some_and(|motion| !motion.is_calm())
            }
            _ => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoders::common::cuts::Difference;

    const AROUND: usize = 4;

    /// Lengths of the groups that pictures with these differences to the ones before get.
    fn lengths(pictures: &[(f32, f32)]) -> Vec<usize> {
        let changes: Vec<_> = pictures
            .iter()
            .map(|&(moved, alone)| Change::Within(Difference { moved, alone }))
            .collect();
        let mut pace = Pace::default();
        let mut lengths = vec![0];
        for (index, &change) in changes.iter().enumerate() {
            pace.add(change);
            *lengths.last_mut().unwrap() += 1;
            if pace.is_complete(changes[index + 1..].iter().copied().take(AROUND)) {
                pace.clear();
                lengths.push(0);
            }
        }
        lengths
    }

    #[test]
    fn groups_follow_the_motion() {
        assert_eq!(lengths(&[(0.4, 20.0); 40]), [16, 16, 8]);
        assert_eq!(lengths(&[(0.0, 0.0); 32]), [16, 16, 0]);
        assert_eq!(lengths(&[(2.2, 20.0); 20]), [8, 8, 4]);
        assert_eq!(lengths(&[(6.0, 20.0); 10]), [4, 4, 2]);
        // a fade
        assert_eq!(lengths(&[(3.0, 4.0); 16]), [8, 8, 0]);
    }

    #[test]
    fn a_long_group_ends_where_the_motion_begins() {
        let pictures = [[(0.4, 20.0); 12], [(9.0, 20.0); 12]].concat();
        let lengths = lengths(&pictures);
        assert!((9..=12).contains(&lengths[0]), "{lengths:?}");
        assert_eq!(lengths[1..].iter().sum::<usize>(), pictures.len() - lengths[0]);
    }
}
