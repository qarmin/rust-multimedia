use alloc::{borrow::ToOwned, string::String, vec::Vec};
use core::{fmt, time::Duration};

use crate::error::{Error, ErrorKind, write_place};

const DEFAULT_MAX_PROBLEMS: usize = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum ProblemKind {
    /// The container is damaged.
    Structure,
    /// The container describes data that is not there.
    MissingData,
    /// Coded sound that breaks the rules of its codec.
    Sound,
    /// A damaged tag; the sound itself is not affected.
    Tag,
    /// The file does not tell how long it is, or tells a wrong length, because its recording was never finished. No sound is missing for that,
    /// but players show a wrong length and cannot seek; [`repair`](mod@crate::repair) writes a file with the right one.
    Length,
}

impl fmt::Display for ProblemKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Structure => "structure",
            Self::MissingData => "missing data",
            Self::Sound => "sound",
            Self::Tag => "tag",
            Self::Length => "length",
        })
    }
}

/// Damage that was found and passed over.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Problem {
    pub kind: ProblemKind,
    pub message: String,
    /// Byte of the source.
    pub offset: Option<u64>,
    /// Time from the start of the sound.
    pub time: Option<Duration>,
    pub track: Option<u32>,
}

impl Problem {
    pub fn new(kind: ProblemKind, error: &Error) -> Self {
        Self {
            kind,
            message: error.message().to_owned(),
            offset: error.offset(),
            time: error.time(),
            track: None,
        }
    }

    /// Damage of the container: missing data when the error is a premature end.
    pub fn of_container(error: &Error) -> Self {
        let kind = if error.kind() == ErrorKind::Truncated {
            ProblemKind::MissingData
        } else {
            ProblemKind::Structure
        };
        Self::new(kind, error)
    }

    /// Nothing is missing but what the program would have written at the end of the recording.
    pub(crate) fn unfinished() -> Self {
        const MESSAGE: &str = "the recording was never finished: the file does not tell its length, players show a wrong length and cannot seek";
        Self::new(ProblemKind::Length, &Error::new(ErrorKind::Damaged, MESSAGE))
    }

    #[must_use]
    pub const fn in_track(mut self, track: u32) -> Self {
        self.track = Some(track);
        self
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind, self.message)?;
        write_place(f, self.offset, self.time)
    }
}

/// Keeps the first problems and counts all of them, because damage can cause millions.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Problems {
    list: Vec<Problem>,
    count: u64,
    tag_count: u64,
    max_listed: usize,
}

impl Default for Problems {
    fn default() -> Self {
        Self::with_max_listed(DEFAULT_MAX_PROBLEMS)
    }
}

impl Problems {
    pub const fn with_max_listed(max_listed: usize) -> Self {
        Self {
            list: Vec::new(),
            count: 0,
            tag_count: 0,
            max_listed,
        }
    }

    pub fn push(&mut self, problem: Problem) {
        self.count += 1;
        self.tag_count += u64::from(problem.kind == ProblemKind::Tag);
        if self.list.len() < self.max_listed {
            self.list.push(problem);
        }
    }

    /// For what must not be missing from the list.
    #[cfg(feature = "check")]
    pub(crate) fn push_first(&mut self, problem: Problem) {
        let mut later = core::mem::replace(self, Self::with_max_listed(self.max_listed));
        self.push(problem);
        self.append(&mut later);
    }

    /// Whether a problem of this kind is listed.
    pub(crate) fn lists(&self, kind: ProblemKind) -> bool {
        self.list.iter().any(|problem| problem.kind == kind)
    }

    /// Moves the problems of `other` behind the own ones.
    pub fn append(&mut self, other: &mut Self) {
        self.count += core::mem::take(&mut other.count);
        self.tag_count += core::mem::take(&mut other.tag_count);
        let room = self.max_listed.saturating_sub(self.list.len());
        self.list.extend(other.list.drain(..).take(room));
    }

    /// Replaces the places of all listed problems.
    #[cfg(any(feature = "mpegts", feature = "wav"))]
    pub(crate) fn move_places(&mut self, place: impl Fn(u64) -> u64) {
        for problem in &mut self.list {
            problem.offset = problem.offset.map(&place);
        }
    }

    /// The first problems, in the order in which they were found.
    pub fn listed(&self) -> &[Problem] {
        &self.list
    }

    /// All problems, listed or not.
    pub const fn count(&self) -> u64 {
        self.count
    }

    /// Whether a tag is damaged.
    #[cfg(all(feature = "check", feature = "tags"))]
    pub(crate) const fn has_damaged_tag(&self) -> bool {
        self.tag_count > 0
    }

    /// Whether anything but tags is damaged.
    pub const fn has_damage(&self) -> bool {
        self.count > self.tag_count
    }

    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_what_it_does_not_list() {
        let problem = Problem::of_container(&Error::truncated("data ends early", 7)).in_track(1);
        assert_eq!(problem.kind, ProblemKind::MissingData);
        assert_eq!(problem.to_string(), "missing data: data ends early at byte 7");
        let mut problems = Problems::with_max_listed(3);
        problems.push(problem.clone());
        let mut more = Problems::default();
        (0..5).for_each(|_| more.push(problem.clone()));
        problems.append(&mut more);
        assert_eq!((problems.listed().len(), problems.count()), (3, 6));
        assert!(more.is_empty() && more.listed().is_empty());

        more.push(Problem::new(ProblemKind::Tag, &Error::damaged("a tag", 0)));
        assert!(!more.has_damage() && !more.is_empty());
        more.append(&mut problems);
        assert!(more.has_damage());
    }
}
