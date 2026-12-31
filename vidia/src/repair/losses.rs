//! Pictures that damage took away without a trace in the pictures around them, whose decoders cannot notice it.

use std::{collections::HashSet, ops::Range};

use crate::media::{Packet, Track, VideoCodec};

/// Damage wipes whole sectors.
const LEAST_HOLE: usize = 512;
/// Bytes of a hole inside a packet that no codec writes by chance.
const LEAST_IN_PACKET: usize = 16;
/// Of a picture that is missing, with room for times that are rounded.
const LEAST_MISSING: f64 = 0.5;
/// Decoders of numbered pictures miss only losses so long that the numbers begin again, or with a key picture.
const LEAST_MISSING_NUMBERED: f64 = 2.5;

/// Damage is told before the pictures read in front of it are complete.
const MOST_UNFINISHED: usize = 3;

/// Pictures without a time in a row, more than any container leaves.
const MOST_UNTIMED: usize = 64;

/// Offsets of the packets of a track that are not to be trusted although they can be read.
#[derive(Debug, Default)]
pub(super) struct Doubts {
    /// The packet itself is damaged.
    pub(super) damaged: HashSet<u64>,
    /// Something is missing in front of the packet, on which it may depend.
    pub(super) behind_loss: HashSet<u64>,
    /// Damage lies somewhere in front of the packet, whether it needs what was there or not.
    pub(super) behind_damage: HashSet<u64>,
}

impl Doubts {
    pub(super) fn contains(&self, offset: u64) -> bool {
        self.damaged.contains(&offset) || self.behind_loss.contains(&offset)
    }

    /// Finds packets whose times leave room for much more than what is between them, next to damage.
    pub(super) fn add_damage(&mut self, track: &Track, packets: &[Packet<'_>], behind_errors: &[usize], data: &[u8]) {
        const LONG: f64 = 1.0;
        let near_errors = behind_errors.iter().flat_map(|&place| place..place + MOST_UNFINISHED);
        let mut unread = data.len().saturating_mul(2);
        let time = |packet: &Packet<'_>| packet.dts.or(packet.pts);
        let behind_holes = (1..packets.len()).filter(|&place| {
            let step = || time(packets.get(place)?)?.checked_sub(time(packets.get(place - 1)?)?);
            step().is_some_and(|step| track.time_base.seconds(step) > LONG)
                && has_hole_in_front(data, packets, place, &mut unread)
        });
        let places = near_errors.chain(behind_holes);
        let offsets = places.filter_map(|place| Some(packets.get(place)?.offset));
        self.behind_damage.extend(offsets);
    }

    /// `behind_errors` are the places of the first packets behind each damage of the container.
    pub(super) fn add_losses(&mut self, track: &Track, packets: &[Packet<'_>], behind_errors: &[usize], data: &[u8]) {
        let Some(codec) = track.video().map(|video| video.codec) else {
            return;
        };
        let pairs = packets.iter().zip(packets.iter().skip(1));
        let keys = pairs.filter(|(before, packet)| packet.key && self.damaged.contains(&before.offset));
        self.behind_loss.extend(keys.map(|(_, key)| key.offset));
        if behind_errors.first() == Some(&0)
            && let Some(first) = packets.first().filter(|first| !first.key)
            && packets.iter().any(|packet| packet.key)
        {
            self.behind_loss.insert(first.offset);
        }
        let Some(duration) = usual_duration(codec, packets) else {
            return;
        };
        let least = if is_numbered(codec) {
            LEAST_MISSING_NUMBERED
        } else {
            LEAST_MISSING
        };
        let is_missed = |place: usize, least: f64| {
            pictures_missing(codec, packets, place, duration).is_some_and(|missing| missing > least)
        };
        let near_errors = behind_errors.iter().flat_map(|&place| place..place + MOST_UNFINISHED);
        let near_errors = near_errors.filter(|&place| {
            is_missed(place, least) && has_all_references(codec, packets, place, duration) != Some(true)
        });
        // a program stream takes wiped sectors for padding, but its times show that a reference is missing
        let elsewhere = (0..packets.len())
            .filter(|_| matches!(codec, VideoCodec::Mpeg1 | VideoCodec::Mpeg2))
            .filter(|&place| {
                is_missed(place, least) && has_all_references(codec, packets, place, duration) == Some(false)
            });
        // containers without any mark in front of their packets do not notice wiped ones
        let mut unread = data.len().saturating_mul(2);
        let behind_holes = (1..packets.len()).filter(|&place| {
            is_missed(place, least)
                && has_all_references(codec, packets, place, duration) != Some(true)
                && has_hole_in_front(data, packets, place, &mut unread)
        });
        let places = near_errors
            .chain(elsewhere)
            .chain(behind_holes)
            .filter_map(|place| packets.get(place));
        self.behind_loss.extend(places.map(|packet| packet.offset));
    }

    /// Finds packets with wiped sectors inside, for the codecs whose decoders may take any bytes for a picture.
    /// With padding, zeros that begin at the end of a packet are no sign of damage.
    pub(super) fn add_wiped(
        &mut self,
        track: &Track,
        packets: &[Packet<'_>],
        behind_errors: &[usize],
        data: &[u8],
        has_padding: bool,
    ) {
        let is_hole: fn(u8) -> bool = match track.video().map(|video| video.codec) {
            Some(VideoCodec::Vp8 | VideoCodec::Vp9 | VideoCodec::Theora | VideoCodec::Wmv1 | VideoCodec::Wmv2) => {
                |_| true
            }
            // which have units of padding, but never so many zeros
            Some(VideoCodec::H264 | VideoCodec::Hevc | VideoCodec::Av1) => |fill| fill == 0,
            _ => |_| false,
        };
        for packet in packets {
            if place_of(packet, data).is_some_and(|place| reaches_into_hole(data, place, is_hole, has_padding)) {
                self.damaged.insert(packet.offset);
            }
        }
        let last_ones = behind_errors
            .iter()
            .filter_map(|place| packets.get(place.checked_sub(1)?));
        let is_cut_off = |packet: &&Packet<'_>| place_of(packet, data).is_some_and(|place| ends_in_hole(data, place));
        self.damaged
            .extend(last_ones.filter(is_cut_off).map(|packet| packet.offset));
    }
}

/// Whether pictures have numbers by which the decoder notices most losses.
const fn is_numbered(codec: VideoCodec) -> bool {
    matches!(codec, VideoCodec::H264 | VideoCodec::Hevc | VideoCodec::Av1)
}

/// When the packet is decoded.
fn time(codec: VideoCodec, packet: &Packet<'_>) -> Option<i64> {
    let is_in_order = matches!(
        codec,
        VideoCodec::Vp8 | VideoCodec::Vp9 | VideoCodec::Theora | VideoCodec::Wmv1 | VideoCodec::Wmv2
    );
    packet.dts.or_else(|| packet.pts.filter(|_| is_in_order))
}

fn usual_duration(codec: VideoCodec, packets: &[Packet<'_>]) -> Option<f64> {
    let has_order = packets.iter().any(|packet| time(codec, packet).is_some());
    let mut shown: Vec<_> = packets
        .iter()
        .filter_map(|packet| packet.pts)
        .filter(|_| !has_order)
        .collect();
    shown.sort_unstable();
    let shown = shown
        .windows(2)
        .filter_map(|pair| pair.last()?.checked_sub(*pair.first()?));
    let pairs = packets.iter().zip(packets.iter().skip(1));
    let mut steps: Vec<_> = pairs
        .filter_map(|(before, packet)| time(codec, packet)?.checked_sub(time(codec, before)?))
        .chain(shown)
        .filter(|&step| step > 0)
        .collect();
    let middle = steps.len() / 2;
    (!steps.is_empty()).then(|| *steps.select_nth_unstable(middle).1 as f64)
}

/// Pictures for which the times around the front of a packet have room.
fn pictures_missing(codec: VideoCodec, packets: &[Packet<'_>], place: usize, duration: f64) -> Option<f64> {
    let (before, behind) = packets.split_at_checked(place)?;
    let time = |packet| time(codec, packet);
    if !packets.iter().take(MOST_UNTIMED).any(|packet| time(packet).is_some()) {
        return is_numbered(codec).then(|| pictures_not_shown(before, behind, duration))?;
    }
    let (back, start) = before
        .iter()
        .rev()
        .take(MOST_UNTIMED)
        .enumerate()
        .find_map(|(at, packet)| Some((at, time(packet)?)))?;
    // a key picture without a time needs nothing of what is missing in front of it, nor do those behind it
    if before.iter().rev().take(back).any(|packet| packet.key) {
        return None;
    }
    let (forth, end) = behind
        .iter()
        .take(MOST_UNTIMED)
        .enumerate()
        .find_map(|(at, packet)| Some((at, time(packet)?)))?;
    let steps = (back + forth + 1) as f64;
    Some(end.saturating_sub(start) as f64 / duration - steps)
}

/// The same for containers that only tell when pictures are shown.
fn pictures_not_shown(before: &[Packet<'_>], behind: &[Packet<'_>], duration: f64) -> Option<f64> {
    /// Pictures come that much earlier than they are shown.
    const MOST_REORDERED: usize = 16;
    let last = before
        .iter()
        .rev()
        .take(MOST_REORDERED)
        .filter_map(|packet| packet.pts)
        .max()?;
    let next = behind
        .iter()
        .take(MOST_REORDERED)
        .filter_map(|packet| packet.pts)
        .min()?;
    Some(next.saturating_sub(last) as f64 / duration - 1.0)
}

/// Whether only pictures are missing that no others need: a picture that waits for those shown before it is shown when the next
/// one of its kind is decoded. `None` where the times do not tell.
fn has_all_references(codec: VideoCodec, packets: &[Packet<'_>], place: usize, duration: f64) -> Option<bool> {
    if !matches!(codec, VideoCodec::Mpeg1 | VideoCodec::Mpeg2 | VideoCodec::Mpeg4Part2) {
        return None;
    }
    let (before, behind) = packets.split_at_checked(place)?;
    let times = |packet: &Packet<'_>| packet.dts.zip(packet.pts);
    let mut before = before.iter().rev().take(MOST_UNTIMED).filter_map(times);
    let (_, last) = before.find(|(decoded, shown)| shown > decoded)?;
    // one that is shown at once comes in front of the picture that waits
    let next = behind.iter().take(MOST_UNTIMED).map(times);
    let (decoded, shown) = next
        .take_while(Option::is_some)
        .flatten()
        .find(|&(decoded, shown)| shown > decoded || shown > last)?;
    Some(shown > decoded && (decoded.saturating_sub(last) as f64).abs() < duration / 2.0)
}

/// Where all of the packet lies in the file, `None` when it does so in pieces.
fn place_of(packet: &Packet<'_>, data: &[u8]) -> Option<Range<usize>> {
    let start = usize::try_from(packet.offset).ok()?;
    let place = start..start.checked_add(packet.data.len())?;
    (*data.get(place.clone())? == *packet.data).then_some(place)
}

/// Whether there is a wiped sector between a packet and the one before it. The search ends when it has read as much as is left to read.
fn has_hole_in_front(data: &[u8], packets: &[Packet<'_>], place: usize, unread: &mut usize) -> bool {
    let offset = |place: usize| usize::try_from(packets.get(place)?.offset).ok();
    let range = place.checked_sub(1).and_then(offset).zip(offset(place));
    let Some(between) = range.and_then(|(start, end)| data.get(start..end)) else {
        return false;
    };
    let Some(left) = unread.checked_sub(between.len()) else {
        return false;
    };
    *unread = left;
    between
        .chunk_by(|before, byte| before == byte)
        .any(|run| run.len() >= LEAST_HOLE)
}

/// Whether what a packet ends with goes on behind it, which padding does not do.
fn ends_in_hole(data: &[u8], packet: Range<usize>) -> bool {
    let (Some(inside), Some(outside)) = (data.get(packet.clone()), data.get(packet.end..)) else {
        return false;
    };
    let Some(fill) = inside.last() else { return false };
    let same = |byte: &&u8| *byte == fill;
    let inside = inside.iter().rev().take(LEAST_HOLE).take_while(same).count();
    let outside = outside.iter().take(LEAST_HOLE).take_while(same).count();
    inside >= LEAST_IN_PACKET && outside >= LEAST_IN_PACKET && inside + outside >= LEAST_HOLE
}

fn reaches_into_hole(data: &[u8], packet: Range<usize>, is_hole: fn(u8) -> bool, has_padding: bool) -> bool {
    let bytes = data.get(packet.clone()).unwrap_or_default();
    let mut start = packet.start;
    for run in bytes.chunk_by(|before, byte| before == byte) {
        let end = start + run.len();
        if let (true, Some(&fill)) = (run.len() >= LEAST_IN_PACKET.min(bytes.len()), run.first())
            && is_hole(fill)
        {
            let same = |byte: &&u8| **byte == fill;
            let before = data.get(..start).unwrap_or_default().iter().rev();
            let is_padded = has_padding && fill == 0 && end == packet.end;
            let behind = data.get(end..).filter(|_| !is_padded).unwrap_or_default().iter();
            let outside =
                before.take(LEAST_HOLE).take_while(same).count() + behind.take(LEAST_HOLE).take_while(same).count();
            if run.len() + outside >= LEAST_HOLE {
                return true;
            }
        }
        start = end;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padding_behind_a_packet_is_no_hole() {
        const ZEROS: Range<usize> = 80..700;
        const PACKET: Range<usize> = 0..100;
        let data: Vec<u8> = (0..800)
            .map(|at| if ZEROS.contains(&at) { 0 } else { at as u8 | 1 })
            .collect();
        assert!(reaches_into_hole(&data, PACKET, |_| true, false));
        assert!(!reaches_into_hole(&data, PACKET, |_| true, true));
        assert!(reaches_into_hole(&data, 0..ZEROS.end, |_| true, true));
    }
}
