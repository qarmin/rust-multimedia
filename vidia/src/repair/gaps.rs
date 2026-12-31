//! Shortening the stretches of a video in which damage left nothing: a player would stand still there.

use std::{collections::BTreeMap, ops::Range, time::Duration};

use super::{
    losses::Doubts,
    salvage::{Judgement, name},
};
use crate::{
    containers::rewrite::Part,
    media::{Packet, TimeBase, Track},
};

/// Seconds that stay of a gap, so that one sees that something is missing.
const LONGEST: f64 = 1.0;

/// When something is shown or heard in the new file, and where damage took something away. All times are in seconds.
#[derive(Debug, Default)]
pub(super) struct Moments {
    pictures: Vec<Range<f64>>,
    sound: Vec<Range<f64>>,
    /// Of packets that are damaged or left out, or that come behind a loss.
    lost: Vec<f64>,
}

impl Moments {
    pub(super) fn add_video(&mut self, track: &Track, packets: &[Packet<'_>], doubts: &Doubts, judgement: &Judgement) {
        let time = |packet: &Packet<'_>| packet.pts.or(packet.dts).map(|time| track.time_base.seconds(time));
        let mut times: Vec<_> = packets.iter().filter_map(time).collect();
        times.sort_unstable_by(f64::total_cmp);
        let mut steps: Vec<_> = times.iter().zip(times.iter().skip(1)).map(|(a, b)| b - a).collect();
        steps.sort_unstable_by(f64::total_cmp);
        let usual = steps.get(steps.len() / 2).copied().unwrap_or(0.0);
        for packet in packets {
            let Some(time) = time(packet) else { continue };
            let is_kept = judgement.fate(packet).is_some();
            if is_kept {
                self.pictures.push(time..time + usual);
            }
            let is_behind_damage = [&doubts.behind_loss, &doubts.behind_damage]
                .iter()
                .any(|offsets| offsets.contains(&packet.offset));
            if !is_kept || is_behind_damage || judgement.flawed.contains(&name(packet)) {
                self.lost.push(time);
            }
        }
    }

    pub(super) fn add_sound(&mut self, track: &Track, packet: &Packet<'_>, end: Option<i64>) {
        if let Some(start) = packet.pts {
            let seconds = |ticks: i64| track.time_base.seconds(ticks);
            self.sound
                .push(seconds(start)..seconds(end.unwrap_or(start).max(start)));
        }
    }

    /// Long pauses that were there before the damage stay.
    pub(super) fn gaps(mut self) -> Gaps {
        let mut kept: Vec<(bool, Range<f64>)> = Vec::new();
        kept.extend(self.pictures.into_iter().map(|picture| (true, picture)));
        kept.extend(self.sound.into_iter().map(|sound| (false, sound)));
        kept.sort_unstable_by(|(_, a), (_, b)| a.start.total_cmp(&b.start));
        self.lost.sort_unstable_by(f64::total_cmp);
        let mut cuts = Vec::new();
        let Some((_, first)) = kept.first() else {
            return Gaps::default();
        };
        let mut end = first.end;
        let mut last_picture = first.start;
        for (is_picture, next) in kept {
            if next.start - end > LONGEST {
                // sound may go on a little before the pictures do
                let from = self.lost.partition_point(|&time| time < last_picture - LONGEST);
                if self.lost.get(from).is_some_and(|&time| time <= next.start + LONGEST) {
                    cuts.push(end + LONGEST..next.start);
                }
            }
            end = end.max(next.end);
            if is_picture {
                last_picture = next.end;
            }
        }
        Gaps { cuts, end }
    }
}

/// Stretches of the old file that the new one does not have, in order.
#[derive(Debug, Default)]
pub(super) struct Gaps {
    cuts: Vec<Range<f64>>,
    /// When the old file is over.
    end: f64,
}

impl Gaps {
    pub(super) fn taken_out(&self) -> Duration {
        let seconds: f64 = self.cuts.iter().map(|cut| cut.end - cut.start).sum();
        Duration::try_from_secs_f64(seconds).unwrap_or_default()
    }

    /// Empty when nothing is cut out.
    pub(super) fn parts(&self) -> Vec<Part> {
        if self.cuts.is_empty() {
            return Vec::new();
        }
        let starts = std::iter::once(0.0).chain(self.cuts.iter().map(|cut| cut.end));
        let ends = self.cuts.iter().map(|cut| cut.start).chain(std::iter::once(self.end));
        let mut place = 0.0;
        starts
            .zip(ends)
            .map(|(start, end)| {
                let part = Part {
                    old: start..end,
                    start: place,
                };
                place += end - start;
                part
            })
            .collect()
    }

    pub(super) fn clocks(&self, tracks: &[Track]) -> Clocks<'_> {
        Clocks {
            gaps: self,
            tracks: tracks.iter().map(|track| (track.id, (track.time_base, 0))).collect(),
        }
    }

    /// By how much a moment of the old file comes earlier in the new one.
    fn before(&self, time: f64) -> f64 {
        let cuts = self.cuts.iter().take_while(|cut| cut.start < time);
        cuts.map(|cut| cut.end.min(time) - cut.start).sum()
    }
}

/// The times of the tracks in the new file.
pub(super) struct Clocks<'g> {
    gaps: &'g Gaps,
    /// With the ticks by which the last packet was earlier, for those that tell no time.
    tracks: BTreeMap<u32, (TimeBase, i64)>,
}

impl Clocks<'_> {
    pub(super) fn earlier(&mut self, packet: &Packet<'_>) -> i64 {
        let Some((base, last)) = self.tracks.get_mut(&packet.track) else {
            return 0;
        };
        if let Some(time) = packet.pts.or(packet.dts) {
            *last = (self.gaps.before(base.seconds(time)) / base.seconds(1)).round() as i64;
        }
        *last
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PICTURE: f64 = 0.04;

    fn moments(pictures: &[Range<u32>], lost: &[f64]) -> Moments {
        let starts = pictures
            .iter()
            .cloned()
            .flatten()
            .map(|number| f64::from(number) * PICTURE);
        Moments {
            pictures: starts.map(|start| start..start + PICTURE).collect(),
            sound: Vec::new(),
            lost: lost.to_vec(),
        }
    }

    #[test]
    fn only_what_damage_emptied_is_cut_out() {
        // from second 4 to second 10
        let pictures = [0..100, 250..300];
        let gaps = moments(&pictures, &[5.0]).gaps();
        assert_eq!(gaps.taken_out(), Duration::from_secs(5));
        assert!((gaps.before(3.0), gaps.before(4.5)) == (0.0, 0.0));
        assert!((gaps.before(11.0) - 5.0).abs() < 1e-9);
        assert_eq!(moments(&pictures, &[]).gaps().taken_out(), Duration::ZERO);
        assert_eq!(moments(&pictures, &[1.0]).gaps().taken_out(), Duration::ZERO);
    }

    #[test]
    fn sound_that_is_left_keeps_its_time() {
        let mut moments = moments(&[0..100, 250..300], &[5.0]);
        moments.sound.push(0.0..7.0);
        let gaps = moments.gaps();
        assert!((gaps.taken_out().as_secs_f64() - 2.0).abs() < 1e-6);
        let parts = gaps.parts();
        assert_eq!(parts.len(), 2);
        assert!((parts[1].start - 8.0).abs() < 1e-9 && (parts[1].old.start - 10.0).abs() < 1e-9);
    }
}
