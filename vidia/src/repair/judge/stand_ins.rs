//! Keeping pictures behind a damaged one that others need, by keeping what can be read of it.
//!
//! A decoder that misses a picture cannot go on, but many of the pictures behind it do not use what is lost of it: those behind
//! the next predicted one when it was predicted from both sides, or behind a change of the scene. Which ones do is found by
//! decoding twice, with the lost part filled in two different ways.

use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
    hash::{DefaultHasher, Hash, Hasher},
};

use super::{Answer, Bad, Run, Segment, is_key, is_leading};
use crate::{
    codecs::{self, Prelude, Segmenter, Shade, StandIn, VideoDecoder},
    error::Result,
    media::{Packet, Plane, Track, VideoCodec},
    repair::{RepairOptions, losses::Doubts},
};

/// Packets of a group without a header that can be read. Each makes the search begin anew without it.
const MAX_UNREADABLE: usize = 6;
/// With more flawed pictures for every one brought back a gap is better.
const MAX_FLAWED_FOR_RESCUED: usize = 3;

/// A key packet that decodes and what follows up to the next one, without pictures that may use those before it.
struct Group {
    /// Places of the packets, in order.
    places: Vec<usize>,
    prelude: Prelude,
}

/// What becomes of the packets of a group that do not decode or show what was predicted from such.
#[derive(Default)]
struct Loss {
    stand_ins: BTreeMap<usize, StandIn>,
    /// Kept as they are, as others need them.
    flawed: HashSet<usize>,
    left_out: HashSet<usize>,
    /// Of these, the ones whose header cannot be read. They lead a decoder astray that has to go on to whole pictures.
    hinders: HashSet<usize>,
}

impl Loss {
    fn contains(&self, place: usize) -> bool {
        self.stand_ins.contains_key(&place) || self.flawed.contains(&place) || self.left_out.contains(&place)
    }
}

/// Takes back from `bad` what does not depend on the damage.
pub(super) fn rescue(
    track: &Track,
    packets: &[Packet<'_>],
    doubts: &Doubts,
    segment: &Segment,
    options: &RepairOptions,
    bad: &mut Bad,
) -> Result<()> {
    if track
        .video()
        .is_none_or(|video| !matches!(video.codec, VideoCodec::H264 | VideoCodec::Hevc))
        || bad.places.is_empty()
    {
        return Ok(());
    }
    let mut better = Bad {
        places: bad.places.clone(),
        ..Bad::default()
    };
    for group in groups(track, packets, doubts, segment, bad) {
        let judge = Judge {
            track,
            packets,
            doubts,
            options,
            group: &group,
        };
        if let Some(loss) = judge.loss(bad)? {
            better
                .places
                .retain(|&place| group.places.binary_search(&place).is_err() || loss.contains(place));
            better.stand_ins.extend(
                loss.stand_ins
                    .into_iter()
                    .map(|(place, stand_in)| (place, stand_in.data)),
            );
            better.flawed.extend(loss.flawed);
            better.hinders.extend(loss.hinders);
        }
    }
    if better.places.len() < bad.places.len() && decodes(track, packets, segment, options, &better)? {
        better.needed = better.flawed.iter().chain(better.stand_ins.keys()).copied().collect();
        *bad = better;
    }
    Ok(())
}

fn groups(track: &Track, packets: &[Packet<'_>], doubts: &Doubts, segment: &Segment, bad: &Bad) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    let mut segmenter = Segmenter::new(track).splitting_open_groups();
    if let Some(packet) = segment.prelude.packet(track) {
        segmenter.observe(&packet);
    }
    let mut is_open = false;
    let mut key_time = None;
    let mut is_behind_key = false;
    for (place, packet) in packets.iter().enumerate() {
        let known = segmenter.known();
        segmenter.observe(packet);
        is_behind_key &= segmenter.is_leading(packet);
        let leads = is_behind_key || is_leading(packet, key_time);
        if packet.key {
            is_behind_key = true;
            key_time = packet.pts;
        }
        if packet.key && is_key(track, packet) {
            is_open = !bad.places.contains(&place);
            if is_open {
                groups.push(Group {
                    places: Vec::new(),
                    prelude: Prelude {
                        config: known.config.or_else(|| segment.prelude.config.clone()),
                        data: [segment.prelude.data.as_slice(), &known.data].concat(),
                    },
                });
            }
        }
        is_open &= !doubts.behind_loss.contains(&packet.offset);
        if let Some(group) = groups.last_mut().filter(|_| is_open && !leads) {
            group.places.push(place);
        }
    }
    groups.retain(|group| group.places.iter().any(|place| bad.places.contains(place)));
    groups
}

/// Whether one decoder takes everything that stays.
fn decodes(
    track: &Track,
    packets: &[Packet<'_>],
    segment: &Segment,
    options: &RepairOptions,
    bad: &Bad,
) -> Result<bool> {
    let mut run = Run::start(track, options, &segment.prelude)?;
    for (place, packet) in packets.iter().enumerate() {
        let answer = match bad.stand_ins.get(&place) {
            Some(data) => run.accepts(&with_data(packet, data))?,
            None if bad.is_left_out(place) => continue,
            None => run.accepts(packet)?,
        };
        if answer != Answer::Good {
            return Ok(false);
        }
    }
    Ok(run.accepts_end()? == Answer::Good)
}

pub(super) fn with_data<'a>(packet: &Packet<'_>, data: &'a [u8]) -> Packet<'a> {
    Packet {
        track: packet.track,
        offset: packet.offset,
        pts: packet.pts,
        dts: packet.dts,
        key: packet.key,
        new_config: packet.new_config.clone(),
        data: Cow::Borrowed(data),
    }
}

struct Judge<'a> {
    track: &'a Track,
    packets: &'a [Packet<'a>],
    doubts: &'a Doubts,
    options: &'a RepairOptions,
    group: &'a Group,
}

impl Judge<'_> {
    /// The packets of the group with their places.
    fn members(&self) -> impl Iterator<Item = (usize, &Packet<'_>)> {
        let places = self.group.places.iter();
        places.filter_map(|&place| Some((place, self.packets.get(place)?)))
    }

    fn disposable(&self) -> HashSet<usize> {
        let mut segmenter = Segmenter::new(self.track).splitting_open_groups();
        let is_disposable = |(place, packet)| {
            segmenter.observe(packet);
            segmenter.is_disposable(packet).then_some(place)
        };
        self.members().filter_map(is_disposable).collect()
    }

    /// `None` when it is no better than leaving out everything that is bad.
    fn loss(&self, bad: &Bad) -> Result<Option<Loss>> {
        let disposable = self.disposable();
        let Some(mut loss) = self.failing(&disposable)? else {
            return Ok(None);
        };
        let is_rescuable = |place: &usize| bad.places.contains(place) && !loss.contains(*place);
        if !self.group.places.iter().any(is_rescuable) {
            return Ok(None);
        }
        if !loss.stand_ins.is_empty() {
            for place in self.dependent(&loss)? {
                if disposable.contains(&place) {
                    loss.left_out.insert(place);
                } else {
                    loss.flawed.insert(place);
                }
            }
        }
        Ok(self.worthwhile(loss, bad))
    }

    /// The packets that fail themselves, whatever comes before them, and those behind the first one that nothing can replace. `None`
    /// when the decoder gave up.
    fn failing(&self, disposable: &HashSet<usize>) -> Result<Option<Loss>> {
        let mut unreadable = HashSet::new();
        let end = 'search: loop {
            let mut run = Run::start(self.track, self.options, &self.group.prelude)?;
            let mut loss = Loss::default();
            let mut last: Option<(usize, &Packet<'_>)> = None;
            for (place, packet) in self.members() {
                if unreadable.contains(&place) {
                    loss.left_out.insert(place);
                    loss.hinders.insert(place);
                    last = None;
                    continue;
                }
                let failing = match run.accepts(packet)? {
                    Answer::Good if self.doubts.damaged.contains(&packet.offset) => Some((place, packet)),
                    Answer::Good => None,
                    Answer::Bad => Some((place, packet)),
                    Answer::LastWasBad => last,
                    Answer::Unknown => return Ok(None),
                };
                last = Some((place, packet));
                let Some((failing, packet)) = failing else { continue };
                // what is only made up could not be told from the rest
                let stand_in = run.decoder.stand_in(packet).filter(|stand_in| stand_in.unknown == 0.0);
                // nothing is wrong inside of it, so it lacks a picture that was left out in front of it
                let is_whole = stand_in.as_ref().is_some_and(|stand_in| !stand_in.has_fault);
                let missed = unreadable.iter().copied().filter(|&place| place < failing).max();
                if let Some(missed) = missed
                    && is_whole
                    && !self.doubts.damaged.contains(&packet.offset)
                {
                    break 'search missed;
                }
                match stand_in {
                    Some(_) if disposable.contains(&failing) => {
                        loss.left_out.insert(failing);
                    }
                    Some(stand_in) => {
                        loss.stand_ins.insert(failing, stand_in);
                    }
                    None if unreadable.len() < MAX_UNREADABLE => {
                        // what it made of it may have led the decoder astray
                        unreadable.insert(failing);
                        continue 'search;
                    }
                    None => break 'search failing,
                }
            }
            if let (Answer::LastWasBad, Some((place, _))) = (run.accepts_end()?, last) {
                loss.left_out.insert(place);
            }
            return Ok(Some(loss));
        };
        let shorter = Group {
            places: self.group.places.iter().copied().filter(|&place| place < end).collect(),
            prelude: self.group.prelude.clone(),
        };
        let behind = self.group.places.iter().copied().filter(|&place| place >= end);
        let loss = Judge {
            group: &shorter,
            ..*self
        }
        .failing(disposable)?;
        Ok(loss.map(|mut loss| {
            loss.left_out.extend(behind);
            loss
        }))
    }

    /// Places of the packets that stay and whose pictures look different with other samples in the lost ones.
    fn dependent(&self, loss: &Loss) -> Result<Vec<usize>> {
        let dark = self.pictures(loss, Shade::Dark)?;
        let bright = self.pictures(loss, Shade::Bright)?;
        let differs = |place: &usize| dark.get(place).is_none_or(|picture| bright.get(place) != Some(picture));
        let kept = self.group.places.iter().copied().filter(|&place| !loss.contains(place));
        Ok(kept.filter(differs).collect())
    }

    /// A digest of each picture by the place of its packet.
    fn pictures(&self, loss: &Loss, shade: Shade) -> Result<BTreeMap<usize, u64>> {
        let mut decoder = codecs::open(self.track, self.options.limits, self.options.control.flag())?;
        if let Some(packet) = self.group.prelude.packet(self.track) {
            let _known = decoder.send(&packet);
        }
        let mut pictures = BTreeMap::new();
        for (place, packet) in self.members().filter(|(place, _)| !loss.left_out.contains(place)) {
            self.options.control.check()?;
            let stand_in = loss.stand_ins.get(&place);
            let mut packet = with_data(packet, stand_in.map_or(&packet.data, |stand_in| &stand_in.data));
            packet.pts = i64::try_from(place).ok();
            if let Some(stand_in) = stand_in {
                decoder.shade_next(shade, &stand_in.empty);
            }
            let _decoded = decoder.send(&packet);
            pictures.extend(digests(&mut *decoder));
        }
        let _decoded = decoder.flush();
        pictures.extend(digests(&mut *decoder));
        Ok(pictures)
    }

    /// Leaves out what nothing behind it needs, `None` when hardly anything is won.
    fn worthwhile(&self, mut loss: Loss, bad: &Bad) -> Option<Loss> {
        let is_rescued = |place: &usize| bad.places.contains(place) && !loss.contains(*place);
        let rescued: Vec<_> = self.group.places.iter().copied().filter(is_rescued).collect();
        let last = *rescued.last()?;
        let unneeded = loss.stand_ins.split_off(&last).into_keys();
        loss.left_out
            .extend(unneeded.chain(loss.flawed.extract_if(|&place| place > last)));
        (loss.stand_ins.len() + loss.flawed.len() <= rescued.len() * MAX_FLAWED_FOR_RESCUED).then_some(loss)
    }
}

/// The frames that are ready, with what stands in for their times.
fn digests(decoder: &mut dyn VideoDecoder) -> impl Iterator<Item = (usize, u64)> {
    std::iter::from_fn(|| decoder.receive()).filter_map(|frame| {
        let mut hasher = DefaultHasher::new();
        for plane in &frame.planes {
            match plane {
                Plane::U8(samples) => samples.hash(&mut hasher),
                Plane::U16(samples) => samples.hash(&mut hasher),
            }
        }
        Some((usize::try_from(frame.pts?).ok()?, hasher.finish()))
    })
}

#[cfg(all(feature = "h264", feature = "hevc", feature = "mp4"))]
#[cfg(test)]
mod tests {
    use std::{collections::HashMap, fs, path::Path};

    use super::*;
    use crate::{Cancel, Limits, containers};

    const DISTANCE: usize = 3;

    /// Pictures of the packets, the one at `place` with other data and filled with `shade`.
    fn pictures(
        track: &Track,
        packets: &[Packet<'_>],
        replaced: Option<(usize, &StandIn, Option<Shade>)>,
    ) -> HashMap<Option<i64>, [Plane; 3]> {
        let mut decoder = codecs::open(track, Limits::default(), &Cancel::default()).unwrap();
        let mut pictures = HashMap::new();
        for (place, packet) in packets.iter().enumerate() {
            let data = replaced.filter(|&(at, ..)| at == place);
            if let Some(shade) = data.and_then(|(_, _, shade)| shade) {
                decoder.shade_next(
                    shade,
                    &replaced.map_or(Vec::new(), |(_, stand_in, _)| stand_in.empty.clone()),
                );
            }
            let packet = with_data(packet, data.map_or(&packet.data, |(_, stand_in, _)| &stand_in.data));
            decoder.send(&packet).unwrap();
            pictures.extend(std::iter::from_fn(|| decoder.receive()).map(|frame| (frame.pts, frame.planes)));
        }
        decoder.flush().unwrap();
        pictures.extend(std::iter::from_fn(|| decoder.receive()).map(|frame| (frame.pts, frame.planes)));
        pictures
    }

    /// Counts the replaced packets of a file, those of them that keep a part, and the pictures that depend on none.
    fn replace_some(path: &Path) -> [usize; 3] {
        let data = fs::read(path).unwrap();
        let mut demuxer = containers::open(&data, Limits::default(), &Cancel::default()).unwrap();
        let track = demuxer.info().tracks[0].clone();
        let packets: Vec<_> = std::iter::from_fn(|| demuxer.next_packet().unwrap()).collect();
        let original = pictures(&track, &packets, None);
        let mut checker = codecs::open(&track, Limits::default(), &Cancel::default()).unwrap();
        checker.only_check();
        let mut counts = [0; 3];
        for (place, packet) in packets.iter().enumerate() {
            let mut damaged = packet.data.to_vec();
            if place % 2 == 0 {
                let end = damaged.len() * 3 / 4;
                damaged[end..].fill(0x55);
            }
            let damaged = with_data(packet, &damaged);
            let _faulty = checker.send(&damaged);
            let stand_in = checker.stand_in(&damaged).filter(|stand_in| stand_in.unknown == 0.0);
            let Some(stand_in) = stand_in.filter(|_| place % DISTANCE == 1) else {
                continue;
            };
            let with = |shade| pictures(&track, &packets, Some((place, &stand_in, shade)));
            let [plain, dark, bright] = [None, Some(Shade::Dark), Some(Shade::Bright)].map(with);
            assert_eq!(plain.len(), original.len(), "{} {place}", path.display());
            assert_ne!(dark[&packet.pts], bright[&packet.pts]);
            for (time, picture) in original.iter().filter(|(time, _)| dark[time] == bright[time]) {
                assert!(plain[time] == *picture, "{} {place} {time:?}", path.display());
                counts[2] += 1;
            }
            counts[0] += 1;
            counts[1] += usize::from(stand_in.empty != [0]);
        }
        counts
    }

    #[test]
    fn what_does_not_depend_on_a_replaced_picture_is_told_from_the_rest() {
        let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
        for codec in ["h264", "hevc"] {
            let files = fs::read_dir(corpus.join(codec))
                .unwrap()
                .map(|entry| entry.unwrap().path());
            let films = files.filter(|path| path.extension().is_some_and(|extension| extension == "mp4"));
            let counts = films.map(|path| replace_some(&path));
            let [replaced, partly, independent] = counts.fold([0; 3], |all, more| {
                std::array::from_fn(|index| all[index] + more[index])
            });
            assert!(
                partly > 0 && independent > replaced,
                "{codec} {replaced} {partly} {independent}"
            );
        }
    }
}
