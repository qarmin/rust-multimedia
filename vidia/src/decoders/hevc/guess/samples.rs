//! Settings that change samples but not the way they are read. With a wrong one the blocks of a key picture fit together worse, and
//! predicted pictures drift away from what was filmed until the next key picture, which stands next to the last of them.

use std::{
    collections::BTreeMap,
    ops::RangeInclusive,
    panic::{AssertUnwindSafe, catch_unwind},
};

use super::{
    settings::{MONOCHROME, Samples, Settings},
    units::Picture,
};
use crate::decoders::{
    common::{
        error::Result,
        guessing::kept,
        limits::{Cancel, Limits},
        media::Frame,
        roughness::{Component, bends, best as most_likely, distances, expected, mean, roughness, significance},
    },
    hevc::stream_decoder::StreamDecoder,
};

/// Key pictures whose blocks are looked at.
const KEY_PICTURES: usize = 6;
const MOST_GROUPS: usize = 12;
/// Samples of the pictures in which the drift is measured: of a single group, which there has to be, and of all of them. Ten
/// seconds between key pictures of 1080p, as encoders write them by default.
const GROUP_SAMPLES: u64 = 700_000_000;
const GROUPS_SAMPLES: u64 = 130_000_000;
/// With more in a group only the likely ways are tried.
const MANY_WAYS_SAMPLES: u64 = 250_000_000;
/// Standard errors by which one way has to be better than the usual one, in the drift and in the blocks of key pictures, which a
/// wrong way may smooth.
const CLEARLY: f64 = 6.0;
const CLEARLY_IN_KEYS: f64 = 7.0;
const CHROMA_OFFSETS: RangeInclusive<i32> = -12..=12;
/// What encoders write without being told anything else is as far ahead of other values as this many standard errors.
const OF_USUAL: f64 = 3.0;
const FILTER_OFFSETS: RangeInclusive<i32> = -6..=6;

/// Decodes pictures one after the other and hands them out with their places.
fn decode(settings: &Settings, pictures: &[Picture<'_>], leaves_edges: bool, mut use_frame: impl FnMut(usize, Frame)) {
    let run = || {
        let limits = Limits::default();
        let mut decoder = StreamDecoder::new(&limits);
        if leaves_edges {
            decoder.leave_edges();
        }
        for set in settings.sets() {
            if decoder.decode(&set, 0).is_err() {
                return;
            }
        }
        let mut use_frames = |decoder: &mut StreamDecoder| {
            while let Some(frame) = decoder.next_frame() {
                let place = frame.pts.and_then(|pts| usize::try_from(pts).ok());
                if let Some(place) = place {
                    use_frame(place, frame);
                }
            }
        };
        for (place, picture) in pictures.iter().enumerate() {
            decoder.set_pts(i64::try_from(place).ok());
            let result = picture.slices.iter().try_for_each(|slice| decoder.decode(slice, 0));
            decoder.finish_picture();
            use_frames(&mut decoder);
            if result.is_err() {
                break;
            }
        }
        decoder.flush();
        use_frames(&mut decoder);
    };
    // what was handed out before counts
    let _panicked = catch_unwind(AssertUnwindSafe(run));
}

pub(super) struct Chooser<'a> {
    pub(super) pictures: &'a [Picture<'a>],
    pub(super) threads: usize,
    pub(super) cancel: &'a Cancel,
}

/// How badly settings fit, each part of the pictures for itself.
#[derive(Clone, Default)]
struct Rating {
    /// Of the blocks of key pictures, when there is no group to look at.
    keys: Vec<f64>,
    /// Between the ends of groups and the key pictures behind them, for each plane.
    drift: [Vec<f64>; 3],
}

impl Rating {
    fn is_clearly_better(&self, other: &Self) -> bool {
        let [own, before] = [self, other].map(|rating| &rating.drift[0]);
        if own.is_empty() {
            gain(&self.keys, &other.keys) > CLEARLY_IN_KEYS
        } else {
            gain(own, before) > CLEARLY
        }
    }

    fn mean(&self) -> f64 {
        mean(if self.drift[0].is_empty() {
            &self.keys
        } else {
            &self.drift[0]
        })
    }
}

/// How many pictures have so many samples.
fn pictures_of(settings: &Settings, samples: u64) -> usize {
    (samples / u64::from(settings.size.0 * settings.size.1).max(1)) as usize
}

/// How many of the groups have so many pictures at most, one at least.
fn affordable(groups: &[&[Picture<'_>]], pictures: usize) -> usize {
    let mut count = 0;
    let lengths = groups.iter().map(|group| {
        count += group.len();
        count
    });
    lengths.take_while(|&count| count <= pictures).count().max(1)
}

/// By how many standard errors the first one is lower.
fn gain(own: &[f64], other: &[f64]) -> f64 {
    significance(own.iter().zip(other).map(|(own, other)| other - own))
}

/// By how many standard errors one way is better than what lies between those next to it.
fn bend(below: &[f64], of: &[f64], above: &[f64]) -> f64 {
    let between = below
        .iter()
        .zip(above)
        .map(|(below, above)| f64::midpoint(*below, *above));
    significance(between.zip(of).map(|(between, of)| between - of))
}

struct Rated {
    settings: Settings,
    rating: Rating,
}

impl Chooser<'_> {
    pub(super) fn with_samples(&self, settings: Settings) -> Result<Settings> {
        let groups = self.groups(&settings);
        let is_long = groups
            .iter()
            .any(|group| group.len() > pictures_of(&settings, MANY_WAYS_SAMPLES));
        let mut best = self.rated(settings, &groups);
        let has_groups = !groups.is_empty();
        let highest_merge = if is_long {
            settings.samples.log2_parallel_merge + 1
        } else {
            settings.blocks.tree
        };
        while self.improve(&mut best, &groups, |samples| {
            let larger = samples.log2_parallel_merge + 1..=highest_merge;
            let mut others: Vec<_> = larger
                .map(|log2_parallel_merge| Samples {
                    log2_parallel_merge,
                    ..samples
                })
                .collect();
            others.extend((!samples.has_matrices && has_groups).then_some(Samples {
                has_matrices: true,
                ..samples
            }));
            others.extend(samples.smooths_strongly.then_some(Samples {
                smooths_strongly: false,
                ..samples
            }));
            others.extend((!samples.constrains_intra).then_some(Samples {
                constrains_intra: true,
                ..samples
            }));
            others
        })? {}
        // many ways are tried from here on
        let half = groups.iter().map(|group| group.len()).sum::<usize>().div_ceil(2);
        let few = groups.get(..affordable(&groups, half)).unwrap_or_default();
        if !few.is_empty() && !is_long {
            self.choose_filter_offsets(&mut best, few)?;
        }
        let is_readable = |settings: &Settings| super::passes(settings, &self.tried());
        // without offsets of samples the header of a slice is shorter when the filter is off
        self.improve(&mut best, &groups, |samples| {
            let other = Samples {
                leaves_edges: true,
                ..samples
            };
            let is_read_alike = is_readable(&Settings {
                samples: other,
                ..settings
            });
            is_read_alike.then_some(other).into_iter().collect()
        })?;
        if settings.chroma_format != MONOCHROME && !is_long {
            if few.is_empty() {
                self.choose_chroma_offsets_of_keys(&mut best)?;
            } else {
                self.choose_chroma_offsets(&mut best, few)?;
            }
        }
        Ok(best.settings)
    }

    /// Finds out whether there are matrices when all else is known. The blocks of key pictures cannot tell: matrices make what is
    /// inside of them rougher, and the edges seem to fit better.
    pub(super) fn with_matrices(&self, settings: Settings) -> Result<Settings> {
        let groups = self.groups(&settings);
        if groups.is_empty() {
            return Ok(settings);
        }
        let mut best = self.rated(settings, &groups);
        self.improve(&mut best, &groups, |samples| {
            vec![Samples {
                has_matrices: true,
                ..samples
            }]
        })?;
        Ok(best.settings)
    }

    fn rated(&self, settings: Settings, groups: &[&[Picture<'_>]]) -> Rated {
        Rated {
            settings,
            rating: self.rating(&settings, groups),
        }
    }

    /// Takes the best of the others when it is clearly better.
    fn improve(
        &self,
        best: &mut Rated,
        groups: &[&[Picture<'_>]],
        others: impl FnOnce(Samples) -> Vec<Samples>,
    ) -> Result<bool> {
        let others: Vec<_> = others(best.settings.samples)
            .into_iter()
            .map(|samples| Settings {
                samples,
                ..best.settings
            })
            .collect();
        let rated = kept(&others, self.threads, self.cancel, |settings| {
            Some(self.rating(settings, groups))
        })?;
        let rated = rated
            .into_iter()
            .filter(|(_, rating)| rating.is_clearly_better(&best.rating));
        let found = rated.min_by(|a, b| a.1.mean().total_cmp(&b.1.mean()));
        let is_better = found.is_some();
        if let Some((settings, rating)) = found {
            *best = Rated { settings, rating };
        }
        Ok(is_better)
    }

    /// Drift with other settings of the samples.
    fn drifts<K: Copy + Send + Sync>(
        &self,
        best: &Rated,
        groups: &[&[Picture<'_>]],
        choices: &[K],
        with: impl Fn(Samples, K) -> Samples + Sync,
    ) -> Result<Vec<(K, [Vec<f64>; 3])>> {
        kept(choices, self.threads, self.cancel, |&choice| {
            let settings = Settings {
                samples: with(best.settings.samples, choice),
                ..best.settings
            };
            Some(self.rating(&settings, groups).drift)
        })
    }

    /// A stronger filter makes all pictures smoother and so more alike. The right one still stands out from those around it, where
    /// it matters at all.
    fn choose_filter_offsets(&self, best: &mut Rated, groups: &[&[Picture<'_>]]) -> Result<()> {
        type Offsets = [i32; 2];
        const COARSE: usize = 3;
        const CLEARLY_OUT: f64 = 15.0;
        const LOWEST: usize = 2;
        const MOST_ROUNDS: usize = 4;
        const NEAR: RangeInclusive<i32> = -1..=1;
        const USUAL: Offsets = [0, 0];
        let is_allowed = |offsets: &Offsets| offsets.iter().all(|offset| FILTER_OFFSETS.contains(offset));
        let around = |[beta, tc]: Offsets, places: RangeInclusive<i32>| {
            let rows = places.clone();
            rows.flat_map(move |down| places.clone().map(move |across| [beta + down, tc + across]))
        };
        let mut known: BTreeMap<Offsets, Vec<f64>> = BTreeMap::new();
        let measure = |known: &mut BTreeMap<Offsets, Vec<f64>>, offsets: Vec<Offsets>| -> Result<()> {
            let new: Vec<_> = offsets
                .into_iter()
                .filter(|offsets| is_allowed(offsets) && !known.contains_key(offsets))
                .collect();
            let drifts = self.drifts(best, groups, &new, |samples, filter_offsets| Samples {
                filter_offsets,
                ..samples
            })?;
            known.extend(drifts.into_iter().map(|(offsets, [luma, ..])| (offsets, luma)));
            Ok(())
        };
        let standing_out = |known: &BTreeMap<Offsets, Vec<f64>>, [beta, tc]: Offsets| -> Option<f64> {
            let of = known.get(&[beta, tc])?;
            let across = bend(known.get(&[beta, tc - 1])?, of, known.get(&[beta, tc + 1])?);
            Some(across + bend(known.get(&[beta - 1, tc])?, of, known.get(&[beta + 1, tc])?))
        };
        measure(
            &mut known,
            around(USUAL, -1..=1).filter(|offsets| offsets.contains(&0)).collect(),
        )?;
        if standing_out(&known, USUAL).is_none_or(|out| out > CLEARLY_OUT) {
            return Ok(());
        }
        let steps = || FILTER_OFFSETS.step_by(COARSE);
        measure(
            &mut known,
            steps().flat_map(|beta| steps().map(move |tc| [beta, tc])).collect(),
        )?;
        for _ in 0..MOST_ROUNDS {
            let mut places: Vec<_> = known.iter().map(|(&offsets, drift)| (offsets, mean(drift))).collect();
            places.sort_by(|a, b| a.1.total_cmp(&b.1));
            let lowest = places.iter().take(LOWEST);
            let before = known.len();
            measure(
                &mut known,
                lowest.flat_map(|&(offsets, _)| around(offsets, NEAR)).collect(),
            )?;
            if known.len() == before {
                break;
            }
        }
        let rated = known
            .keys()
            .filter_map(|&offsets| Some((offsets, standing_out(&known, offsets)?)));
        let found = rated.max_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((offsets, _)) = found.filter(|&(offsets, out)| offsets != USUAL && out > CLEARLY_OUT) {
            best.settings.samples.filter_offsets = offsets;
            best.rating = self.rating(&best.settings, &self.groups(&best.settings));
        }
        Ok(())
    }

    /// A wrong quantiser also changes the contrast, so not the lowest drift is the right one either. Both planes are tried at once,
    /// as neither changes the other.
    fn choose_chroma_offsets(&self, best: &mut Rated, groups: &[&[Picture<'_>]]) -> Result<()> {
        const CLEARLY_OUT: f64 = 10.0;
        /// As much as a share of what the best one stands out.
        const OF_USUAL: f64 = 0.3;
        let with = |samples, offset| Samples {
            chroma_offsets: [offset; 2],
            ..samples
        };
        let bends = |drifts: &[(i32, [Vec<f64>; 3])], plane: usize| -> Vec<(i32, f64)> {
            let bends = drifts.windows(3).filter_map(|drifts| {
                let [(_, below), (offset, of), (_, above)] = drifts else {
                    return None;
                };
                Some((*offset, bend(&below[plane], &of[plane], &above[plane])))
            });
            bends.collect()
        };
        let usual = best.settings.samples.chroma_offsets;
        let near = self.drifts(best, groups, &[usual[0] - 1, usual[0], usual[0] + 1], with)?;
        if [1, 2]
            .iter()
            .all(|&plane| bends(&near, plane).iter().all(|&(_, bend)| bend > CLEARLY_OUT))
        {
            return Ok(());
        }
        let all = self.drifts(best, groups, &CHROMA_OFFSETS.collect::<Vec<_>>(), with)?;
        for plane in 0..2 {
            let mut rated = bends(&all, plane + 1);
            let highest = rated.iter().map(|&(_, bend)| bend).fold(0.0, f64::max);
            for (offset, bend) in &mut rated {
                *bend += if *offset == usual[plane] {
                    OF_USUAL * highest
                } else {
                    0.0
                };
            }
            let drift = |wanted: i32| {
                let of = all.iter().find(|(offset, _)| *offset == wanted);
                of.map_or(&[][..], |(_, drift)| &drift[plane + 1])
            };
            let found = most_likely(rated.into_iter()).filter(|_| highest > CLEARLY_OUT);
            if let Some(offset) = found.filter(|&offset| gain(drift(offset), drift(usual[plane])) > CLEARLY) {
                best.settings.samples.chroma_offsets[plane] = offset;
            }
        }
        Ok(())
    }

    fn choose_chroma_offsets_of_keys(&self, best: &mut Rated) -> Result<()> {
        let offsets: Vec<_> = CHROMA_OFFSETS.collect();
        let rates = kept(&offsets, self.threads, self.cancel, |&offset| {
            let settings = Settings {
                samples: Samples {
                    chroma_offsets: [offset; 2],
                    ..best.settings.samples
                },
                ..best.settings
            };
            Some(self.of_keys(&settings, Component::Chroma))
        })?;
        let usual = [(best.settings.samples.chroma_offsets[0], OF_USUAL)];
        let bends = bends(&rates).into_iter();
        let rated = bends.map(|(offset, bend)| (offset, bend + expected(&usual, offset)));
        if let Some(offset) = most_likely(rated) {
            best.settings.samples.chroma_offsets = [offset; 2];
        }
        Ok(())
    }

    fn of_keys(&self, settings: &Settings, component: Component) -> Vec<f64> {
        let mut found = Vec::new();
        for key in self.keys() {
            decode(settings, std::slice::from_ref(key), true, |_, frame| {
                found.extend(roughness(&frame, component));
            });
        }
        found
    }

    fn rating(&self, settings: &Settings, groups: &[&[Picture<'_>]]) -> Rating {
        let mut rating = Rating::default();
        if groups.is_empty() {
            rating.keys = self.of_keys(settings, Component::Luma);
        }
        for group in groups {
            let last = group.len() - 1;
            let mut before: Option<Frame> = None;
            decode(settings, group, false, |place, frame| {
                if let Some(before) = before.as_ref().filter(|_| place == last) {
                    for (plane, drift) in rating.drift.iter_mut().enumerate() {
                        drift.extend(distances(before, &frame, plane));
                    }
                }
                before = Some(frame);
            });
        }
        rating
    }

    fn keys(&self) -> impl Iterator<Item = &Picture<'_>> {
        let keys = self.pictures.iter().filter(|picture| picture.header.is_random_access());
        keys.take(KEY_PICTURES)
    }

    /// The first pictures that all settings were tried with.
    fn tried(&self) -> Vec<&Picture<'_>> {
        self.pictures.iter().take(super::LAST_ROUND + 1).collect()
    }

    /// Pictures from one key picture to the next one, with both.
    fn groups(&self, settings: &Settings) -> Vec<&[Picture<'_>]> {
        let pictures = |samples| pictures_of(settings, samples);
        let keys = self.pictures.iter().enumerate();
        let keys = keys.filter(|(_, picture)| picture.header.is_random_access());
        let keys: Vec<_> = keys.map(|(place, _)| place).collect();
        let groups = keys
            .windows(2)
            .filter_map(|places| self.pictures.get(places[0]..=places[1]));
        // key pictures alone do not drift
        let mut groups: Vec<_> = groups.filter(|group| group.len() > 2).take(MOST_GROUPS).collect();
        groups.truncate(affordable(&groups, pictures(GROUPS_SAMPLES)));
        groups.retain(|group| group.len() <= pictures(GROUP_SAMPLES));
        groups
    }
}
