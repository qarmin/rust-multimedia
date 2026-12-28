//! Damaged frames that follow each other in a file of nothing but frames.

use super::{Change, ChangeKind, DamagedSound};
use crate::media::Track;

#[derive(Default)]
pub(super) struct Run {
    /// Place in the old file.
    offset: Option<u64>,
    /// In ticks.
    pub(super) time: i64,
    pub(super) duration: i64,
    /// What is left of the frames, for those who want to keep it.
    pub(super) data: Vec<u8>,
}

impl Run {
    pub(super) fn add(&mut self, offset: u64, time: i64, duration: i64, data: &[u8]) {
        if self.offset.is_none() {
            (self.offset, self.time) = (Some(offset), time);
        }
        self.duration = self.duration.saturating_add(duration);
        self.data.extend_from_slice(data);
    }

    /// Place in the old file, or another one when nothing was added.
    #[cfg(feature = "tta")]
    pub(super) fn offset_or(&self, other: u64) -> u64 {
        self.offset.unwrap_or(other)
    }

    pub(super) const fn is_empty(&self) -> bool {
        self.offset.is_none()
    }

    /// What becomes of the frames. `silence_left` is in ticks.
    pub(super) fn fate(&self, wanted: DamagedSound, silence_left: i64) -> ChangeKind {
        match wanted {
            DamagedSound::Remove => ChangeKind::Removed,
            _ if self.duration > silence_left => ChangeKind::Removed,
            DamagedSound::Silence => ChangeKind::Silenced,
            DamagedSound::Keep => ChangeKind::Kept,
        }
    }

    pub(super) fn change(&self, kind: ChangeKind, track: &Track) -> Change {
        let (base, rate) = (track.time_base, track.sample_rate);
        Change {
            time: Some(base.to_time(self.time, rate)),
            duration: Some(base.to_time(self.duration, rate)),
            ..Change::new(kind, self.offset)
        }
    }
}
