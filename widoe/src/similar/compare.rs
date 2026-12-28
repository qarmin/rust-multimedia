use std::time::Duration;

use super::signature::{Scene, Signature};
use crate::seconds::as_duration;

/// Share of windows that have to tell something before two videos can be called the same.
const MIN_USABLE_WINDOWS: f32 = 0.5;
/// Most seconds by which the same scene may be shifted between a clip and its source.
const CLIP_TIME_TOLERANCE: f32 = 1.0;
/// Two pictures of a clip further apart than this are different scenes.
const SCENE_CHANGE: f32 = 0.25;

#[derive(Debug, Clone)]
pub struct CompareOptions {
    /// Largest share of differing frequencies that still counts as the same picture; unrelated ones have about 0.5.
    pub tolerance: f32,
    /// Largest difference in length of two videos with the same content, as a share of the longer one.
    pub duration_tolerance: f32,
    /// Share of windows that have to match.
    pub min_match: f32,
    /// Also recognize pictures mirrored left to right.
    pub mirrored: bool,
    /// Also look for clips of longer videos, however different the lengths are. Every signature has to be made with
    /// [`SignatureOptions::clips`](super::SignatureOptions::clips), see [`Signature::has_scenes`].
    pub clips: Option<ClipOptions>,
}

/// When a short video counts as a part of a longer one. Both are compared by single pictures, about one for each second of
/// the short one, that have to be found in the longer one at the same distances in time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipOptions {
    /// Share of the pictures of the clip that have to be found in the longer video, from 0 to 1. What was added to the clip
    /// (a title, another ending) is not found, so a clip of which a third is new passes with 0.6 and not with 0.8.
    pub min_match: f32,
    /// Like [`CompareOptions::tolerance`], for one of these pictures. Without neighbours in time they are mistaken more
    /// easily than a window, so it should stay lower.
    pub tolerance: f32,
    /// How many clearly different pictures have to match before a clip is believed.
    pub min_different: usize,
}

impl Default for ClipOptions {
    fn default() -> Self {
        Self {
            min_match: 0.6,
            tolerance: 0.2,
            min_different: 3,
        }
    }
}

impl Default for CompareOptions {
    fn default() -> Self {
        Self {
            tolerance: 0.30,
            duration_tolerance: 0.2,
            min_match: 0.6,
            mirrored: false,
            clips: None,
        }
    }
}

/// How the second of two compared videos relates to the first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Relation {
    Same,
    /// The second one is a part of the first and starts there at this time.
    ClipOf {
        start: Duration,
    },
    /// The first one is a part of the second and starts there at this time.
    Contains {
        start: Duration,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Match {
    /// 1 for the same pictures, about 0.5 for unrelated ones.
    pub similarity: f32,
    pub relation: Relation,
    pub mirrored: bool,
}

impl Match {
    /// The same finding with the two videos exchanged.
    #[must_use]
    pub const fn reversed(self) -> Self {
        Self {
            relation: match self.relation {
                Relation::Same => Relation::Same,
                Relation::ClipOf { start } => Relation::Contains { start },
                Relation::Contains { start } => Relation::ClipOf { start },
            },
            ..self
        }
    }
}

/// Compares two videos, `None` when they are not similar. Without scenes in both signatures no clip is found, which
/// [`find_similar`](super::find_similar) reports as an error instead.
pub fn compare(a: &Signature, b: &Signature, options: &CompareOptions) -> Option<Match> {
    let same = |mirrored| {
        let similarity = compare_windows(a, b, mirrored, options)?;
        Some(Match {
            similarity,
            relation: Relation::Same,
            mirrored,
        })
    };
    let clip = |mirrored| {
        let options = options.clips.as_ref()?;
        let is_first_longer = a.duration >= b.duration;
        let (long, short) = if is_first_longer { (a, b) } else { (b, a) };
        let (similarity, start) = find_clip(long, short, mirrored, options)?;
        let start = as_duration(start);
        Some(Match {
            similarity,
            relation: if is_first_longer {
                Relation::ClipOf { start }
            } else {
                Relation::Contains { start }
            },
            mirrored,
        })
    };
    same(false)
        .or_else(|| options.mirrored.then(|| same(true)).flatten())
        .or_else(|| clip(false))
        .or_else(|| options.mirrored.then(|| clip(true)).flatten())
}

pub(super) fn is_duration_close(a: Duration, b: Duration, options: &CompareOptions) -> bool {
    a.abs_diff(b).as_secs_f64() <= a.max(b).as_secs_f64() * f64::from(options.duration_tolerance)
}

fn compare_windows(a: &Signature, b: &Signature, mirrored: bool, options: &CompareOptions) -> Option<f32> {
    let count = a.windows.len();
    if count == 0 || count != b.windows.len() || !is_duration_close(a.duration, b.duration, options) {
        return None;
    }
    let pairs = a.windows.iter().zip(&b.windows);
    let mut usable = 0.0;
    let mut matching = 0.0;
    let mut similarity = 0.0;
    for distance in pairs.filter_map(|(a, b)| a.window_distance(b, mirrored)) {
        usable += 1.0;
        similarity += 1.0 - distance;
        if distance <= options.tolerance {
            matching += 1.0;
        }
    }
    let is_same = usable >= count as f32 * MIN_USABLE_WINDOWS && matching >= usable * options.min_match;
    is_same.then(|| similarity / usable)
}

/// Looks for the shift in time at which most pictures of the clip agree with the longer video. Returns how similar the
/// matching pictures are and where the clip starts.
fn find_clip(long: &Signature, short: &Signature, mirrored: bool, options: &ClipOptions) -> Option<(f32, f64)> {
    let (in_long_video, in_clip) = (long.scenes.as_deref()?, short.scenes.as_deref()?);
    let mut votes = Vec::new();
    for (place, in_short) in in_clip.iter().enumerate() {
        for (long_place, in_long) in in_long_video.iter().enumerate() {
            let distance = in_long.bits.picture_distance(&in_short.bits, mirrored);
            if let Some(distance) = distance.filter(|&distance| distance <= options.tolerance) {
                votes.push(Vote {
                    shift: in_long.seconds - in_short.seconds,
                    place,
                    long_place,
                    distance,
                });
            }
        }
    }
    votes.sort_unstable_by(|a, b| a.shift.total_cmp(&b.shift));

    let mut best: Option<(f32, f64)> = None;
    let mut first = 0;
    for last in 0..votes.len() {
        let end = votes.get(last)?.shift;
        while votes
            .get(first)
            .is_some_and(|vote| vote.shift < end - CLIP_TIME_TOLERANCE)
        {
            first += 1;
        }
        let is_last_at_shift = votes.get(last + 1).is_none_or(|vote| vote.shift > end);
        let group = votes.get(first..=last).unwrap_or_default();
        if !is_last_at_shift || group.len() < options.min_different {
            continue;
        }
        if let Some(similarity) = judge(group, long, short, options)
            && best.is_none_or(|(known, _)| similarity > known)
        {
            let shift = group.iter().map(|vote| f64::from(vote.shift)).sum::<f64>() / group.len() as f64;
            best = Some((similarity, shift.max(0.0)));
        }
    }
    best
}

/// A picture of the clip that looks like one of the longer video.
struct Vote {
    shift: f32,
    place: usize,
    long_place: usize,
    distance: f32,
}

fn judge(group: &[Vote], long: &Signature, short: &Signature, options: &ClipOptions) -> Option<f32> {
    let (in_long_video, in_clip) = (long.scenes.as_deref()?, short.scenes.as_deref()?);
    let shift = group.iter().map(|vote| vote.shift).sum::<f32>() / group.len() as f32;
    let share = |mut places: Vec<usize>, total: usize| {
        places.sort_unstable();
        places.dedup();
        places.len() as f32 / total.max(1) as f32
    };
    let end = shift + short.duration.as_secs_f32();
    let in_range = in_long_video
        .iter()
        .filter(|scene| (shift..end).contains(&scene.seconds))
        .count();
    let of_short = share(group.iter().map(|vote| vote.place).collect(), in_clip.len());
    // The side with fewer pictures for each second is the one that can match completely.
    let of_long = share(group.iter().map(|vote| vote.long_place).collect(), in_range);
    if of_short.max(of_long.min(1.0)) < options.min_match {
        return None;
    }
    let scenes = group.iter().filter_map(|vote| in_clip.get(vote.place));
    if different_scenes(scenes, options.min_different) < options.min_different {
        return None;
    }
    let distance = group.iter().map(|vote| vote.distance).sum::<f32>() / group.len() as f32;
    Some(1.0 - distance)
}

fn different_scenes<'a>(scenes: impl Iterator<Item = &'a Scene>, enough: usize) -> usize {
    let mut kept: Vec<&Scene> = Vec::with_capacity(enough);
    for scene in scenes {
        let is_new = |known: &&Scene| {
            let distance = known.bits.picture_distance(&scene.bits, false);
            distance.is_none_or(|distance| distance > SCENE_CHANGE)
        };
        if kept.len() < enough && kept.iter().all(is_new) {
            kept.push(scene);
        }
    }
    kept.len()
}
