//! Leaving out the pictures at the start of H.264 of which hardly anything is left. Decoders hide what is lost with an earlier
//! picture, but while there is none they show grey or a smear.
//!
//! How much of a picture nothing tells is found by decoding twice, with what is lost filled in two different ways. What was
//! predicted from it differs as well.

use std::{collections::HashSet, ops::Range};

use super::{Bad, MOST_UNKNOWN, Segment, is_key, stand_ins::with_data};
use crate::{
    codecs::{self, Prelude, Segmenter, Shade, VideoDecoder},
    error::Result,
    media::{Frame, Packet, Plane, Track, VideoCodec},
    repair::RepairOptions,
};

/// Pictures may show less without those that were left out.
const MAX_ROUNDS: usize = 4;

type Decoder = Box<dyn VideoDecoder + Send>;

/// A segment and what is bad in it, `None` when its decoder gave up.
pub(super) type Judged<'a> = (&'a Segment, Option<Bad>);

/// `stays` tells which packets of a segment stay so far, by their place in it.
pub(super) fn leave_out(
    track: &Track,
    packets: &[Packet<'_>],
    judged: &mut [Judged<'_>],
    options: &RepairOptions,
    stays: impl Fn(&Segment, &Bad, usize) -> bool,
) -> Result<()> {
    if track.video().is_none_or(|video| video.codec != VideoCodec::H264) {
        return Ok(());
    }
    for (segment, bad) in judged {
        let Some(bad) = bad else { continue };
        let packets = packets.get(segment.packets.clone()).unwrap_or_default();
        for (places, prelude) in groups_of(track, packets, segment) {
            let staying: Vec<_> = places.filter(|&place| stays(segment, bad, place)).collect();
            if staying.is_empty() {
                continue;
            }
            let count = staying.len();
            let group = Group {
                track,
                packets,
                options,
                staying,
                bad,
                prelude,
            };
            let blank = group.blank()?;
            let is_over = blank.len() < count;
            for place in blank {
                bad.flawed.remove(&place);
                bad.stand_ins.remove(&place);
                bad.hinders.insert(place);
            }
            if is_over {
                return Ok(());
            }
        }
    }
    Ok(())
}

/// Parts of a segment that each begin with a key packet, and what a decoder has to know before them.
fn groups_of(track: &Track, packets: &[Packet<'_>], segment: &Segment) -> Vec<(Range<usize>, Prelude)> {
    let mut groups: Vec<(Range<usize>, Prelude)> = Vec::new();
    let mut segmenter = Segmenter::new(track);
    if let Some(packet) = segment.prelude.packet(track) {
        segmenter.observe(&packet);
    }
    for (place, packet) in packets.iter().enumerate() {
        let known = segmenter.known();
        segmenter.observe(packet);
        match groups.last_mut() {
            Some((places, _)) if !packet.key || !is_key(track, packet) => places.end = place + 1,
            _ => groups.push((
                place..place + 1,
                Prelude {
                    config: known.config.or_else(|| segment.prelude.config.clone()),
                    data: [segment.prelude.data.as_slice(), &known.data].concat(),
                },
            )),
        }
    }
    groups
}

struct Group<'a> {
    track: &'a Track,
    /// Of the segment.
    packets: &'a [Packet<'a>],
    options: &'a RepairOptions,
    /// Places of the packets that stay so far.
    staying: Vec<usize>,
    bad: &'a Bad,
    prelude: Prelude,
}

impl Group<'_> {
    /// Places of the damaged pictures that show next to nothing and that no other one needs.
    fn blank(&self) -> Result<Vec<usize>> {
        let mut staying = self.staying.clone();
        let mut blank = Vec::new();
        let mut last = Vec::new();
        let mut last_known = None;
        for _ in 0..MAX_ROUNDS {
            // later faults are hidden with it
            if staying.first().is_none_or(|place| !self.bad.places.contains(place)) {
                break;
            }
            let (unknown, known) = self.unrecognizable(&staying)?;
            // what was left out held up others that are lost without it
            if last_known.is_some_and(|last| known.is_none_or(|known| known > last)) {
                return Ok(blank);
            }
            blank.append(&mut last);
            let is_blank = |place: &mut usize| {
                let is_free = self.bad.places.contains(place) && !self.bad.needed.contains(place);
                // other decoders may go on with what is in a packet whose picture does not come out here
                is_free && (unknown.contains(place) || known.is_none())
            };
            last.extend(staying.extract_if(.., is_blank));
            if last.is_empty() {
                break;
            }
            last_known = known;
        }
        blank.append(&mut last);
        Ok(blank)
    }

    /// Those of these places whose pictures do not show enough, and the first one that does. Those behind it do as well.
    fn unrecognizable(&self, places: &[usize]) -> Result<(HashSet<usize>, Option<usize>)> {
        let mut decoders = [self.decoder(Shade::Dark)?, self.decoder(Shade::Bright)?];
        let mut unknown = HashSet::new();
        let mut known = None;
        let mut compare = |decoders: &mut [Decoder; 2]| {
            while let [Some(dark), Some(bright)] = decoders.each_mut().map(|decoder| decoder.receive()) {
                let Some(place) = dark.pts.and_then(|place| usize::try_from(place).ok()) else {
                    continue;
                };
                if unknown_share(&dark, &bright) > MOST_UNKNOWN {
                    unknown.insert(place);
                } else {
                    known = Some(known.map_or(place, |known: usize| known.min(place)));
                }
            }
            known
        };
        for &place in places {
            self.options.control.check()?;
            let Some(packet) = self.packets.get(place) else {
                continue;
            };
            let stand_in = self.bad.stand_ins.get(&place);
            let mut packet = with_data(packet, stand_in.map_or(&packet.data, |data| data));
            packet.pts = i64::try_from(place).ok();
            for decoder in &mut decoders {
                let _damaged = decoder.send(&packet);
            }
            if compare(&mut decoders).is_some() {
                break;
            }
        }
        for decoder in &mut decoders {
            let _damaged = decoder.flush();
        }
        let known = compare(&mut decoders);
        Ok((unknown, known))
    }

    fn decoder(&self, shade: Shade) -> Result<Decoder> {
        let mut decoder = codecs::open(self.track, self.options.limits, self.options.control.flag())?;
        decoder.shade_unknown(shade);
        if let Some(packet) = self.prelude.packet(self.track) {
            let _known = decoder.send(&packet);
        }
        Ok(decoder)
    }
}

/// How far the samples of luma are apart, as a share of the most that is possible.
fn unknown_share(dark: &Frame, bright: &Frame) -> f64 {
    fn distance<S: Copy + Into<i32>>(dark: &[S], bright: &[S]) -> f64 {
        let distances = dark
            .iter()
            .zip(bright)
            .map(|(&dark, &bright)| dark.into().abs_diff(bright.into()));
        distances.map(u64::from).sum::<u64>() as f64 / dark.len().max(1) as f64
    }
    let distance = match (&dark.planes[0], &bright.planes[0]) {
        (Plane::U8(dark), Plane::U8(bright)) => distance(dark, bright),
        (Plane::U16(dark), Plane::U16(bright)) => distance(dark, bright),
        _ => return 1.0,
    };
    distance / f64::from((1_u32 << dark.bit_depth) - 1)
}
