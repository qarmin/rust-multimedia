//! How many frames have to be kept for the pictures behind them.

use std::collections::HashSet;

use super::{
    Found, Search, TRIED_PICTURES,
    headers::{Head, HeaderSets},
    probe::decode,
    settings::{MAX_REFERENCE_FRAMES, Settings},
};
use crate::decoders::{
    common::{
        error::Result,
        guessing::{first_passing, kept},
    },
    h264::{
        references::{Finished, Numbers, References},
        slice_header::{ListChange, Parity, SliceHeader, SliceKind},
    },
};

/// One in this many of the pictures has to be readable for settings to be believed.
const MIN_SHARE: usize = 4;

impl Search<'_> {
    /// Decodes the pictures one after the other, which tells how many of them have to be kept.
    pub(super) fn with_references(&self, candidates: &[Settings]) -> Result<Option<Found>> {
        const TRIED: usize = 3;
        let all: Vec<_> = self.pictures.iter().collect();
        let mut attempts = Vec::new();
        for allows_gaps in [false, true] {
            for settings in candidates.iter().take(TRIED) {
                let least = least_references(settings, &self.sets, self.stream_heads);
                attempts.extend((least..=MAX_REFERENCE_FRAMES).map(|reference_frames| Settings {
                    reference_frames,
                    allows_gaps,
                    ..*settings
                }));
            }
        }
        let passes = |settings: &Settings| decode(settings, &all, true).is_good();
        if let Some(found) = first_passing(&attempts, self.threads, self.cancel, passes)? {
            return Ok(Some(Found {
                settings: found,
                fits_all: true,
            }));
        }
        // where a picture is missing none passes, and more frames can still be read
        let few: Vec<_> = attempts
            .into_iter()
            .filter(|settings| settings.reference_frames.is_power_of_two())
            .collect();
        let counted = kept(&few, self.threads, self.cancel, |settings| {
            Some(decode(settings, &all, true).pictures)
        })?;
        // of those that are equally good the first
        let best = counted.into_iter().rev().max_by_key(|&(_, count)| count);
        let is_believable = |settings: &Settings| {
            let readable = all
                .iter()
                .filter(|picture| decode(settings, &[picture], false).is_good());
            readable.count() * MIN_SHARE >= all.len()
        };
        let best = best.map(|(settings, _)| settings).filter(is_believable);
        let Some(settings) = best else {
            return Ok(None);
        };
        Ok(Some(Found {
            settings: self.with_references_of_whole_groups(settings)?,
            fits_all: false,
        }))
    }

    /// More frames than the encoder kept change what pictures predicted from two sides refer to, without any error. Groups in
    /// which nothing is missing tell how many are enough.
    fn with_references_of_whole_groups(&self, settings: Settings) -> Result<Settings> {
        const GROUPS: usize = 4;
        const TRIED_GROUPS: usize = 12;
        /// So many do not have to be shown to be needed.
        const USUAL: u32 = 4;
        /// Shorter ones may not need all the frames.
        const LEAST_PICTURES: usize = 12;
        let least = least_references(&settings, &self.sets, self.stream_heads);
        let attempts: Vec<_> = (least..=MAX_REFERENCE_FRAMES)
            .map(|reference_frames| Settings {
                reference_frames,
                ..settings
            })
            .collect();
        let groups = self.stream.chunk_by(|_, picture| !picture.is_start);
        let groups = groups.filter(|group| group[0].is_start && group.len() >= LEAST_PICTURES);
        let mut enough = Vec::new();
        for group in groups.take(TRIED_GROUPS) {
            let pictures: Vec<_> = group.iter().take(TRIED_PICTURES).collect();
            let passes = |settings: &Settings| decode(settings, &pictures, true).is_good();
            enough.extend(first_passing(&attempts, self.threads, self.cancel, passes)?);
            if enough.len() == GROUPS {
                break;
            }
        }
        let most = enough.iter().map(|settings| settings.reference_frames).max();
        let of_most_encoders = settings.reference_frames.min(USUAL);
        Ok(Settings {
            reference_frames: most.map_or(settings.reference_frames, |most| most.max(of_most_encoders)),
            ..settings
        })
    }
}

/// Frames in the lists of a picture. One may be in a list more than once, with other weights.
fn different_frames(header: &SliceHeader, settings: &Settings) -> [u32; 2] {
    if header.field.is_some() {
        return [0; 2];
    }
    let cycle = 1_i64 << settings.header.frame_num_bits;
    let of_list = |count: u32, changes: &[ListChange]| {
        let mut number = i64::from(header.frame_num);
        let mut named = HashSet::new();
        let repeated = changes.iter().filter(|change| match change {
            ListChange::Short(difference) => {
                number = (number + i64::from(*difference)).rem_euclid(cycle);
                !named.insert((true, number))
            }
            ListChange::Long(index) => !named.insert((false, i64::from(*index))),
        });
        count.saturating_sub(repeated.count() as u32)
    };
    let [forward, backward] = &header.changes;
    [
        of_list(header.references[0], forward),
        of_list(header.references[1], backward),
    ]
}

/// The fewest frames to keep with which the pictures that headers name as no longer needed are there.
fn least_references(settings: &Settings, sets: &HeaderSets, heads: &[Head]) -> u32 {
    let set = sets.of(&settings.header);
    let headers: Vec<_> = heads
        .iter()
        .filter_map(|head| head.parse(&set))
        .map(|(header, _)| header)
        .collect();
    let headers = of_whole_parts(headers, 1 << settings.header.frame_num_bits);
    let contradictions = |capacity: u32| {
        let mut references = References::default();
        references.set_capacity(capacity);
        let mut last: Option<&SliceHeader> = None;
        for header in headers.iter().filter(|header| header.is_reference) {
            let is_second_field = last.is_some_and(|last| {
                last.frame_num == header.frame_num
                    && last.field.is_some()
                    && last.field.map(Parity::opposite) == header.field
            });
            let finished = Finished {
                numbers: Numbers {
                    current: header.frame_num,
                    cycle: 1 << settings.header.frame_num_bits,
                },
                field: header.field,
                orders: [0; 2],
                is_second_field,
                is_absent: false,
            };
            references.finish((), &finished, &header.markings);
            last = (!is_second_field).then_some(header);
        }
        references.contradictions()
    };
    // pictures predicted from two sides need one on each
    let sides = if heads.iter().any(|head| head.kind() == Some(SliceKind::B)) {
        2
    } else {
        1
    };
    let of_headers = headers.iter().flat_map(|header| different_frames(header, settings));
    let named = (settings.header.references.into_iter().chain(of_headers).max())
        .unwrap_or(1)
        .clamp(sides, MAX_REFERENCE_FRAMES);
    let least = (1..=MAX_REFERENCE_FRAMES).min_by_key(|&capacity| contradictions(capacity));
    least.map_or(named, |least| least.max(named))
}

/// Those from each restart up to the first missing picture, behind which the frames that are kept are others.
fn of_whole_parts(headers: Vec<SliceHeader>, cycle: u32) -> Vec<SliceHeader> {
    let mut before: Option<(u32, bool)> = None;
    let mut is_whole = true;
    let is_in_whole_part = |header: &SliceHeader| {
        let follows = before.is_none_or(|(number, is_reference)| {
            header.frame_num == number || is_reference && header.frame_num == (number + 1) % cycle
        });
        is_whole = header.restart.is_some() || is_whole && follows;
        before = Some((header.frame_num, header.is_reference));
        is_whole
    };
    headers.into_iter().filter(is_in_whole_part).collect()
}

#[cfg(all(feature = "mp4", feature = "containers"))]
#[cfg(test)]
mod tests {
    use std::{fs, ops::Range, path::Path};

    use crate::{
        containers,
        decoders::{
            common::limits::Cancel,
            h264::{bits::unescape, guess::guess, parameters::sequence::Sequence},
        },
        limits::Limits,
    };

    fn frames_kept(name: &str, lost: &Range<usize>) -> [u32; 2] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/corpus/h264")
            .join(name);
        let file = fs::read(path).unwrap();
        let mut demuxer = containers::open(&file, Limits::default(), &Cancel::default()).unwrap();
        let config = demuxer.info().tracks[0].codec_config.clone();
        let packets: Vec<_> = std::iter::from_fn(|| demuxer.next_packet().unwrap()).collect();
        let left = packets.iter().enumerate().filter(|&(place, _)| !lost.contains(&place));
        let data: Vec<u8> = left.flat_map(|(_, packet)| packet.data.iter().copied()).collect();
        let sets = guess(&data, 1, &Cancel::default()).unwrap().unwrap();
        // behind the fields of the container
        let written = &config[8..];
        [written, &sets[0]].map(|set| Sequence::parse(&unescape(&set[1..])).unwrap().reference_frames)
    }

    /// With more of them the pictures decode without errors, but what is predicted from two sides changes.
    #[test]
    fn lost_pictures_do_not_lead_to_more_frames() {
        let samples = [
            ("many_references.mp4", 33..36),
            ("weighted_fade.mp4", 2..5),
            ("high_8x8dct_cabac.mp4", 3..7),
        ];
        for (name, lost) in samples {
            let [written, found] = frames_kept(name, &lost);
            assert_eq!(written, found, "{name}");
        }
    }
}
