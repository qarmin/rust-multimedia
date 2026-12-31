//! Finding the pictures of a track that decode without errors.

use std::{
    collections::HashSet,
    ops::Range,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
};

use super::{
    RepairOptions,
    losses::Doubts,
    salvage::{Beginning, Judgement, name},
};
use crate::{
    check::{self, ProblemKind, Report},
    codecs::{self, Missing, Prelude, Restart, Segmenter, VideoDecoder, parameters},
    control::{Stage, Unit},
    error::{Error, Result},
    media::{Packet, Track, VideoCodec},
};

/// Every round leaves out what the round before made undecodable; real damage settles in one or two.
const MAX_ROUNDS: usize = 8;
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
        lost: 0,
        verified,
        beginning: None,
    };
    match codecs::open(track, options.limits, options.control.flag()) {
        Ok(_) => {}
        Err(Error::Unsupported(_) | Error::LimitExceeded { .. }) => return Ok(keep_all(false)),
        Err(error) => return Err(error),
    }
    let segments = segments(track, packets, doubts, report);
    let suspicious = segments.iter().filter(|segment| segment.is_suspicious);
    let total = suspicious.map(|segment| segment.packets.len() as u64).sum();
    let meter = options.control.stage(Stage::Decoding, Unit::Pictures, total, share);
    let next = AtomicUsize::new(0);
    let work = || {
        let mut found = Vec::new();
        while let Some(segment) = segments.get(next.fetch_add(1, Ordering::Relaxed)) {
            let packets = packets.get(segment.packets.clone()).unwrap_or_default();
            let bad = if segment.is_suspicious {
                let bad = bad_packets(track, packets, doubts, segment, options)?;
                meter.add(packets.len() as u64);
                bad
            } else {
                Some(Bad::default())
            };
            found.push((segment.packets.clone(), bad));
        }
        Ok::<_, Error>(found)
    };
    let helpers = options.threads.borrow_all();
    let judged = thread::scope(|scope| {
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
    for (range, bad) in judged {
        judgement.verified &= bad.as_ref().is_some_and(|bad| !bad.leaves_doubt);
        let bad = bad.unwrap_or_default().places;
        for (place, packet) in packets.get(range).unwrap_or_default().iter().enumerate() {
            let is_kept = options.keep_damaged || !bad.contains(&place);
            judgement.verified &= !(is_kept && bad.contains(&place));
            *(if is_kept {
                &mut judgement.kept
            } else {
                &mut judgement.lost
            }) += 1;
            judgement.fates.insert(name(packet), is_kept.then_some(packet.key));
        }
    }
    let is_seen = report.is_some_and(|report| report.frames > 0);
    if !is_seen && !options.keep_damaged && shows_nothing(track, packets, &judgement, options)? {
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

/// Whether no picture comes out of the packets that stay, which without any settings is no error of any of them.
fn shows_nothing(
    track: &Track,
    packets: &[Packet<'_>],
    judgement: &Judgement,
    options: &RepairOptions,
) -> Result<bool> {
    let mut decoder = Run::start(track, options, &Prelude::default())?.decoder;
    let mut kept = 0;
    let mut segmenter = Segmenter::new(track);
    for packet in packets {
        if judgement.fate(packet).is_none() {
            segmenter.observe(packet);
            continue;
        }
        options.control.check()?;
        if kept == 0
            && let Some(settings) = segmenter.known().packet(track)
        {
            let _known = decoder.send(&settings);
        }
        kept += 1;
        let _judged = decoder.send(packet);
        if decoder.skip() {
            return Ok(false);
        }
    }
    let _judged = decoder.flush();
    Ok(kept >= check::LEAST_WITH_A_PICTURE && !decoder.skip())
}

fn has_whole_beginning(track: &Track, beginning: &Beginning, options: &RepairOptions) -> Result<bool> {
    let mut run = Run::start(track, options, &Prelude::default())?;
    let packet = Packet {
        track: track.id,
        offset: beginning.offset,
        pts: None,
        dts: None,
        key: true,
        new_config: None,
        data: beginning.data.as_slice().into(),
    };
    Ok(run.accepts(&packet)? == Answer::Good)
}

/// Whether the packets that stay decode without any settings that were lost in front of them.
fn stands_alone(track: &Track, packets: &[Packet<'_>], judgement: &Judgement, options: &RepairOptions) -> Result<bool> {
    let mut run = Run::start(track, options, &Prelude::default())?;
    for packet in packets.iter().filter(|packet| judgement.fate(packet).is_some()) {
        if run.accepts(packet)? != Answer::Good {
            return Ok(false);
        }
    }
    Ok(run.accepts_end()? == Answer::Good)
}

/// The first packet that stays, when it has to take over settings that only the packets lost in front of it had.
fn beginning(track: &Track, packets: &[Packet<'_>], judgement: &Judgement) -> Option<Beginning> {
    if !track.codec_config.is_empty() {
        return None;
    }
    let mut segmenter = Segmenter::new(track);
    for packet in packets {
        if judgement.fate(packet).is_none() {
            segmenter.observe(packet);
            continue;
        }
        let settings = segmenter.known().data;
        if settings.is_empty() {
            return None;
        }
        let missing = Missing {
            data: &settings,
            ..Missing::default()
        };
        return Some(Beginning {
            offset: packet.offset,
            data: Restart::new(track).data(packet, missing)?,
        });
    }
    None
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
    /// Some pictures of the rest may still not decode.
    leaves_doubt: bool,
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
        leaves_doubt: false,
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
        leaves_doubt: false,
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
