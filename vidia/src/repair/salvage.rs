//! Choosing the packets of a readable container that go into the new file.

use std::collections::{HashMap, HashSet};

use super::{
    Method, RepairOptions, Repaired,
    finder::find_pictures,
    gaps::{Gaps, Moments},
    judge,
    losses::Doubts,
};
use crate::{
    check::{CheckOptions, ProblemKind, Report, is_wiped, sound::Sounds},
    codecs::Segmenter,
    containers::rewrite::{BoxedRewrite, Changes, Choice, Kept},
    error::{Error, Result},
    format::ContainerFormat,
    media::{Packet, Track, TrackKind, VideoCodec},
};

/// Offset of a packet and whether it is empty, as those are which repeat a picture: they lie where the next one begins.
pub(super) type Name = (u64, bool);

pub(super) fn name(packet: &Packet<'_>) -> Name {
    (packet.offset, packet.data.is_empty())
}

/// What was decided about the packets of one video track.
#[derive(Debug, Default)]
pub(super) struct Judgement {
    /// Whether the packets are kept, and as key packets.
    pub(super) fates: HashMap<Name, Option<bool>>,
    pub(super) kept: u64,
    pub(super) lost: u64,
    pub(super) verified: bool,
    pub(super) beginning: Option<Beginning>,
    /// Of the lost ones, those that stay as others need them. They have a fate as if they were kept.
    pub(super) flawed: HashSet<Name>,
    /// New data of some of these.
    pub(super) stand_ins: HashMap<Name, Vec<u8>>,
}

impl Judgement {
    /// Whether the packet is kept as a key packet, `None` for one that is not.
    pub(super) fn fate(&self, packet: &Packet<'_>) -> Option<bool> {
        self.fates.get(&name(packet)).copied().flatten()
    }
}

/// The first packet of a track in the new file, with settings that its own data does not have.
#[derive(Debug)]
pub(super) struct Beginning {
    pub(super) offset: u64,
    pub(super) data: Vec<u8>,
}

/// `None` when no whole picture is left, or no sound of a file without video.
pub(super) fn salvage<'a>(
    demuxer: BoxedRewrite<'a>,
    data: &'a [u8],
    method: Method,
    report: Option<&Report>,
    options: &RepairOptions,
) -> Result<Option<Repaired<'a>>> {
    let result = salvage_flawed(demuxer, data, method, report, options)?;
    Ok(result.filter(|result| !result.is_all_flawed()))
}

/// The same, but damaged pictures are enough.
pub(super) fn salvage_flawed<'a>(
    mut demuxer: BoxedRewrite<'a>,
    data: &'a [u8],
    method: Method,
    report: Option<&Report>,
    options: &RepairOptions,
) -> Result<Option<Repaired<'a>>> {
    // some of them tell what is wrong
    demuxer.verify_checksums(true);
    let is_relinked = demuxer.relink() | mend(&mut demuxer, data, options)?;
    let method = if is_relinked && method == Method::Rewritten {
        Method::Relinked
    } else {
        method
    };
    let tracks = demuxer.info().tracks.clone();
    let mut videos = tracks.iter().filter_map(Track::video);
    let has_unknown = videos.any(|video| is_unknown(video.codec));
    let share = 1.0 / tracks.len().max(1) as f64;
    let mut judged = Vec::new();
    let mut moments = Moments::default();
    for track in tracks
        .iter()
        .filter(|track| track.video().is_some_and(|video| !is_unknown(video.codec)))
    {
        let (packets, doubts) = read_track(&mut demuxer, data, track, method == Method::DescriptionRebuilt, options)?;
        let judgement = judge::judge(
            track,
            &packets,
            &doubts,
            report.filter(|_| !is_relinked),
            options,
            share,
        )?;
        moments.add_video(track, &packets, &doubts, &judgement);
        judged.push((track.id, judgement));
    }
    let kept = judged.iter().map(|(_, track)| track.kept).sum::<u64>();
    let flawed = judged.iter().map(|(_, track)| track.flawed.len() as u64).sum::<u64>();
    if !judged.is_empty() && kept + flawed == 0 {
        return Ok(None);
    }
    let is_sound_clean = |report: &Report| {
        !is_relinked
            && !has_broken_sound(report)
            && !report
                .problems
                .iter()
                .any(|problem| problem.kind == ProblemKind::Structure)
    };
    let broken = if report.is_some_and(is_sound_clean) {
        HashSet::new()
    } else {
        broken_sound(&mut demuxer, &tracks, options)?
    };
    let gaps = if options.keep_gaps || judged.is_empty() {
        Gaps::default()
    } else {
        add_sound(&mut demuxer, &tracks, &broken, &mut moments, options)?;
        moments.gaps()
    };
    let mut clocks = gaps.clocks(&tracks);
    let is_sound = |id: u32| {
        let track = tracks.iter().find(|track| track.id == id);
        track.is_some_and(|track| matches!(track.kind, TrackKind::Audio { .. }))
    };
    let mut other_packets = 0;
    let mut sound_lost = 0;
    // of video that cannot be decoded
    let mut wiped = 0;
    let choose = &mut |packet: &Packet<'_>| {
        let mut data = None;
        let earlier = clocks.earlier(packet);
        let key = if let Some((_, track)) = judged.iter().find(|(id, _)| *id == packet.track) {
            let beginning = track.beginning.as_ref().filter(|first| first.offset == packet.offset);
            data = beginning
                .map(|first| &first.data)
                .or_else(|| track.stand_ins.get(&name(packet)))
                .cloned();
            track.fate(packet)
        } else if broken.contains(&(packet.track, packet.offset)) || (packet.data.is_empty() && is_sound(packet.track))
        {
            sound_lost += 1;
            None
        } else if tracks
            .iter()
            .any(|track| track.id == packet.track && is_wiped(track, packet))
        {
            wiped += 1;
            None
        } else {
            other_packets += 1;
            Some(packet.key)
        };
        key.map_or(Choice::Leave, |key| {
            Choice::Keep(Kept {
                earlier,
                data,
                ..Kept::unchanged(key)
            })
        })
    };
    let mut parts = Vec::new();
    let mut sink = |part| {
        parts.push(part);
        Ok(())
    };
    let changes = Changes {
        // AVI has neither chapters nor times, and would leave out the silence in place of lost sound
        parts: if ContainerFormat::detect(data) == Some(ContainerFormat::Avi) {
            Vec::new()
        } else {
            gaps.parts()
        },
        ..Changes::default()
    };
    demuxer.rewrite(choose, &changes, &mut sink)?;
    let output = parts.into_iter().reduce(|mut output, part| {
        output.append(part);
        output
    });
    let Some(output) = output else { return Ok(None) };
    let has_sound = tracks.iter().any(|track| is_sound(track.id));
    let is_sound_known = method != Method::IndexRebuilt && (has_sound || !demuxer.may_lack_tracks());
    if judged.is_empty() && other_packets == 0 {
        return Ok(None);
    }
    let lost = wiped + judged.iter().map(|(_, track)| track.lost).sum::<u64>();
    let is_description_lost = matches!(method, Method::IndexRebuilt | Method::DescriptionRebuilt);
    let described: Option<u64> = tracks
        .iter()
        .filter(|track| track.video().is_some())
        .map(|track| track.packet_count)
        .sum();
    Ok(Some(Repaired {
        output,
        method,
        frames_kept: kept,
        frames_lost: lost,
        frames_flawed: flawed,
        time_taken_out: gaps.taken_out(),
        frames_described: described.filter(|&count| !is_description_lost && count > 0 && count >= kept + lost),
        other_packets,
        sound_lost: is_sound_known.then_some(sound_lost),
        has_guessed_settings: false,
        reference: None,
        verified: !has_unknown && judged.iter().all(|(_, track)| track.verified),
    }))
}

/// Looks for the pictures that the index should lead to and does not.
fn mend(demuxer: &mut BoxedRewrite<'_>, data: &[u8], options: &RepairOptions) -> Result<bool> {
    demuxer.mend(&mut |search| {
        let place = |offset: u64| usize::try_from(offset).unwrap_or(usize::MAX);
        let start = place(search.range.start);
        let part = data.get(start..place(search.range.end)).unwrap_or_default();
        let likely = search.likely.iter();
        let mut likely: Vec<_> = likely.filter_map(|&offset| place(offset).checked_sub(start)).collect();
        likely.sort_unstable();
        let found = find_pictures(search.track, part, &likely, options)?;
        options.control.check()?;
        let offset = |place: usize| (start + place) as u64;
        Ok(found
            .into_iter()
            .map(|range| offset(range.start)..offset(range.end))
            .collect())
    })
}

fn has_broken_sound(report: &Report) -> bool {
    report.problems.iter().any(|problem| problem.kind == ProblemKind::Sound)
}

/// Track and offset of the packets of sound that break the rules of their codec.
fn broken_sound(
    demuxer: &mut BoxedRewrite<'_>,
    tracks: &[Track],
    options: &RepairOptions,
) -> Result<HashSet<(u32, u64)>> {
    let check_options = CheckOptions::default();
    let mut sounds = Sounds::new(tracks, &check_options);
    let mut broken = HashSet::new();
    let mut damaged = HashSet::new();
    demuxer.rewind();
    loop {
        options.control.check()?;
        match demuxer.next_packet() {
            Ok(Some(packet)) => {
                if demuxer.is_last_damaged() {
                    damaged.insert((packet.track, packet.offset));
                }
                if let Some(track) = tracks.iter().find(|track| track.id == packet.track)
                    && let Some(offset) = sounds.check(&packet, track, &check_options)?
                {
                    broken.insert((packet.track, offset));
                }
            }
            Ok(None) => break,
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(_) => {}
        }
    }
    broken.retain(|&(track, _)| sounds.is_understood(track));
    broken.extend(damaged);
    Ok(broken)
}

/// The times of all packets of sound that stay.
fn add_sound(
    demuxer: &mut BoxedRewrite<'_>,
    tracks: &[Track],
    broken: &HashSet<(u32, u64)>,
    moments: &mut Moments,
    options: &RepairOptions,
) -> Result<()> {
    demuxer.rewind();
    loop {
        options.control.check()?;
        match demuxer.next_packet() {
            Ok(Some(packet)) => {
                let track = tracks.iter().find(|track| track.id == packet.track);
                if let Some(track) = track.filter(|track| matches!(track.kind, TrackKind::Audio { .. }))
                    && !packet.data.is_empty()
                    && !broken.contains(&(packet.track, packet.offset))
                {
                    moments.add_sound(track, &packet, demuxer.last_details().end);
                }
            }
            Ok(None) => return Ok(()),
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(_) => {}
        }
    }
}

/// Video that this library does not know is copied like any other track.
const fn is_unknown(codec: VideoCodec) -> bool {
    matches!(codec, VideoCodec::Other(_) | VideoCodec::Encrypted(_))
}

/// All readable packets of a track, whose data stays in the file, and those that are not to be trusted. `is_start_lost` tells
/// of damage in front of the first packet that the demuxer does not know about.
fn read_track<'a>(
    demuxer: &mut BoxedRewrite<'a>,
    data: &[u8],
    track: &Track,
    is_start_lost: bool,
    options: &RepairOptions,
) -> Result<(Vec<Packet<'a>>, Doubts)> {
    demuxer.rewind();
    let mut packets = Vec::new();
    let mut doubts = Doubts::default();
    let mut behind_errors = if is_start_lost { vec![0] } else { Vec::new() };
    loop {
        options.control.check()?;
        match demuxer.next_packet() {
            Ok(Some(packet)) if packet.track == track.id => {
                if demuxer.is_last_damaged() {
                    doubts.damaged.insert(packet.offset);
                }
                packets.push(packet);
            }
            Ok(None) => break,
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Ok(Some(_)) => {}
            Err(_) if behind_errors.last() == Some(&packets.len()) => {}
            Err(_) => behind_errors.push(packets.len()),
        }
    }
    let mut segmenter = Segmenter::new(track);
    for packet in &mut packets {
        packet.key |= segmenter.observe(packet).is_some();
    }
    doubts.add_losses(track, &packets, &behind_errors, data);
    doubts.add_damage(track, &packets, &behind_errors, data);
    doubts.add_wiped(track, &packets, &behind_errors, data, demuxer.has_padding());
    Ok((packets, doubts))
}

#[cfg(all(test, feature = "theora", feature = "ogg"))]
mod tests {
    use std::{borrow::Cow, fs, path::Path};

    use super::*;
    use crate::{Cancel, Limits, containers};

    #[test]
    fn a_repeated_picture_is_not_taken_for_the_one_behind_it() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/ogg/theora.ogv");
        let data = fs::read(path).unwrap();
        let mut demuxer = containers::open(&data, Limits::default(), &Cancel::default()).unwrap();
        let track = demuxer.info().tracks[0].clone();
        let key = demuxer.next_packet().unwrap().unwrap();
        assert!(key.key && !key.data.is_empty());
        let lost = Packet {
            offset: 0,
            data: Cow::Owned(vec![0; key.data.len()]),
            ..key.clone()
        };
        let repeated = Packet {
            key: false,
            data: Cow::Borrowed(&[]),
            ..key.clone()
        };
        let packets = [lost, repeated, key];
        let judgement = judge::judge(
            &track,
            &packets,
            &Doubts {
                damaged: HashSet::from([0]),
                ..Doubts::default()
            },
            None,
            &RepairOptions::default(),
            1.0,
        )
        .unwrap();
        assert_eq!(
            packets.each_ref().map(|packet| judgement.fate(packet)),
            [None, None, Some(true)]
        );
    }
}
