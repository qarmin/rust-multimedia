use std::{fmt, time::Duration};

use crate::error::write_place;

const MAX_LISTED: usize = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ChangeKind {
    /// Damaged or missing sound became silence of the same length.
    Silenced,
    /// Damaged or missing sound was left out, what follows comes earlier.
    Removed,
    /// Damaged sound was copied as it is.
    Kept,
    /// A single wrong bit or byte was found by a checksum, so what was there is back.
    ByteCorrected,
    /// Sizes in the headers follow what is there.
    SizesCorrected,
    /// The tables that lead to the sound were written anew.
    TablesRewritten,
    /// Checksums of the container follow what is there.
    ChecksumsCorrected,
    /// The description of the stream was written anew.
    DescriptionRewritten,
    /// Nothing told how the sound is stored, so its samples had to. It may play with a wrong speed or with the channels exchanged.
    DescriptionGuessed,
    /// Bytes that are no sound and belong to nothing were left out.
    ForeignBytesRemoved,
    /// Tags or other metadata that cannot be told from damage were left out.
    MetadataRemoved,
}

impl fmt::Display for ChangeKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Silenced => "damaged sound replaced by silence",
            Self::Removed => "damaged sound removed",
            Self::Kept => "damaged sound kept",
            Self::ByteCorrected => "wrong byte corrected",
            Self::SizesCorrected => "sizes corrected",
            Self::TablesRewritten => "tables of the sound written anew",
            Self::ChecksumsCorrected => "checksums corrected",
            Self::DescriptionRewritten => "description of the stream written anew",
            Self::DescriptionGuessed => "description of the sound guessed, its speed may be wrong",
            Self::ForeignBytesRemoved => "foreign bytes removed",
            Self::MetadataRemoved => "damaged metadata removed",
        })
    }
}

/// One thing that a repair did, with its place in the damaged file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Change {
    pub kind: ChangeKind,
    pub offset: Option<u64>,
    /// Time from the start of the sound.
    pub time: Option<Duration>,
    /// Length of the sound that is concerned.
    pub duration: Option<Duration>,
}

impl Change {
    pub(super) const fn new(kind: ChangeKind, offset: Option<u64>) -> Self {
        Self {
            kind,
            offset,
            time: None,
            duration: None,
        }
    }
}

impl fmt::Display for Change {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.kind.fmt(f)?;
        if let Some(duration) = self.duration {
            write!(f, ", {:.3} s", duration.as_secs_f64())?;
        }
        write_place(f, self.offset, self.time)
    }
}

/// Keeps the first changes and counts all of them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Changes {
    list: Vec<Change>,
    count: u64,
}

impl Changes {
    pub(super) fn push(&mut self, change: Change) {
        self.count += 1;
        if self.list.len() < MAX_LISTED {
            self.list.push(change);
        }
    }

    #[cfg(any(
        feature = "adx",
        feature = "au",
        feature = "gsm",
        feature = "dsd",
        feature = "wav",
        feature = "aiff",
        feature = "caf",
        feature = "mp4",
        feature = "matroska"
    ))]
    pub(super) fn append(&mut self, others: Self) {
        self.count += others.count;
        let room = MAX_LISTED.saturating_sub(self.list.len());
        self.list.extend(others.list.into_iter().take(room));
    }

    /// Those of one kind, of which there are `count`, listed or not.
    #[cfg(any(feature = "avi", feature = "mpegps"))]
    pub(super) fn only(mut self, kind: ChangeKind, count: u64) -> Self {
        self.list.retain(|change| change.kind == kind);
        Self { count, ..self }
    }

    /// Like [`Self::append`] for places in a part of the file.
    pub(super) fn append_moved(&mut self, others: Self, place: impl Fn(u64) -> u64) {
        self.count += others.count;
        let room = MAX_LISTED.saturating_sub(self.list.len());
        let moved = others.list.into_iter().map(|change| Change {
            offset: change.offset.map(&place),
            ..change
        });
        self.list.extend(moved.take(room));
    }

    pub fn listed(&self) -> &[Change] {
        &self.list
    }

    /// All changes, listed or not.
    pub const fn count(&self) -> u64 {
        self.count
    }
}
