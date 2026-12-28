use alloc::vec::Vec;

use super::{Analysis, Loudness, loudness};

/// Several files that are heard one after another, so that they get the same change of volume.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Album {
    /// Of all files as if they were one sound.
    pub loudness: Loudness,
    pub sample_peak: f32,
    pub true_peak: f32,
}

impl Album {
    /// The order of the files does not matter.
    pub fn new<'a>(files: impl IntoIterator<Item = &'a Analysis>) -> Self {
        let mut album = Self::default();
        let mut powers = Vec::new();
        let mut max_momentary: Option<f32> = None;
        for file in files {
            powers.push(&file.powers);
            album.sample_peak = album.sample_peak.max(file.sample_peak);
            album.true_peak = album.true_peak.max(file.true_peak);
            if let Some(loudest) = file.loudness.max_momentary {
                max_momentary = Some(max_momentary.map_or(loudest, |max| max.max(loudest)));
            }
        }
        album.loudness = Loudness {
            max_momentary,
            ..loudness::of_all(&powers)
        };
        album
    }
}
