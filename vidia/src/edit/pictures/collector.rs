//! Learns about the pictures of a track from its packets.

use super::{Entry, Picture, Pictures, Settings};
use crate::{
    codecs::{Order, Place, Restart, Segmenter},
    containers::rewrite::Abilities,
    edit::times::{Told, by_order, display_times, has_decoding_times, without_delay},
    media::{Packet, Track},
};

/// Frames per second when nothing tells it.
const USUAL_RATE: f64 = 25.0;

/// Collects the packets of a track.
pub(crate) struct Collector {
    segmenter: Segmenter,
    order: Order,
    /// Of all packets with a picture.
    places: Vec<Option<Place>>,
    pictures: Pictures,
    times: Vec<Told>,
    /// Some packets have two pictures.
    is_packed: bool,
    rate: f64,
    /// Packets since the last picture that starts a group are only leading ones.
    follows_entry: bool,
    /// Counts the pictures that everything starts anew with.
    #[cfg(feature = "smart-cut")]
    sequence: u32,
}

impl Collector {
    pub(crate) fn new(track: &Track) -> Self {
        Self {
            segmenter: Segmenter::new(track).splitting_open_groups(),
            order: Order::new(track),
            places: Vec::new(),
            pictures: Pictures {
                list: Vec::new(),
                settings: Vec::new(),
                restart: Restart::new(track),
                base: track.time_base,
                step: 1,
                has_decoding_times: false,
                has_unknown_order: false,
                hides_start: false,
                needs_times: false,
            },
            times: Vec::new(),
            is_packed: false,
            rate: track.frame_rate().filter(|&rate| rate > 0.0).unwrap_or(USUAL_RATE),
            follows_entry: false,
            #[cfg(feature = "smart-cut")]
            sequence: 0,
        }
    }

    /// Learns the settings in a packet far in front of those that are added.
    pub(crate) fn learn(&mut self, packet: &Packet<'_>) {
        self.segmenter.observe(packet);
        self.order.place(packet);
    }

    pub(crate) fn add(&mut self, packet: &Packet<'_>) {
        let before = self.segmenter.observe(packet);
        let restarts = before.is_some();
        let entry = match (restarts, packet.key) {
            // stands for a repeated picture
            _ if self.segmenter.is_repeat(packet) => Entry::No,
            (true, _) if self.segmenter.is_clean_restart() => Entry::Anywhere,
            (true, _) => Entry::Beginning,
            (false, true) if !self.segmenter.knows_restarts() => Entry::Anywhere,
            _ => Entry::No,
        };
        let place = self.order.place(packet);
        #[cfg(feature = "smart-cut")]
        let is_open_key = {
            let sequence = place.map_or(self.sequence, |place| place.sequence);
            std::mem::replace(&mut self.sequence, sequence) == sequence && place.is_some() && entry == Entry::Anywhere
        };
        if !self.segmenter.is_repeat(packet) {
            self.places.push(place);
        }
        let mut settings = None;
        let first_picture = self.segmenter.without_packed_picture(packet);
        self.is_packed |= first_picture.is_some();
        let is_placeholder = self.segmenter.is_placeholder(packet);
        if entry != Entry::No {
            let before = before.unwrap_or_else(|| self.segmenter.known());
            settings = self.pictures.remember(Settings {
                config: before.config.filter(|_| packet.new_config.is_none()),
                data: before.data,
            });
        }
        let may_lead = is_placeholder || self.segmenter.is_leading(packet);
        let is_leading = entry == Entry::No && self.follows_entry && may_lead;
        self.follows_entry = entry != Entry::No || is_leading;
        self.times.push(Told {
            pts: packet.pts,
            dts: packet.dts,
            is_bidirectional: self.segmenter.is_bidirectional(packet),
            has_packed: first_picture.is_some(),
        });
        self.pictures.list.push(Picture {
            pts: 0,
            has_time: packet.pts.is_some(),
            entry,
            #[cfg(feature = "smart-cut")]
            is_open_key,
            is_leading,
            needs_past: is_placeholder || self.segmenter.needs_past(packet),
            settings,
            is_placeholder,
            is_repeat: self.segmenter.is_repeat(packet),
            packed: first_picture.and(packet.pts),
        });
    }

    /// `None` when nothing in the file tells the time.
    pub(crate) fn finish(mut self, abilities: Abilities) -> Option<Pictures> {
        let ticks = (1.0 / (self.rate * self.pictures.base.seconds(1))).round() as i64;
        self.pictures.step = ticks.max(1);
        let is_counted = self.is_packed || has_decoding_times(&self.times);
        self.pictures.has_decoding_times = is_counted;
        let places: Option<Vec<_>> = self.places.into_iter().collect();
        self.pictures.has_unknown_order = places.is_none();
        for (picture, told) in self.pictures.list.iter_mut().zip(&self.times) {
            picture.pts = told.pts.unwrap_or(picture.pts);
        }
        // the others only say that the picture before them stays
        let (mut coded, told): (Vec<_>, Vec<_>) = self
            .pictures
            .list
            .iter_mut()
            .zip(&self.times)
            .filter(|(picture, _)| !picture.is_repeat)
            .map(|(picture, told)| (picture, *told))
            .unzip();
        let ordered = places.and_then(|places| by_order(&told, &places, self.pictures.step));
        let times = if let Some(ordered) = ordered {
            self.pictures.has_decoding_times = ordered.had_decoding_times;
            mark_leading(&mut coded, &ordered.shown);
            ordered.shown
        } else {
            let mut times = display_times(&told, is_counted, self.pictures.step)?;
            if is_counted && !self.is_packed {
                without_delay(&mut times, &told);
            } else if let (true, Some(shown), Some(told)) = (self.is_packed, times.first_mut(), told.first()) {
                *shown = told.pts.unwrap_or(*shown);
            }
            times
        };
        for (picture, pts) in coded.iter_mut().zip(times) {
            picture.pts = pts;
        }
        for (picture, told) in self.pictures.list.iter_mut().zip(&self.times) {
            // the picture it stands for was decoded late, so it is shown when this packet comes
            picture.pts = told.pts.filter(|_| picture.is_placeholder).unwrap_or(picture.pts);
        }
        self.pictures.hides_start = abilities.first_time == i64::MIN;
        self.pictures.needs_times = abilities.needs_times;
        Some(self.pictures)
    }
}

/// Pictures that are shown before the one that starts their group.
fn mark_leading(coded: &mut [&mut Picture], shown: &[i64]) {
    let mut group = None;
    for (picture, &time) in coded.iter_mut().zip(shown) {
        if picture.entry != Entry::No {
            group = Some(time);
        }
        picture.is_leading = group.is_some_and(|start| time < start);
        if !picture.is_leading && picture.entry == Entry::No {
            group = None;
        }
    }
}
