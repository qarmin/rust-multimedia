//! Decides about every packet of a file before anything is written.

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    sync::Arc,
};

use super::{
    Precision,
    pictures::{Pictures, Start, Stretch},
    survey::{Content, Survey, Times},
};
#[cfg(feature = "convert")]
use crate::containers::convert::Shown;
use crate::{
    containers::rewrite::{Abilities, Changes, Choice, Kept, Part},
    error::{Error, Result},
    media::{Packet, TimeBase, Track, TrackKind},
};

/// Packets that move by the same time.
#[derive(Debug, Clone)]
struct Run {
    /// Numbers in the track.
    packets: Range<usize>,
    earlier: i64,
    within: Option<(i64, i64)>,
    /// Another run of the track comes before it.
    is_spliced: bool,
}

/// What stays of a track.
#[derive(Debug, Clone, Default)]
struct TrackPlan {
    id: u32,
    runs: Vec<Run>,
    skipped: BTreeSet<usize>,
    pictures: Option<Arc<Pictures>>,
    /// Likely times of packets at the start of a run that the old file does not tell.
    guessed: BTreeMap<usize, i64>,
    /// Likely ends of the packets of sound that begin a run. A block of Vorbis does not tell its share of what overlaps with the one before.
    guessed_ends: BTreeMap<usize, i64>,
}

#[derive(Debug, Clone)]
pub(crate) struct Plan {
    pub(crate) changes: Changes,
    tracks: Vec<TrackPlan>,
    /// Bytes of all packets that stay.
    pub(crate) bytes: u64,
    pub(crate) packets: u64,
}

/// What shall be in the new file, or in the part of it that comes from this one.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Wanted<'w> {
    pub(crate) parts: &'w [Range<f64>],
    pub(crate) precision: Precision,
    /// Something else comes before it, so nothing can be hidden in front of its beginning.
    pub(crate) is_continued: bool,
    /// The first picture is already there, at the end of what comes before.
    pub(crate) begins_twice: bool,
    /// What follows begins with the last picture shown, which is kept here and left out there.
    pub(crate) ends_twice: bool,
}

impl TrackPlan {
    fn run_of(&self, packet: usize) -> Option<&Run> {
        let at = self.runs.partition_point(|run| run.packets.end <= packet);
        self.runs.get(at).filter(|run| run.packets.contains(&packet))
    }

    /// Packets up to the last one that stays.
    fn end(&self) -> usize {
        self.runs.last().map_or(0, |run| run.packets.end)
    }

    /// The last packet so far is shown up to this time of the new file, over what is cut out behind its part.
    fn lengthen_last(&mut self, end: i64) {
        let Some(run) = self.runs.last_mut() else { return };
        let Some((start, _)) = run.within else { return };
        let last = run.packets.end.saturating_sub(1);
        let longer = Run {
            packets: last..run.packets.end,
            within: Some((start, end)),
            ..run.clone()
        };
        if run.packets.start == last {
            *run = longer;
        } else {
            run.packets.end = last;
            self.runs.push(longer);
        }
    }

    fn choose(&self, number: usize, packet: &Packet<'_>) -> Choice {
        let Some(run) = self.run_of(number).filter(|_| !self.skipped.contains(&number)) else {
            return Choice::Leave;
        };
        // some players would begin with the last key picture before the first one shown, even if that is only the
        // beginning of a slow refresh
        let is_hidden = self.pictures.is_some() && packet.pts.is_some_and(|pts| pts <= run.earlier);
        let mut kept = Kept {
            key: packet.key && !is_hidden,
            earlier: run.earlier,
            within: run.within,
            is_spliced: number == run.packets.start && number > 0,
            guessed: self.guessed.get(&number).copied(),
            guessed_end: self.guessed_ends.get(&number).copied(),
            ..Kept::default()
        };
        if number == run.packets.start
            && let Some(pictures) = &self.pictures
        {
            kept.key = true;
            (kept.config, kept.data) = pictures.start_with(number, packet, run.is_spliced);
            kept.guessed = pictures.guessed(number);
        }
        Choice::Keep(kept)
    }
}

/// Packets of a video between pictures that are encoded.
#[cfg(feature = "smart-cut")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Copied {
    pub(crate) packets: Range<usize>,
    pub(crate) skipped: Vec<usize>,
    pub(crate) earlier: i64,
    pub(crate) is_spliced: bool,
}

/// Answers for the packets in the order in which they were counted.
pub(crate) struct Chooser<'p> {
    plan: &'p Plan,
    /// Packets seen of each track.
    seen: Vec<usize>,
}

impl Plan {
    pub(crate) fn chooser(&self) -> Chooser<'_> {
        Chooser {
            plan: self,
            seen: vec![0; self.tracks.len()],
        }
    }
}

#[cfg(feature = "convert")]
impl Plan {
    /// When the pictures of a track are shown in the new file, for every packet that stays.
    pub(crate) fn shown(&self, track: u32) -> Vec<Shown> {
        let mut shown = Vec::new();
        let Some((plan, pictures)) = self
            .tracks
            .iter()
            .find(|plan| plan.id == track)
            .and_then(|plan| Some((plan, plan.pictures.as_ref()?)))
        else {
            return shown;
        };
        for run in &plan.runs {
            for packet in run.packets.clone().filter(|packet| !plan.skipped.contains(packet)) {
                let (own, packed) = pictures.shown_with(packet);
                let moved = |pts: i64| pts.saturating_sub(run.earlier);
                shown.push(Shown {
                    pts: own.map(moved),
                    // it is taken off the first one, as it needs what lies before that
                    packed: packed.filter(|_| packet != run.packets.start).map(moved),
                });
            }
        }
        shown
    }
}

impl Chooser<'_> {
    pub(crate) fn choose(&mut self, packet: &Packet<'_>) -> Choice {
        let mut is_over = true;
        let mut choice = Choice::Leave;
        for (track, seen) in self.plan.tracks.iter().zip(&mut self.seen) {
            is_over &= *seen >= track.end();
            if track.id == packet.track {
                choice = track.choose(*seen, packet);
                *seen += 1;
            }
        }
        if is_over { Choice::Stop } else { choice }
    }
}

impl Plan {
    fn empty(survey: &Survey) -> Self {
        Self {
            changes: Changes {
                parts: Vec::new(),
                dropped: survey.dropped.clone(),
                begin: survey.begin,
                #[cfg(feature = "convert")]
                chapters_behind: Vec::new(),
            },
            tracks: Vec::new(),
            bytes: 0,
            packets: 0,
        }
    }

    /// The same for a file whose main video is encoded again: parts begin and end with any picture, and its packets are
    /// left out.
    #[cfg(feature = "transcode")]
    pub(crate) fn around_new_video(survey: &Survey, pictures: &Pictures, parts: &[Range<f64>]) -> Result<Self> {
        let mut plan = Self::empty(survey);
        let mut shown: Vec<Range<i64>> = Vec::new();
        for part in parts {
            let Some(found) = pictures.shown_in(part) else { continue };
            match shown.last_mut() {
                Some(last) if found.start <= last.end => last.end = last.end.max(found.end),
                _ => shown.push(found),
            }
        }
        let seconds = |ticks: i64| pictures.base.seconds(ticks);
        plan.changes.parts = placed(shown.into_iter().map(|part| seconds(part.start)..seconds(part.end)));
        let wanted = Wanted {
            parts,
            precision: Precision::Exact,
            is_continued: false,
            begins_twice: false,
            ends_twice: false,
        };
        plan.keep_tail(survey, &wanted);
        if plan.changes.parts.is_empty() {
            return Err(Error::Unsupported("a part of the video without a picture".to_owned()));
        }
        plan.cut_others(survey, false);
        Ok(plan)
    }

    /// Adds what is copied of a video that [`around_new_video`](Self::around_new_video) has left out.
    #[cfg(feature = "smart-cut")]
    pub(crate) fn copy_video(&mut self, known: &super::survey::Known, pictures: &Arc<Pictures>, copied: &[Copied]) {
        let mut plan = TrackPlan {
            id: known.track.id,
            pictures: Some(Arc::clone(pictures)),
            ..TrackPlan::default()
        };
        for run in copied {
            plan.runs.push(Run {
                packets: run.packets.clone(),
                earlier: run.earlier,
                within: None,
                is_spliced: run.is_spliced,
            });
            plan.skipped.extend(&run.skipped);
            let sizes = known.sizes.get(run.packets.clone()).unwrap_or_default();
            self.bytes += sizes.iter().map(|&size| u64::from(size)).sum::<u64>();
            self.packets += sizes.len() as u64;
        }
        self.tracks.push(plan);
    }

    /// Decides what stays of the file.
    pub(crate) fn new(survey: &Survey, wanted: &Wanted<'_>) -> Result<Self> {
        let mut plan = Self::empty(survey);
        let main = survey.main();
        if let Some((known, pictures)) = main {
            plan.cut_main(&known.track, pictures, wanted);
        } else {
            let end = survey.end_of_others();
            let parts = wanted.parts.iter().filter(|part| part.start < end);
            plan.changes.parts = placed(parts.map(|part| part.start..part.end.min(end)));
        }
        plan.keep_tail(survey, wanted);
        if plan.changes.parts.is_empty() {
            return Err(Error::Unsupported("a part of the video without a picture".to_owned()));
        }
        plan.cut_others(survey, wanted.is_continued);
        if plan.bytes == 0 {
            return Err(Error::Unsupported("a part of the file without a packet".to_owned()));
        }
        Ok(plan)
    }

    /// All tracks but the main video, which follow the parts of it.
    fn cut_others(&mut self, survey: &Survey, is_continued: bool) {
        let main = survey.main().map(|(known, _)| known.track.id);
        for known in survey.tracks.iter().filter(|known| Some(known.track.id) != main) {
            let mut abilities = known.abilities;
            if is_continued {
                abilities.first_time = 0;
            }
            let kept = match &known.content {
                Content::Video(pictures) => self.cut_video(&known.track, pictures, abilities),
                Content::Other(times) => {
                    let mut kept = self.cut_other(&known.track, times, abilities);
                    if known.leaves_out {
                        kept.skipped = times.replaced();
                    }
                    kept
                }
            };
            self.tracks.push(kept);
        }
        for track in &self.tracks {
            let known = survey.tracks.iter().find(|known| known.track.id == track.id);
            let sizes = known.map_or(&[][..], |known| &known.sizes);
            let kept = track.runs.iter().filter_map(|run| sizes.get(run.packets.clone()));
            for sizes in kept {
                self.bytes += sizes.iter().map(|&size| u64::from(size)).sum::<u64>();
                self.packets += sizes.len() as u64;
            }
        }
    }

    /// When everything up to the end is wanted, sound may go on behind the last picture.
    fn keep_tail(&mut self, survey: &Survey, wanted: &Wanted<'_>) {
        let last_shown = survey
            .main()
            .map(|(known, pictures)| known.track.time_base.seconds(pictures.whole().end));
        let end = survey.end_of_others();
        if let (Some(part), Some(wanted)) = (self.changes.parts.last_mut(), wanted.parts.last())
            && last_shown.is_none_or(|last| part.old.end >= last)
        {
            part.old.end = part.old.end.max(end.min(wanted.end));
        }
    }

    /// The video that decides where the parts begin and end.
    fn cut_main(&mut self, track: &Track, pictures: &Arc<Pictures>, wanted: &Wanted<'_>) {
        let mut stretches: Vec<Stretch> = Vec::new();
        for part in wanted.parts {
            let start = match wanted.precision {
                _ if wanted.is_continued => Start::After,
                Precision::Nearest => Start::Nearest,
                _ => Start::Before,
            };
            let found = pictures.stretch(part, stretches.is_empty(), start);
            let found = match wanted.precision {
                Precision::Exact => found.and_then(|found| pictures.exactly(found, part)),
                _ => found,
            };
            let Some(found) = found else { continue };
            match stretches.last_mut() {
                // two parts of one group are one, and nothing is missing between groups that follow each other
                Some(last) if found.packets.start <= last.packets.end => {
                    if found.packets.end > last.packets.end {
                        last.packets.end = found.packets.end;
                        last.shown.end = found.shown.end;
                    }
                }
                // times that go back, as in damaged files: another picture is already shown then
                Some(last) if found.shown.start < last.shown.end => {}
                _ => stretches.push(found),
            }
        }
        if let Some(last) = stretches.last_mut().filter(|_| wanted.ends_twice) {
            last.shown.end = pictures.last_shown(last.packets.clone()).unwrap_or(last.shown.end);
        }
        if let Some(first) = stretches.first_mut().filter(|_| wanted.begins_twice) {
            first.skipped.push(first.packets.start);
        }
        let seconds = |ticks: i64| track.time_base.seconds(ticks);
        let shown = stretches
            .iter()
            .map(|stretch| seconds(stretch.shown.start)..seconds(stretch.shown.end));
        self.changes.parts = placed(shown);
        let mut new_start = 0;
        let mut plan = TrackPlan {
            id: track.id,
            pictures: Some(Arc::clone(pictures)),
            ..TrackPlan::default()
        };
        for stretch in stretches {
            plan.runs.push(Run {
                packets: stretch.packets,
                earlier: stretch.shown.start - new_start,
                // decoding begins before the first picture is shown, which such files cannot say
                within: pictures.has_decoding_times.then_some((new_start, i64::MAX)),
                is_spliced: wanted.is_continued || !plan.runs.is_empty(),
            });
            plan.skipped.extend(stretch.skipped);
            new_start += stretch.shown.end - stretch.shown.start;
        }
        self.tracks.push(plan);
    }

    /// Another video, which starts where it can without being shown earlier.
    fn cut_video(&self, track: &Track, pictures: &Arc<Pictures>, abilities: Abilities) -> TrackPlan {
        let mut plan = TrackPlan {
            id: track.id,
            ..TrackPlan::default()
        };
        if pictures.is_still() {
            let whole = pictures.whole();
            plan.runs.push(Run {
                packets: 0..1,
                earlier: whole.start,
                within: None,
                is_spliced: true,
            });
            return plan;
        }
        for (index, part) in self.changes.parts.iter().enumerate() {
            let hides = index == 0 && abilities.first_time < 0;
            let start = if hides { Start::Before } else { Start::After };
            let Some(stretch) = pictures.stretch(&part.old, index == 0, start) else {
                continue;
            };
            let begins_behind = plan
                .runs
                .last()
                .is_none_or(|run| run.packets.end <= stretch.packets.start);
            if begins_behind {
                plan.skipped.extend(stretch.skipped);
                plan.runs.push(Run {
                    packets: stretch.packets,
                    earlier: earlier(track.time_base, part),
                    within: None,
                    is_spliced: true,
                });
            }
        }
        plan.pictures = Some(Arc::clone(pictures));
        plan
    }

    fn cut_other(&self, track: &Track, times: &Times, abilities: Abilities) -> TrackPlan {
        let is_sound = matches!(track.kind, TrackKind::Audio { .. });
        let mut plan = TrackPlan {
            id: track.id,
            ..TrackPlan::default()
        };
        let ticks = |seconds: f64| (seconds / track.time_base.seconds(1)).round() as i64;
        let mut free = 0;
        for (index, part) in self.changes.parts.iter().enumerate() {
            let old = ticks(part.old.start)..ticks(part.old.end);
            let before = if index == 0 {
                abilities.first_time.checked_neg().unwrap_or(i64::MAX)
            } else {
                0
            };
            let mut packets = if is_sound && !abilities.cuts_sound {
                times.sound(&old, before)
            } else {
                times.overlapping(&old)
            };
            if !is_sound
                && packets.start < free
                && let Some((_, end)) = times.span(free - 1)
            {
                plan.lengthen_last(end.min(old.end) - earlier(track.time_base, part));
            }
            packets.start = packets.start.max(free);
            if abilities.needs_times {
                packets.start += packets.clone().take_while(|index| !times.told.contains(index)).count();
            }
            if packets.is_empty() {
                continue;
            }
            free = packets.end;
            let is_followed = abilities.cuts_sound && abilities.splits_frames && packets.end < times.count();
            if is_followed {
                packets.end += 1;
            }
            let new = (
                if is_sound && !abilities.cuts_sound {
                    i64::MIN
                } else {
                    ticks(part.start)
                },
                ticks(part.start + part.old.end - part.old.start),
            );
            plan.runs.push(Run {
                packets,
                earlier: earlier(track.time_base, part),
                within: Some(new),
                is_spliced: true,
            });
        }
        // the next part needs the packet itself
        let starts: Vec<_> = plan.runs.iter().skip(1).map(|run| run.packets.start).collect();
        for (run, next) in plan.runs.iter_mut().zip(starts) {
            run.packets.end = run.packets.end.min(next);
        }
        if abilities.takes_guesses {
            let starts = plan.runs.iter().map(|run| run.packets.start);
            if is_sound {
                plan.guessed_ends = starts
                    .clone()
                    .filter_map(|start| Some((start, times.span(start)?.1)))
                    .collect();
            }
            let untold = starts.filter(|start| !times.told.contains(start));
            plan.guessed = untold.filter_map(|start| Some((start, times.span(start)?.0))).collect();
        }
        plan
    }
}

/// Puts parts behind one another.
fn placed(parts: impl Iterator<Item = Range<f64>>) -> Vec<Part> {
    let mut start = 0.0;
    parts
        .map(|old| {
            let part = Part { old, start };
            start += part.old.end - part.old.start;
            part
        })
        .collect()
}

fn earlier(base: TimeBase, part: &Part) -> i64 {
    ((part.old.start - part.start) / base.seconds(1)).round() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_goes_on_behind_a_cut() {
        let run = Run {
            packets: 0..3,
            earlier: 0,
            within: Some((0, 100)),
            is_spliced: true,
        };
        let mut plan = TrackPlan {
            runs: vec![run],
            ..TrackPlan::default()
        };
        let runs = |plan: &TrackPlan| {
            let runs = plan.runs.iter();
            runs.map(|run| (run.packets.clone(), run.within)).collect::<Vec<_>>()
        };
        plan.lengthen_last(150);
        let expected = [(0..2, Some((0, 100))), (2..3, Some((0, 150)))];
        assert_eq!(runs(&plan), expected);
        // it may last over more than one cut
        plan.lengthen_last(200);
        assert_eq!(runs(&plan), [(0..2, Some((0, 100))), (2..3, Some((0, 200)))]);
        assert_eq!(plan.run_of(2).unwrap().within, Some((0, 200)));
    }
}
