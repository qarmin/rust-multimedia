//! What the packets of a video track are, and which of them make up a part of it.

use std::ops::Range;

use crate::{
    codecs::{Missing, Restart},
    media::{Packet, TimeBase},
};

mod collector;

pub(crate) use collector::Collector;

/// Whether a video can start with a picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Entry {
    No,
    /// Only where no other picture was decoded before it: decoders may miss what lies between.
    Beginning,
    Anywhere,
}

/// Which key picture a part starts with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Start {
    /// The last one at or before the wanted time, else the first of all.
    Before,
    Nearest,
    /// The first one at or behind it.
    After,
}

/// Pictures shown before the one that a part starts with, which stay with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Earlier {
    /// Those that follow it at once although nothing in the stream says that they belong to the group before: everything starts anew with some key pictures of H.264, and yet others are shown first. None of them may be shown before this time.
    OfGroup(i64),
    /// All that have their references, for the beginning of a file.
    Complete,
}

/// Settings that a decoder starting with a picture would not know, as they are in packets before it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Settings {
    config: Option<Vec<u8>>,
    data: Vec<u8>,
}

#[derive(Debug, Clone)]
pub(crate) struct Picture {
    pub(crate) pts: i64,
    pub(crate) entry: Entry,
    /// Can start a stream, but in its own one counts on from the pictures before it: a clean random access picture of HEVC.
    #[cfg(feature = "smart-cut")]
    pub(crate) is_open_key: bool,
    /// Told by the file, not guessed.
    has_time: bool,
    /// Shown before the picture that starts its group.
    is_leading: bool,
    /// Such a one is predicted from the group before.
    needs_past: bool,
    /// Index into the settings.
    settings: Option<u32>,
    /// Has no picture, but stands for one that was packed with an earlier one.
    is_placeholder: bool,
    /// An empty packet: the picture before it is shown longer.
    is_repeat: bool,
    /// Time of another picture in the same packet, which is shown before it.
    packed: Option<i64>,
}

impl Picture {
    fn is_before(&self, end: i64) -> bool {
        self.packed.unwrap_or(self.pts) < end
    }
}

/// The packets of a video track in the order of decoding.
#[derive(Debug, Clone)]
pub(crate) struct Pictures {
    pub(crate) list: Vec<Picture>,
    settings: Vec<Settings>,
    restart: Restart,
    pub(crate) base: TimeBase,
    /// Ticks that a picture is usually shown.
    pub(crate) step: i64,
    /// The packets do not tell when their pictures are shown, but when they are decoded.
    pub(crate) has_decoding_times: bool,
    /// The stream does not tell in which order its pictures are shown.
    pub(crate) has_unknown_order: bool,
    /// What lies before the time zero is not shown.
    hides_start: bool,
    /// A part of the file has to begin with a packet that tells its time.
    needs_times: bool,
}

/// A stretch of a video track for the new file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Stretch {
    /// Packets, in the order of decoding.
    pub(crate) packets: Range<usize>,
    /// Packets of them that are left out.
    pub(crate) skipped: Vec<usize>,
    /// Ticks that are shown.
    pub(crate) shown: Range<i64>,
}

impl Pictures {
    /// Returns the place of the settings, which are kept once as long as they stay the same.
    fn remember(&mut self, settings: Settings) -> Option<u32> {
        if settings.config.is_none() && settings.data.is_empty() {
            return None;
        }
        if self.settings.last() != Some(&settings) {
            self.settings.push(settings);
        }
        u32::try_from(self.settings.len() - 1).ok()
    }

    /// The configuration and the data that a decoder needs to start with this packet, where they are not what the packet
    /// has. `is_spliced` tells that something else comes before it in the new file.
    pub(crate) fn start_with(
        &self,
        number: usize,
        packet: &Packet<'_>,
        is_spliced: bool,
    ) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
        let index = self.list.get(number).and_then(|picture| picture.settings);
        let settings = index.and_then(|index| self.settings.get(index as usize));
        let config = settings.and_then(|settings| settings.config.as_ref());
        let missing = Missing {
            config: config.map(Vec::as_slice),
            data: settings.map_or(&[], |settings| &settings.data),
            is_spliced,
        };
        (config.cloned(), self.restart.data(packet, missing))
    }

    #[cfg(feature = "convert")]
    pub(crate) const fn fit_into(&mut self, can_hide: bool) {
        self.hides_start &= can_hide;
    }

    /// Some times are not told by the file.
    #[cfg(feature = "convert")]
    pub(crate) fn is_guessed(&self) -> bool {
        self.list.iter().any(|picture| !picture.has_time)
    }

    /// The most pictures that are decoded before one that is shown before them.
    #[cfg(feature = "smart-cut")]
    pub(crate) fn kept_back(&self) -> usize {
        /// Of a decoder.
        const MOST: usize = 16;
        let times: Vec<i64> = self.list.iter().map(|picture| picture.pts).collect();
        let later = |(index, time): (usize, &i64)| {
            let before = times.get(index.saturating_sub(MOST)..index).unwrap_or_default();
            before.iter().filter(|&before| before > time).count()
        };
        (0..).zip(&times).map(later).max().unwrap_or(0)
    }

    /// Parameter sets that came inside of packets, as the data of some; `None` when the container has several settings.
    #[cfg(feature = "smart-cut")]
    pub(crate) fn sets(&self) -> Option<Vec<&[u8]>> {
        let sets = self.settings.iter();
        sets.map(|settings| settings.config.is_none().then_some(settings.data.as_slice()))
            .collect()
    }

    /// When the picture of a packet is shown, and one that is packed behind it.
    #[cfg(feature = "convert")]
    pub(crate) fn shown_with(&self, packet: usize) -> (Option<i64>, Option<i64>) {
        let picture = self.list.get(packet);
        let own = picture.filter(|picture| !picture.is_placeholder && !picture.is_repeat);
        (own.map(|own| own.pts), picture.and_then(|picture| picture.packed))
    }

    /// When a picture is shown that a part begins with, if the new file has to tell it but the old one did not.
    pub(crate) fn guessed(&self, packet: usize) -> Option<i64> {
        let picture = self.list.get(packet).filter(|picture| !picture.has_time)?;
        self.needs_times.then_some(picture.pts)
    }

    fn ticks(&self, seconds: f64) -> i64 {
        (seconds / self.base.seconds(1)).round() as i64
    }

    /// The time in ticks, a bit earlier: rounding must not turn the picture that is meant into the one after it.
    fn time_of(&self, seconds: f64) -> i64 {
        let time = self.ticks(seconds);
        time.saturating_sub(self.margin_at(time))
    }

    /// Half of the time for which the picture before the nearest one is shown, as recordings of a screen have pictures of any length.
    fn margin_at(&self, time: i64) -> i64 {
        let shown = self.list.iter().map(|picture| picture.pts);
        let nearest = shown.clone().min_by_key(|pts| pts.abs_diff(time)).unwrap_or(time);
        let before = shown.filter(|&pts| pts < nearest).max();
        let length = before.map_or(self.step, |before| nearest.saturating_sub(before));
        length.min(self.step) / 2
    }

    /// When a part starts, not behind the last picture.
    fn start_of(&self, seconds: &Range<f64>) -> i64 {
        let last = self.list.iter().map(|picture| picture.pts).max();
        self.time_of(seconds.start).min(last.unwrap_or(i64::MAX))
    }

    /// End of the last picture among these.
    fn end_of(&self, packets: Range<usize>) -> i64 {
        let kept = self.list.get(packets.clone()).unwrap_or_default();
        let last = kept.iter().map(|picture| picture.pts).max().unwrap_or(0);
        let behind = self.list.get(packets.start..).unwrap_or_default();
        // pictures may be shown for any time, which the next one ends
        let times = behind.iter().flat_map(|picture| [Some(picture.pts), picture.packed]);
        let next = times.flatten().filter(|&pts| pts > last).min();
        next.unwrap_or_else(|| last.saturating_add(self.step))
    }

    /// The place to start for a time.
    fn entry_for(&self, time: i64, least: Entry, start: Start) -> Option<usize> {
        let entries = || (0..).zip(&self.list).filter(|(_, picture)| picture.entry >= least);
        let nearest = || entries().min_by_key(|(_, picture)| picture.pts.abs_diff(time));
        let found = match start {
            Start::Before => entries()
                .filter(|(_, picture)| picture.pts <= time)
                .max_by_key(|(_, picture)| picture.pts)
                .or_else(nearest),
            Start::Nearest => nearest(),
            Start::After => entries()
                .filter(|(_, picture)| picture.pts >= time)
                .min_by_key(|(_, picture)| picture.pts),
        };
        found.map(|(index, _)| index)
    }

    /// Packets that a decoder needs from `first` on to show everything before `end`, and everything that is shown
    /// before the last of them.
    fn end_for(&self, first: usize, end: i64) -> usize {
        let mut end = end;
        let mut last = first;
        loop {
            let rest = self.list.iter().enumerate().skip(last + 1);
            let mut is_behind = false;
            let more = rest.take_while(|(_, picture)| {
                // behind the next place to start nothing belongs to what is shown before it but leading pictures
                let was_behind = is_behind;
                is_behind |= picture.entry == Entry::Anywhere && !picture.is_before(end);
                !was_behind || picture.is_leading
            });
            let Some((found, _)) = more.filter(|(_, picture)| picture.is_before(end)).last() else {
                let placeholder = self.list.get(last + 1).filter(|next| next.is_placeholder);
                return last + 1 + usize::from(placeholder.is_some());
            };
            last = found;
            let shown = self.list.get(first..=last).unwrap_or_default();
            end = shown.iter().map(|picture| picture.pts).max().unwrap_or(end).max(end);
        }
    }

    /// The stretch for a part of the time line, which starts with a whole group of pictures. Only the first one of a
    /// file may start with any key picture.
    pub(crate) fn stretch(&self, seconds: &Range<f64>, is_first: bool, start: Start) -> Option<Stretch> {
        let least = if is_first { Entry::Beginning } else { Entry::Anywhere };
        if self.base.seconds(self.whole().end) <= seconds.start {
            return None;
        }
        let wanted = self.start_of(seconds);
        let latest = wanted.saturating_add(self.margin_at(self.ticks(seconds.start)));
        let first = self.entry_for(latest, least, start)?;
        let shown_from = self.list.get(first)?.pts;
        // the shortest part has one picture
        let end = self.time_of(seconds.end).max(wanted.saturating_add(self.step));
        if shown_from >= end {
            return None;
        }
        let packets = first..self.end_for(first, end);
        let is_beginning = first == 0 && is_first && start != Start::After;
        let kept = match start {
            _ if is_beginning => Earlier::Complete,
            Start::Before | Start::Nearest => Earlier::OfGroup(i64::MIN),
            Start::After => Earlier::OfGroup(wanted),
        };
        let mut stretch = self.without_leading(packets, shown_from, kept);
        if self.hides_start {
            stretch.shown.start = stretch.shown.start.max(0);
        }
        // what comes before the first picture belongs to the sound
        if first == 0 {
            stretch.shown.start = stretch.shown.start.min(self.ticks(seconds.start));
        }
        Some(stretch)
    }

    /// The same stretch, showing only what was asked for. `None` when that is nothing.
    pub(crate) fn exactly(&self, stretch: Stretch, seconds: &Range<f64>) -> Option<Stretch> {
        let start = self.start_of(seconds);
        let end = self.time_of(seconds.end).max(start.saturating_add(self.step));
        let shown = self.list.iter().map(|picture| picture.pts);
        let first = shown
            .clone()
            .filter(|&pts| pts >= start.max(stretch.shown.start))
            .min()
            .filter(|&first| first < end)
            // nothing new is shown in this time, but the picture before it still is
            .or_else(|| shown.clone().filter(|&pts| pts <= start).max())?;
        let behind = shown.filter(|&pts| pts >= end).min();
        let end = behind.map_or(stretch.shown.end, |behind| behind.min(stretch.shown.end));
        (first < end).then_some(Stretch {
            shown: first..end,
            ..stretch
        })
    }

    /// Ticks of the pictures that are shown in a part of the time line, wherever the group begins that they belong to.
    #[cfg(feature = "transcode")]
    pub(crate) fn shown_in(&self, seconds: &Range<f64>) -> Option<Range<i64>> {
        let stretch = self.stretch(seconds, true, Start::Before)?;
        // sound may begin long before the first picture that can be decoded
        let start = Some(self.ticks(seconds.start)).filter(|&start| start < self.whole().start);
        let exact = self.exactly(stretch, seconds)?.shown;
        Some(start.unwrap_or(exact.start)..exact.end)
    }

    /// When the pictures are shown that decoding can really start with, in rising order. What containers call key
    /// pictures may be only the beginning of a slow refresh.
    #[cfg(feature = "transcode")]
    pub(crate) fn entry_times(&self) -> Vec<i64> {
        let entries = self.list.iter().filter(|picture| picture.entry != Entry::No);
        let mut times: Vec<i64> = entries.map(|picture| picture.pts).collect();
        times.sort_unstable();
        times
    }

    /// When pictures are shown, in rising order.
    #[cfg(feature = "transcode")]
    pub(crate) fn times(&self) -> Vec<i64> {
        let shown = self
            .list
            .iter()
            .filter(|picture| !picture.is_placeholder && !picture.is_repeat);
        let mut times: Vec<_> = shown
            .flat_map(|picture| [Some(picture.pts), picture.packed])
            .flatten()
            .collect();
        times.sort_unstable();
        times
    }

    /// When what is in each packet is shown and its bytes, by time. `sizes` are those of all packets of the track.
    #[cfg(feature = "transcode")]
    pub(crate) fn sizes_by_time(&self, sizes: &[u32]) -> Vec<(i64, u32)> {
        let mut by_time: Vec<_> = self
            .list
            .iter()
            .map(|picture| picture.pts)
            .zip(sizes.iter().copied())
            .collect();
        by_time.sort_unstable();
        by_time
    }

    /// Leaves out what is shown before the first picture, unless it stays.
    fn without_leading(&self, packets: Range<usize>, shown_from: i64, kept: Earlier) -> Stretch {
        let mut skipped = Vec::new();
        let mut shown_from = shown_from;
        let first_shown = shown_from;
        let mut is_start = true;
        let mut is_earlier = true;
        for (index, picture) in self.list.iter().enumerate().take(packets.end).skip(packets.start + 1) {
            is_start &= picture.is_leading;
            is_earlier &= picture.pts < first_shown;
            if picture.pts >= first_shown && !is_start {
                continue;
            }
            let stays = match kept {
                Earlier::OfGroup(least) => is_earlier && !picture.is_leading && picture.pts >= least,
                Earlier::Complete => true,
            };
            if stays && !picture.needs_past {
                shown_from = shown_from.min(picture.pts);
            } else {
                skipped.push(index);
            }
        }
        Stretch {
            shown: shown_from..self.end_of(packets.clone()),
            packets,
            skipped,
        }
    }

    /// When the last picture among these is shown.
    pub(crate) fn last_shown(&self, packets: Range<usize>) -> Option<i64> {
        self.list.get(packets)?.iter().map(|picture| picture.pts).max()
    }

    /// The last key picture when nothing follows it but pictures shown before it: the rest of its group is missing.
    pub(crate) fn open_end(&self) -> Option<usize> {
        let key = self.list.iter().rposition(|picture| picture.entry != Entry::No)?;
        let behind = self.list.get(key + 1..).unwrap_or_default();
        (!behind.is_empty() && behind.iter().all(|picture| picture.is_leading)).then_some(key)
    }

    /// Whether the video may go on with the second packet behind another one that ends with the first. There may be no
    /// second one.
    pub(crate) fn can_lose_first(&self) -> bool {
        let is_key = self.list.first().is_some_and(|first| first.entry != Entry::No);
        is_key && self.list.get(1).is_none_or(|second| !second.is_leading)
    }

    /// When the key pictures are shown that a file can begin with, in seconds and in rising order.
    pub(crate) fn starts(&self) -> Vec<f64> {
        let entries = self.list.iter().filter(|picture| picture.entry == Entry::Anywhere);
        let mut starts: Vec<_> = entries.map(|picture| self.base.seconds(picture.pts)).collect();
        starts.sort_by(f64::total_cmp);
        starts
    }

    /// The last time in seconds up to this one at which a file can begin.
    pub(crate) fn last_start(&self, seconds: f64) -> Option<f64> {
        let first = self.entry_for(self.time_of(seconds), Entry::Anywhere, Start::Before)?;
        let time = self.base.seconds(self.list.get(first)?.pts);
        (time <= seconds).then_some(time)
    }

    /// A cover is a video of one picture.
    pub(crate) fn is_still(&self) -> bool {
        self.list.len() <= 1
    }

    /// Shown times of the whole track.
    pub(crate) fn whole(&self) -> Range<i64> {
        let start = self.list.iter().map(|picture| picture.pts).min().unwrap_or(0);
        start..self.end_of(0..self.list.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{Track, TrackKind};

    fn picture(pts: i64, entry: Entry, is_leading: bool) -> Picture {
        Picture {
            pts,
            entry,
            #[cfg(feature = "smart-cut")]
            is_open_key: false,
            has_time: true,
            is_leading,
            needs_past: is_leading,
            settings: None,
            is_placeholder: false,
            is_repeat: false,
            packed: None,
        }
    }

    /// Two groups whose key pictures are shown behind the two pictures that follow them, which need the group before in an open one.
    fn groups(is_open: bool) -> Pictures {
        let order = [2, 0, 1, 5, 3, 4];
        let list = (0..2).flat_map(|group| {
            order.iter().enumerate().map(move |(index, place)| {
                let entry = if index == 0 { Entry::Anywhere } else { Entry::No };
                picture((group * 6 + place) * 10, entry, is_open && matches!(index, 1 | 2))
            })
        });
        let track = Track {
            id: 0,
            kind: TrackKind::Other,
            byte_count: None,
            nominal_frame_rate: None,
            time_base: TimeBase::new(1, 100),
            duration: None,
            packet_count: None,
            codec_config: Vec::new(),
        };
        Pictures {
            list: list.collect(),
            settings: Vec::new(),
            restart: Restart::new(&track),
            base: track.time_base,
            step: 10,
            has_decoding_times: false,
            has_unknown_order: false,
            hides_start: false,
            needs_times: false,
        }
    }
    #[test]
    fn pictures_shown_before_a_key_picture_go_with_the_group_they_need() {
        let border = 0.8;
        for (is_open, first_end, second_start) in [(true, 90, 80), (false, 60, 60)] {
            let pictures = groups(is_open);
            let continued = pictures.stretch(&(0.0..border), false, Start::After).unwrap();
            assert_eq!(continued.skipped.is_empty(), !is_open);
            let first = pictures.stretch(&(0.0..border), true, Start::Before).unwrap();
            let second = pictures.stretch(&(border..f64::MAX), true, Start::Before).unwrap();
            assert_eq!(
                (first.shown.end, second.shown.start),
                (first_end, second_start),
                "{is_open}"
            );
        }
    }
}
