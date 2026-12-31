//! Finding the pictures of a track that decode without errors.

mod beginning;
mod blank;
mod complete;
mod stand_ins;

use std::{
    collections::{BTreeMap, HashSet},
    ops::Range,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
};

use self::beginning::{beginning, has_whole_beginning, shows_nothing, stands_alone};
use super::{
    RepairOptions,
    losses::Doubts,
    salvage::{Judgement, name},
};
use crate::{
    check::{self, ProblemKind, Report},
    codecs::{self, Prelude, Segmenter, VideoDecoder, parameters},
    control::{Stage, Unit},
    error::{Error, Result},
    media::{Packet, Track, VideoCodec},
};

/// Every round leaves out what the round before made undecodable; real damage settles in one or two.
const MAX_ROUNDS: usize = 8;
/// Share of a picture that nothing tells, above which there is nothing left to recognize in it.
const MOST_UNKNOWN: f64 = 0.7;
const MAX_SACRIFICED_SECONDS: f64 = 10.0;

/// Packets that decode without knowing anything of those before them.
struct Segment {
    packets: Range<usize>,
    prelude: Prelude,
    is_suspicious: bool,
    /// Another one begins behind it.
    is_followed: bool,
}

/// What the checker found wrong, as offsets in the file.
#[derive(Default)]
struct Suspicions {
    offsets: Vec<u64>,
}

impl Suspicions {
    fn new(track: &Track, report: &Report) -> Self {
        let problems = report.problems.iter();
        let mut offsets: Vec<_> = problems
            .filter(|problem| problem.kind == ProblemKind::Video && problem.track.is_none_or(|id| id == track.id))
            .filter_map(|problem| problem.offset)
            .collect();
        offsets.sort_unstable();
        Self { offsets }
    }

    fn count_in(&self, packet: &Packet<'_>) -> usize {
        let end = packet.offset + packet.data.len() as u64;
        let from = self.offsets.partition_point(|&offset| offset < packet.offset);
        let to = self.offsets.partition_point(|&offset| offset <= end);
        to - from
    }
}

/// Without a report about these packets all of them are decoded.
pub(super) fn judge(
    track: &Track,
    packets: &[Packet<'_>],
    doubts: &Doubts,
    report: Option<&Report>,
    options: &RepairOptions,
    share: f64,
) -> Result<Judgement> {
    let keep_all = |verified| Judgement {
        fates: packets.iter().map(|packet| (name(packet), Some(packet.key))).collect(),
        kept: packets.len() as u64,
        verified,
        ..Judgement::default()
    };
    match codecs::open(track, options.limits, options.control.flag()) {
        Ok(_) => {}
        Err(Error::Unsupported(_) | Error::LimitExceeded { .. }) => return Ok(keep_all(false)),
        Err(error) => return Err(error),
    }
    let segments = segments(track, packets, doubts, report);
    let empty = without_picture(track, packets);
    let suspicious = segments.iter().filter(|segment| segment.is_suspicious);
    let total = suspicious.map(|segment| segment.packets.len() as u64).sum();
    let meter = options.control.stage(Stage::Decoding, Unit::Pictures, total, share);
    let next = AtomicUsize::new(0);
    let work = || {
        let mut found = Vec::new();
        while let Some(segment) = segments.get(next.fetch_add(1, Ordering::Relaxed)) {
            let packets = packets.get(segment.packets.clone()).unwrap_or_default();
            let bad = if segment.is_suspicious {
                let mut bad = bad_packets(track, packets, doubts, segment, options)?;
                if let Some(bad) = bad.as_mut() {
                    stand_ins::rescue(track, packets, doubts, segment, options, bad)?;
                    if !options.only_whole {
                        let is_empty = |packet: &Packet<'_>| empty.contains(&name(packet));
                        let empty = packets.iter().enumerate().filter(|(_, packet)| is_empty(packet));
                        let empty = empty.map(|(place, _)| place).collect();
                        complete::complete(track, packets, segment, options, &empty, bad)?;
                    }
                }
                meter.add(packets.len() as u64);
                bad
            } else {
                Some(Bad::default())
            };
            found.push((segment, bad));
        }
        Ok::<_, Error>(found)
    };
    let helpers = options.threads.borrow_all();
    let mut judged = thread::scope(|scope| {
        let workers: Vec<_> = (0..helpers.count).map(|_| scope.spawn(work)).collect();
        let mut found = work()?;
        for worker in workers {
            found.extend(worker.join().map_err(|_| Error::Cancelled)??);
        }
        Ok::<_, Error>(found)
    })?;

    let mut judgement = Judgement {
        verified: true,
        ..Judgement::default()
    };
    if !options.only_whole {
        judged.sort_unstable_by_key(|(segment, _)| segment.packets.start);
        let stays = |segment: &Segment, bad: &Bad, place: usize| {
            let packet = packets.get(segment.packets.start + place);
            !bad.is_left_out(place)
                || !bad.hinders.contains(&place) && packet.is_some_and(|packet| !empty.contains(&name(packet)))
        };
        drop(helpers);
        blank::leave_out(track, packets, &mut judged, options, stays)?;
    }
    for (segment, bad) in judged {
        let range = segment.packets.clone();
        judgement.verified &= bad.as_ref().is_some_and(|bad| !bad.leaves_doubt);
        let bad = bad.unwrap_or_default();
        for (place, packet) in packets.get(range).unwrap_or_default().iter().enumerate() {
            let is_whole = !bad.places.contains(&place);
            *(if is_whole {
                &mut judgement.kept
            } else {
                &mut judgement.lost
            }) += 1;
            let is_unproven = bad.is_left_out(place);
            let stays =
                !is_unproven || !options.only_whole && !bad.hinders.contains(&place) && !empty.contains(&name(packet));
            if stays && !is_whole {
                judgement.verified &= !is_unproven;
                judgement.flawed.insert(name(packet));
            }
            judgement.fates.insert(name(packet), stays.then_some(packet.key));
            let stand_in = bad.stand_ins.get(&place).cloned();
            judgement.stand_ins.extend(stand_in.map(|data| (name(packet), data)));
        }
    }
    leave_out_before_key(track, packets, &mut judgement);
    let is_seen = report.is_some_and(|report| report.frames > 0);
    if !is_seen && shows_nothing(track, packets, &judgement, options)? {
        return Ok(Judgement {
            fates: packets.iter().map(|packet| (name(packet), None)).collect(),
            lost: packets.len() as u64,
            ..Judgement::default()
        });
    }
    judgement.beginning = beginning(track, packets, &judgement);
    // the settings may be damaged themselves, which was no fault of the packets behind them
    if let Some(beginning) = &judgement.beginning
        && !has_whole_beginning(track, beginning, options)?
    {
        if stands_alone(track, packets, &judgement, options)? {
            judgement.beginning = None;
        } else {
            judgement.verified = false;
        }
    }
    Ok(judgement)
}

/// Packets in which damage left nothing that a decoder could show.
fn without_picture(track: &Track, packets: &[Packet<'_>]) -> HashSet<super::salvage::Name> {
    let mut segmenter = Segmenter::new(track);
    let is_empty = |packet: &&Packet<'_>| {
        segmenter.observe(packet);
        check::is_wiped(track, packet) || !segmenter.may_hold_picture(packet)
    };
    packets.iter().filter(is_empty).map(name).collect()
}

/// Damaged pictures in front of the first key picture show nothing but grey.
fn leave_out_before_key(track: &Track, packets: &[Packet<'_>], judgement: &mut Judgement) {
    let stays = |packet: &&Packet<'_>| judgement.fate(packet).is_some();
    let is_start =
        |packet: &Packet<'_>| !judgement.flawed.contains(&name(packet)) || packet.key && is_key(track, packet);
    let Some(start) = packets.iter().filter(stays).position(is_start) else {
        return;
    };
    let early: Vec<_> = packets.iter().filter(stays).take(start).map(name).collect();
    for name in early {
        judgement.fates.insert(name, None);
        judgement.stand_ins.remove(&name);
        judgement.flawed.remove(&name);
    }
}

fn segments(track: &Track, packets: &[Packet<'_>], doubts: &Doubts, report: Option<&Report>) -> Vec<Segment> {
    let suspicions = report.map(|report| Suspicions::new(track, report)).unwrap_or_default();
    let mut segmenter = Segmenter::new(track);
    let mut segments: Vec<Segment> = Vec::new();
    let mut explained = 0;
    for (index, packet) in packets.iter().enumerate() {
        let prelude = segmenter.observe(packet);
        if prelude.is_some() || segments.is_empty() {
            segments.push(Segment {
                packets: index..index,
                prelude: prelude.unwrap_or_default(),
                is_suspicious: false,
                is_followed: false,
            });
        }
        if let Some(segment) = segments.last_mut() {
            segment.packets.end = index + 1;
            let problems = suspicions.count_in(packet);
            explained += problems;
            segment.is_suspicious |= problems > 0 || doubts.contains(packet.offset);
        }
    }
    // a problem outside all packets leaves every segment in doubt, as does a check that gave up
    let is_incomplete = |report: &Report| report.frames == 0 || !report.unsupported.is_empty();
    if explained < suspicions.offsets.len() || report.is_none_or(is_incomplete) {
        for segment in &mut segments {
            segment.is_suspicious = true;
        }
    }
    if segmenter.has_leading_pictures() {
        segments = join_behind_damage(segments);
    }
    if let Some((_, others)) = segments.split_last_mut() {
        for segment in others {
            segment.is_followed = true;
        }
    }
    segments
}

/// Pictures at the start of a segment may depend on the end of the one before, so both are judged together when one of
/// them is in doubt: without the other these pictures would be left out unseen.
fn join_behind_damage(segments: Vec<Segment>) -> Vec<Segment> {
    let mut joined: Vec<Segment> = Vec::new();
    let mut is_open = false;
    for segment in segments {
        let is_suspicious = segment.is_suspicious;
        match joined.last_mut() {
            Some(last) if is_open || is_suspicious => {
                last.packets.end = segment.packets.end;
                last.is_suspicious = true;
            }
            _ => joined.push(segment),
        }
        is_open = is_suspicious;
    }
    joined
}

struct Run<'t> {
    track: &'t Track,
    options: &'t RepairOptions,
    decoder: Box<dyn VideoDecoder + Send>,
    /// Where the packet decoded last lies in the file.
    last: Option<(u64, u64)>,
}

/// What a decoder says about a packet.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Answer {
    Good,
    Bad,
    /// The packet decoded before this one is bad, whose picture ended only here.
    LastWasBad,
    Unknown,
}

impl<'t> Run<'t> {
    fn start(track: &'t Track, options: &'t RepairOptions, prelude: &Prelude) -> Result<Self> {
        let mut run = Self {
            track,
            options,
            decoder: codecs::open(track, options.limits, options.control.flag())?,
            last: None,
        };
        run.decoder.only_check();
        if let Some(packet) = prelude.packet(track) {
            let _known = run.decoder.send(&packet);
        }
        Ok(run)
    }

    fn accepts(&mut self, packet: &Packet<'_>) -> Result<Answer> {
        self.options.control.check()?;
        if check::is_wiped(self.track, packet) {
            return Ok(Answer::Bad);
        }
        let result = self.decoder.send(packet);
        while self.decoder.skip() {}
        self.answer(result, packet)
    }

    /// Whether the last packet decodes to its end.
    fn accepts_end(&mut self) -> Result<Answer> {
        let result = self.decoder.flush();
        match result {
            Err(error) if self.is_of_last(&error, None) => Ok(Answer::LastWasBad),
            Err(Error::Cancelled) => Err(Error::Cancelled),
            _ => Ok(Answer::Good),
        }
    }

    fn is_of_last(&self, error: &Error, packet: Option<&Packet<'_>>) -> bool {
        self.last.is_some_and(|last| check::is_of_last(error, last, packet))
    }

    fn answer(&mut self, result: Result<()>, packet: &Packet<'_>) -> Result<Answer> {
        let answer = match result {
            Ok(()) => Answer::Good,
            Err(error) if self.is_of_last(&error, Some(packet)) => Answer::LastWasBad,
            Err(Error::Malformed { .. } | Error::Truncated { .. }) => Answer::Bad,
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(_) => Answer::Unknown,
        };
        self.last = Some(check::bytes_of(packet));
        Ok(answer)
    }

    fn restart(&mut self, prelude: &Prelude) -> Result<()> {
        *self = Self::start(self.track, self.options, prelude)?;
        Ok(())
    }
}

/// Places of the packets that have to go.
#[derive(Default)]
struct Bad {
    places: HashSet<usize>,
    /// Data that takes the place of some of them.
    stand_ins: BTreeMap<usize, Vec<u8>>,
    /// Those that stay nevertheless, as others need them.
    flawed: HashSet<usize>,
    /// Of both, those without which others would not be whole any more.
    needed: HashSet<usize>,
    /// Those without which the pictures behind them are known to be whole.
    hinders: HashSet<usize>,
    /// Some pictures of the rest may still not decode.
    leaves_doubt: bool,
}

impl Bad {
    fn is_left_out(&self, place: usize) -> bool {
        self.places.contains(&place) && !self.flawed.contains(&place) && !self.stand_ins.contains_key(&place)
    }
}

/// `None` when the decoder gave up.
fn bad_packets(
    track: &Track,
    packets: &[Packet<'_>],
    doubts: &Doubts,
    segment: &Segment,
    options: &RepairOptions,
) -> Result<Option<Bad>> {
    let find = |resumption| settle(track, packets, doubts, segment, (options, resumption));
    let Some(bad) = find(Resumption::Everywhere)? else {
        return Ok(None);
    };
    if !bad.leaves_doubt {
        return Ok(Some(bad));
    }
    if goes_on_without_errors(track, packets, segment, options, &bad)? {
        return Ok(Some(Bad {
            leaves_doubt: false,
            ..bad
        }));
    }
    find(Resumption::WhereItPays)
}

/// Whether one decoder takes everything that stays, over all the gaps.
fn goes_on_without_errors(
    track: &Track,
    packets: &[Packet<'_>],
    segment: &Segment,
    options: &RepairOptions,
    bad: &Bad,
) -> Result<bool> {
    let mut run = Run::start(track, options, &segment.prelude)?;
    for (place, packet) in packets.iter().enumerate() {
        if !bad.places.contains(&place) && run.accepts(packet)? != Answer::Good {
            return Ok(false);
        }
    }
    Ok(run.accepts_end()? == Answer::Good)
}

/// At which of the key packets behind a lost picture decoding goes on, where it is not sure that this works.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Resumption {
    Everywhere,
    WhereItPays,
}

/// Finds bad packets until no more come up.
fn settle(
    track: &Track,
    packets: &[Packet<'_>],
    doubts: &Doubts,
    segment: &Segment,
    (options, resumption): (&RepairOptions, Resumption),
) -> Result<Option<Bad>> {
    let is_damaged = |(place, packet): (usize, &Packet<'_>)| doubts.damaged.contains(&packet.offset).then_some(place);
    let mut bad = Bad {
        places: packets.iter().enumerate().filter_map(is_damaged).collect(),
        ..Bad::default()
    };
    for _ in 0..MAX_ROUNDS {
        let before = bad.places.len();
        if !find_bad(track, packets, doubts, segment, (options, resumption), &mut bad)? {
            return Ok(None);
        }
        if bad.places.len() == before {
            return Ok(Some(bad));
        }
    }
    Ok(Some(Bad {
        places: (0..packets.len()).collect(),
        ..Bad::default()
    }))
}

/// Decodes the packets not known to be bad and adds those that fail, with everything predicted from them.
fn find_bad(
    track: &Track,
    packets: &[Packet<'_>],
    doubts: &Doubts,
    segment: &Segment,
    (options, resumption): (&RepairOptions, Resumption),
    bad: &mut Bad,
) -> Result<bool> {
    let prelude = &segment.prelude;
    // knows the pictures that are shown before a key picture of an open group, also where the container does not tell it
    let mut segmenter = Segmenter::new(track).splitting_open_groups();
    if let Some(packet) = prelude.packet(track) {
        segmenter.observe(&packet);
    }
    let mut run = Run::start(track, options, prelude)?;
    let starts = |packet: &Packet<'_>| packet.key && is_key(track, packet);
    // a decoder runs already unless this is the start of the track
    let mut is_running = segment.packets.start > 0;
    // set after a lost reference, until a key packet makes the pictures before it irrelevant
    let has_start = segment.is_followed || packets.iter().any(starts);
    let begins_late = packets.first().is_some_and(|first| !first.key) && has_start;
    let mut is_waiting = !is_running && begins_late;
    let mut key_time = None;
    let mut is_behind_key = false;
    let mut is_resumed = false;
    // place of the packet decoded last, and whether others need it
    let mut last: Option<(usize, bool)> = None;
    let end = packets.iter().filter_map(|packet| packet.pts).max();
    for (place, packet) in packets.iter().enumerate() {
        let known = segmenter.known();
        segmenter.observe(packet);
        is_behind_key &= segmenter.is_leading(packet);
        let leads = is_behind_key || is_leading(packet, key_time);
        is_waiting |= doubts.behind_loss.contains(&packet.offset) && (resumes_cleanly(track) || !starts(packet));
        if bad.places.contains(&place) {
            is_waiting |= !segmenter.is_disposable(packet) && !leads;
            continue;
        }
        let must_go = is_resumed && leads;
        let is_wanted = || resumption == Resumption::Everywhere || is_worth_resuming(track, packet, end);
        let starts_afresh = starts(packet) && (!is_running || is_wanted());
        if must_go || is_waiting && !starts_afresh {
            bad.places.insert(place);
            continue;
        }
        let resumes = is_waiting;
        if resumes {
            bad.leaves_doubt |= is_running && !resumes_cleanly(track);
            run.restart(&Prelude {
                config: known.config.or_else(|| prelude.config.clone()),
                data: [prelude.data.as_slice(), &known.data].concat(),
            })?;
            is_waiting = false;
        }
        let is_needed = !segmenter.is_disposable(packet) && !leads;
        match (run.accepts(packet)?, last) {
            (Answer::Good, _) => is_running = true,
            (Answer::LastWasBad, Some((before, was_needed))) => {
                bad.places.insert(before);
                if was_needed && !starts(packet) {
                    bad.places.insert(place);
                    is_waiting = true;
                }
            }
            (Answer::Bad | Answer::LastWasBad, _) => {
                bad.places.insert(place);
                is_waiting = is_needed;
            }
            (Answer::Unknown, _) => return Ok(false),
        }
        last = Some((place, is_needed));
        if starts(packet) {
            // pictures in front of a later key packet can use those behind this one
            is_resumed = resumes;
        }
        if packet.key {
            is_behind_key = true;
            key_time = packet.pts;
        }
    }
    if let (Answer::LastWasBad, Some((place, _))) = (run.accepts_end()?, last) {
        bad.places.insert(place);
    }
    Ok(true)
}

/// The container may call a packet a key packet whose data is something else, where its index does not fit.
fn is_key(track: &Track, packet: &Packet<'_>) -> bool {
    let test = track.video().and_then(|video| parameters::key_test(video.codec));
    test.is_none_or(|test| test(&packet.data))
}

/// Whether a decoder that is already running continues without errors at a key packet inside a segment.
fn resumes_cleanly(track: &Track) -> bool {
    track.video().is_none_or(|video| video.codec != VideoCodec::H264)
}

/// A few seconds are given up for a result without errors, more than that are not.
fn is_worth_resuming(track: &Track, packet: &Packet<'_>, end: Option<i64>) -> bool {
    let left = packet
        .pts
        .zip(end)
        .map(|(start, end)| track.time_base.seconds(end.saturating_sub(start)));
    resumes_cleanly(track) || left.is_none_or(|seconds| seconds > MAX_SACRIFICED_SECONDS)
}

/// Shown before the last key packet, so nothing after that one needs it.
fn is_leading(packet: &Packet<'_>, key_time: Option<i64>) -> bool {
    packet.pts.zip(key_time).is_some_and(|(time, key)| time < key)
}
