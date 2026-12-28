//! The verdict about two files that have parts in common.

use alloc::vec::Vec;
use core::{ops::Range, time::Duration};

use super::{Fingerprint, Match, classifiers::SILENT_WORD};

/// What the sound of two files has to do with each other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Relation {
    /// Both have the same sound from the start to the end, apart from short pieces.
    Same,
    /// The first has nearly all of the second and more.
    FirstContainsSecond,
    /// The second has nearly all of the first and more.
    SecondContainsFirst,
    /// They have only a part in common, such as a jingle, or one song of several.
    Overlap,
    Different,
}

/// How much two files have to share. A [`Relation`] can only be as good as the parts that [`compare`](super::compare) found, so its limits count as well.
#[derive(Debug, Clone, PartialEq)]
pub struct RelationLimits {
    /// Of both files, from 0 to 1, to be the same sound.
    pub same: f32,
    /// Of the shorter file, to be contained in the other one.
    pub contained: f32,
    /// Of the shorter file, to overlap. With 0 every common part is enough.
    pub overlap: f32,
}

impl Default for RelationLimits {
    fn default() -> Self {
        Self {
            same: 0.8,
            contained: 0.8,
            overlap: 0.0,
        }
    }
}

/// How much of two files is in the other one. Silence does not count, neither in the common parts nor in the files.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Shared {
    /// Share of the first file, from 0 to 1.
    pub first: f32,
    pub second: f32,
    /// Length of the common sound, places that several parts share counted once.
    pub duration: Duration,
}

impl Shared {
    /// From the parts that [`compare`](super::compare) or an [`Index`](super::Index) found in these two.
    pub fn new(first: &Fingerprint, second: &Fingerprint, matches: &[Match]) -> Self {
        let (first_words, first_share) = share(first, matches.iter().map(|found| &found.first));
        let (second_words, second_share) = share(second, matches.iter().map(|found| &found.second));
        Self {
            first: first_share,
            second: second_share,
            duration: Fingerprint::time_of(first_words.min(second_words)),
        }
    }

    pub fn relation(&self, limits: &RelationLimits) -> Relation {
        let (least, most) = (self.first.min(self.second), self.first.max(self.second));
        if self.duration.is_zero() {
            Relation::Different
        } else if least >= limits.same {
            Relation::Same
        } else if most >= limits.contained {
            if self.first > self.second {
                Relation::SecondContainsFirst
            } else {
                Relation::FirstContainsSecond
            }
        } else if most >= limits.overlap {
            Relation::Overlap
        } else {
            Relation::Different
        }
    }
}

/// Words with sound in some places of a fingerprint, and their share of all of them.
fn share<'a>(fingerprint: &Fingerprint, places: impl Iterator<Item = &'a Range<Duration>>) -> (usize, f32) {
    let audible = |words: &[u32]| words.iter().filter(|&&word| word != SILENT_WORD).count();
    let word_at = |time: Duration| (time.as_nanos() / Fingerprint::STEP.as_nanos()) as usize;
    let mut places: Vec<_> = places.map(|place| word_at(place.start)..word_at(place.end)).collect();
    places.sort_unstable_by_key(|place| place.start);
    let (mut covered, mut end) = (0, 0);
    for place in places {
        let new = place.start.max(end)..place.end;
        covered += fingerprint.words.get(new).map_or(0, audible);
        end = end.max(place.end);
    }
    let all = audible(&fingerprint.words);
    (covered, covered as f32 / all.max(1) as f32)
}
