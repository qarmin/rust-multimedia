//! Damaged pictures of HEVC, VP8 and VP9 that stay, made so that every decoder takes them.
//!
//! Decoders of HEVC, other than those of H.264, hide nothing: what is lost of a picture is green, in all pictures that are
//! predicted from it as well, and one that lacks a reference is refused together with everything that needs it, up to the next
//! key picture. Those of VP8 and VP9 show noise behind a fault and in all pictures after it.

use std::collections::HashSet;

use super::{Answer, Bad, MOST_UNKNOWN, Run, Segment, is_key, stand_ins::with_data};
use crate::{
    codecs::{References, Searches},
    error::Result,
    media::{Packet, Track, VideoCodec},
    repair::RepairOptions,
};

/// Pictures between two key pictures that turn out to show nothing. Each makes the work begin anew without it.
const MAX_RESTARTS: usize = 4;
/// The same as [`MOST_UNKNOWN`] for the pictures behind one that is not shown.
const MOST_UNKNOWN_AGAIN: f64 = 0.25;

/// `empty` are places of packets without a picture.
pub(super) fn complete(
    track: &Track,
    packets: &[Packet<'_>],
    segment: &Segment,
    options: &RepairOptions,
    empty: &HashSet<usize>,
    bad: &mut Bad,
) -> Result<()> {
    let is_known = |codec| matches!(codec, VideoCodec::Hevc | VideoCodec::Vp8 | VideoCodec::Vp9);
    if !track.video().is_some_and(|video| is_known(video.codec)) || bad.places.is_empty() {
        return Ok(());
    }
    let mut completion = Completion {
        track,
        packets,
        segment,
        options,
        blank: HashSet::new(),
        searches: Searches::for_bytes(packets.iter().map(|packet| packet.data.len()).sum()),
    };
    completion.find_blank_keys(bad)?;
    let mut restarts = 0;
    let mut changes = loop {
        let mut changes = Changes::default();
        match completion.run(bad, empty, &mut changes)? {
            Some(blank) if restarts < MAX_RESTARTS => {
                completion.blank.insert(blank);
                restarts += 1;
            }
            _ => break changes,
        }
    };
    let left_out: HashSet<_> = completion.blank.iter().chain(&changes.left_out).copied().collect();
    changes.data.retain(|(place, _)| !left_out.contains(place));
    for place in left_out {
        bad.stand_ins.remove(&place);
        bad.flawed.remove(&place);
        bad.hinders.insert(place);
    }
    bad.leaves_doubt |= changes.keeps_fault || changes.data.iter().any(|(place, _)| bad.places.contains(place));
    bad.stand_ins.extend(changes.data);
    Ok(())
}

#[derive(Default)]
struct Changes {
    data: Vec<(usize, Vec<u8>)>,
    /// Pictures with nothing to refer to.
    left_out: Vec<usize>,
    /// That a picture stays as it is although something is wrong with it.
    keeps_fault: bool,
}

struct Completion<'a> {
    track: &'a Track,
    packets: &'a [Packet<'a>],
    segment: &'a Segment,
    options: &'a RepairOptions,
    /// Places of pictures that show next to nothing.
    blank: HashSet<usize>,
    searches: Searches,
}

impl Completion<'_> {
    /// Key pictures need no others, so that each can be looked at alone.
    fn find_blank_keys(&mut self, bad: &Bad) -> Result<()> {
        for (place, packet) in self.packets.iter().enumerate() {
            let is_judged = bad.places.contains(&place) && !bad.needed.contains(&place);
            if !is_judged || !packet.key || !is_key(self.track, packet) {
                continue;
            }
            let mut run = Run::start(self.track, self.options, &self.segment.prelude)?;
            run.decoder.share_searches(&self.searches);
            if run.accepts(packet)? == Answer::Bad
                && let Some(stand_in) = run.decoder.stand_in(packet)
                && stand_in.unknown > MOST_UNKNOWN
            {
                self.blank.insert(place);
            }
        }
        Ok(())
    }

    /// Goes through all pictures that stay. Returns the place of one that shows nothing, which should not have been among them.
    fn run(&self, bad: &Bad, empty: &HashSet<usize>, changes: &mut Changes) -> Result<Option<usize>> {
        let mut run = Run::start(self.track, self.options, &self.segment.prelude)?;
        run.decoder.share_searches(&self.searches);
        let mut unseen = Vec::new();
        for (place, packet) in self.packets.iter().enumerate() {
            let is_bad = bad.places.contains(&place);
            let is_left_out = self.blank.contains(&place) || bad.hinders.contains(&place);
            if is_left_out || is_bad && empty.contains(&place) {
                continue;
            }
            if packet.key && is_key(self.track, packet) {
                changes.left_out.append(&mut unseen);
            }
            let mut data = bad.stand_ins.get(&place).cloned();
            match run.decoder.references(&changed(packet, data.as_deref())) {
                References::Replaced(other) => data = Some(other),
                References::Missing if is_bad => {
                    changes.left_out.push(place);
                    continue;
                }
                References::Present | References::Missing => {}
            }
            let current = changed(packet, data.as_deref());
            if run.accepts(&current)? == Answer::Bad && !bad.needed.contains(&place) {
                match run.decoder.stand_in(&current) {
                    Some(stand_in) if stand_in.has_fault => {
                        if stand_in.unknown > MOST_UNKNOWN {
                            return Ok(Some(place));
                        }
                        data = Some(stand_in.data);
                    }
                    // nothing is wrong inside of it
                    Some(_) => {}
                    None => changes.keeps_fault = true,
                }
            }
            let most_unknown = if unseen.is_empty() {
                MOST_UNKNOWN
            } else {
                MOST_UNKNOWN_AGAIN
            };
            if is_bad && run.decoder.unknown_share().is_some_and(|share| share > most_unknown) {
                data = run.decoder.hidden(data.as_deref().unwrap_or(&packet.data)).or(data);
                unseen.push(place);
            } else {
                unseen.clear();
            }
            changes.data.extend(data.map(|data| (place, data)));
        }
        // no picture that is seen needs them
        changes.left_out.append(&mut unseen);
        Ok(None)
    }
}

fn changed<'a>(packet: &'a Packet<'_>, data: Option<&'a [u8]>) -> Packet<'a> {
    with_data(packet, data.unwrap_or(&packet.data))
}
