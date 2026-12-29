//! Findings in the packets of the sound tracks.

use super::{CheckOptions, Depth, Findings, Place, ProblemKind};
use crate::{
    codecs::sound::SoundChecker,
    error::Result,
    media::{Packet, Track},
};

struct Sound {
    track: u32,
    checker: SoundChecker,
    packets: u64,
    findings: Findings,
}

impl Sound {
    /// When most packets look wrong, the container describes the sound wrongly or stores it in an unusual way.
    fn is_understood(&self) -> bool {
        self.checker.has_checked() && self.findings.unsupported.is_empty() && self.findings.count * 2 <= self.packets
    }
}

/// All sound tracks whose codec can be checked.
pub(crate) struct Sounds {
    sounds: Vec<Sound>,
}

impl Sounds {
    pub(crate) fn new(tracks: &[Track], options: &CheckOptions) -> Self {
        let checkable = tracks.iter().filter(|_| options.depth == Depth::Full);
        let sounds = checkable.filter_map(|track| {
            Some(Sound {
                track: track.id,
                checker: SoundChecker::new(track)?,
                packets: 0,
                findings: Findings::default(),
            })
        });
        Self {
            sounds: sounds.collect(),
        }
    }

    /// Returns the offset of a packet that turned out to be broken, this one or one before.
    pub(crate) fn check(&mut self, packet: &Packet<'_>, track: &Track, options: &CheckOptions) -> Result<Option<u64>> {
        let Some(sound) = self.sounds.iter_mut().find(|sound| sound.track == track.id) else {
            return Ok(None);
        };
        sound.packets += 1;
        if let Err(broken) = sound.checker.check(packet) {
            let place = Place::within(packet, track.time_base, ProblemKind::Sound);
            sound.findings.add(broken.error, place, options.max_problems)?;
            return Ok(Some(broken.packet));
        }
        Ok(None)
    }

    /// What was found in a track, `None` when nothing is known about it, and whether damage would have been found anywhere in it.
    pub(super) fn finish(&mut self, track: u32) -> Option<(Findings, bool)> {
        let index = self.sounds.iter().position(|sound| sound.track == track)?;
        let sound = self.sounds.swap_remove(index);
        let is_thorough = sound.checker.is_thorough();
        sound.is_understood().then_some((sound.findings, is_thorough))
    }

    #[cfg(feature = "repair")]
    pub(crate) fn is_understood(&self, track: u32) -> bool {
        self.sounds
            .iter()
            .any(|sound| sound.track == track && sound.is_understood())
    }
}
