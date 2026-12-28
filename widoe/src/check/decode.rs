//! Decoding all pictures of a track, segments of it on several threads.

use std::{
    borrow::Cow,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    thread,
};

use super::{CheckOptions, Findings, Place, bytes_of, is_of_last};
use crate::{
    codecs::{self, Prelude, Segmenter},
    containers::Demuxer,
    control::{Control, Meter, Stage, Unit},
    error::{Error, Result},
    format::ContainerFormat,
    media::{Packet, Track},
    threads::Team,
    video_reader::display::{DisplayTimes, next_shown},
};

/// Packets read ahead for one segment. Most demuxers lend their data, so this bounds little more than descriptors.
const QUEUED_PACKETS: usize = 1024;
/// The same for demuxers that have to put packets together in memory; most groups of pictures are shorter.
const QUEUED_OWNED_PACKETS: usize = 256;
/// Memory all decoders of a track may take together, estimated from the frame size.
const DECODER_MEMORY: u64 = 2 << 30;
/// References, frames waiting for their turn and the picture being decoded, 1.5 to 3 bytes for each pixel.
const FRAMES_OF_A_DECODER: u64 = 24;
const BYTES_PER_PIXEL: u64 = 2;
/// The rest is for decoding again without what makes the first attempt fast, which only files with problems need.
const FIRST_ATTEMPT_SHARE: f64 = 0.95;

/// What a segment has to do with a packet.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Own,
    /// First packet of the next segment, which pictures of this one that follow it are predicted from as well.
    Borrowed,
}

type Queue<'a> = SyncSender<(Packet<'a>, Role)>;

struct Segment<'a> {
    number: usize,
    prelude: Prelude,
    packets: Receiver<(Packet<'a>, Role)>,
}

/// How the pictures of a track are shared out.
#[derive(Clone, Copy)]
struct Attempt {
    /// Segments decoded side by side.
    segments: usize,
    splits_open_groups: bool,
    /// Decoders with several threads merge faults of pictures they decode at the same time.
    exact: bool,
}

/// What the workers of a track share.
struct Crew<'a> {
    team: &'a Team<'a>,
    attempt: Attempt,
    /// Segments that are being decoded; where they are fewer than the threads, each decoder gets several.
    busy: AtomicUsize,
    stop: AtomicBool,
    meter: &'a Meter,
}

impl Crew<'_> {
    fn threads_of_a_decoder(&self) -> usize {
        if self.attempt.exact {
            return 1;
        }
        (self.team.grown() / self.busy.load(Ordering::Relaxed).max(1)).max(1)
    }
}

struct Outcome {
    number: usize,
    frames: u64,
    findings: Findings,
    /// Decoding met something unsupported; later segments of the track cannot be judged.
    gave_up: bool,
    is_exact: bool,
    /// A fault came out together with a packet of the next segment and may belong to either.
    is_doubtful: bool,
}

struct Verdict {
    frames: u64,
    findings: Findings,
    is_final: bool,
}

/// Returns the number of decoded pictures and what was wrong with them. Errors of the demuxer are left out, they were
/// found when the packets were read for the first time.
pub(super) fn check_track<'a>(
    demuxer: &mut (dyn Demuxer<'a> + Send + 'a),
    track: &Track,
    options: &CheckOptions,
    (control, count): (&Control, u64),
    format: Option<ContainerFormat>,
) -> Result<(u64, Findings)> {
    let mut findings = Findings::default();
    if let Err(error) = codecs::open(track, options.limits, options.control.flag()) {
        let place = Place {
            track: Some(track.id),
            ..Place::default()
        };
        findings.add(error, place, options.max_problems)?;
        return Ok((0, findings));
    }
    let team = Team::new(&options.threads);
    let segments = affordable_decoders(track);
    let attempt = Attempt {
        segments,
        splits_open_groups: segments > 1 && team.grown() > 1,
        exact: false,
    };
    let meter = control.stage(Stage::Decoding, Unit::Pictures, count, FIRST_ATTEMPT_SHARE);
    let verdict = check_segments(demuxer, (track, format), options, (attempt, &team, &meter))?;
    if verdict.is_final {
        return Ok((verdict.frames, verdict.findings));
    }
    drop(meter);
    demuxer.rewind();
    let attempt = Attempt {
        splits_open_groups: false,
        exact: true,
        ..attempt
    };
    let meter = control.stage(Stage::Decoding, Unit::Pictures, count, 1.0);
    let verdict = check_segments(demuxer, (track, format), options, (attempt, &team, &meter))?;
    Ok((verdict.frames, verdict.findings))
}

fn check_segments<'a>(
    demuxer: &mut (dyn Demuxer<'a> + Send + 'a),
    (track, format): (&Track, Option<ContainerFormat>),
    options: &CheckOptions,
    (attempt, team, meter): (Attempt, &Team<'_>, &Meter),
) -> Result<Verdict> {
    let mut segmenter = Segmenter::new(track);
    if attempt.splits_open_groups {
        segmenter = segmenter.splitting_open_groups();
    }
    let crew = Crew {
        team,
        attempt,
        busy: AtomicUsize::new(0),
        stop: AtomicBool::new(false),
        meter,
    };
    let (queue, segments) = sync_channel::<Segment<'a>>(team.grown());
    let segments = Mutex::new(segments);
    let mut outcomes = thread::scope(|scope| {
        let (segments, crew) = (&segments, &crew);
        let mut workers = Vec::new();
        let mut hire = || {
            while workers.len() < team.grown().min(attempt.segments) {
                workers.push(scope.spawn(move || work(segments, track, options, crew)));
            }
        };
        hire();
        let wants_more = || !options.control.is_cancelled() && !crew.stop.load(Ordering::Relaxed);
        let mut display = format.and_then(|format| DisplayTimes::new(track, format));
        let mut next_packet = || next_shown(demuxer, track.id, &mut display, options.control.flag());
        distribute(&mut next_packet, &mut segmenter, &wants_more, &mut |segment| {
            hire();
            queue.send(segment).is_ok()
        });
        drop(queue);
        let mut outcomes = Vec::new();
        for worker in workers {
            // decoders catch their panics, so a worker that dies is a bug that must not pass for a good file
            outcomes.extend(worker.join().map_err(|_| Error::Cancelled)??);
        }
        Ok::<_, Error>(outcomes)
    })?;
    meter.check()?;
    outcomes.sort_by_key(|outcome| outcome.number);
    let mut verdict = Verdict {
        frames: 0,
        findings: Findings::default(),
        is_final: true,
    };
    let cuts_groups = attempt.splits_open_groups && segmenter.has_open_groups();
    for outcome in outcomes {
        let has_findings = outcome.findings.count > 0 || !outcome.findings.unsupported.is_empty();
        let is_vague = has_findings && (cuts_groups || !outcome.is_exact && !options.stop_early);
        if is_vague || outcome.is_doubtful {
            verdict.is_final = false;
        }
        verdict.frames += outcome.frames;
        verdict.findings.append(outcome.findings, options.max_problems);
        if outcome.gave_up {
            break;
        }
    }
    Ok(verdict)
}

fn affordable_decoders(track: &Track) -> usize {
    let pixels = track
        .video()
        .map_or(0, |video| u64::from(video.width) * u64::from(video.height));
    let affordable = DECODER_MEMORY / (pixels * FRAMES_OF_A_DECODER * BYTES_PER_PIXEL).max(1);
    usize::try_from(affordable).unwrap_or(usize::MAX).max(1)
}

/// Reads the track and hands over its segments, as long as they are taken and more is wanted.
fn distribute<'a>(
    next_packet: &mut dyn FnMut() -> Result<Option<Packet<'a>>>,
    segmenter: &mut Segmenter,
    wants_more: &dyn Fn() -> bool,
    hand_over: &mut dyn FnMut(Segment<'a>) -> bool,
) {
    let mut current: Option<Queue<'a>> = None;
    // the segment before, and the start of the current one until a picture of the former needs it
    let mut previous: Option<(Queue<'a>, Option<Packet<'a>>)> = None;
    let mut number = 0;
    while wants_more() {
        let packet = match next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => return,
            Err(_) => continue,
        };
        let prelude = segmenter.observe(&packet);
        if prelude.is_some() || current.is_none() {
            let (sender, packets) = sync_channel(match packet.data {
                Cow::Borrowed(_) => QUEUED_PACKETS,
                Cow::Owned(_) => QUEUED_OWNED_PACKETS,
            });
            let segment = Segment {
                number,
                prelude: prelude.unwrap_or_default(),
                packets,
            };
            number += 1;
            // Ends the previous segment, whose worker may be the one that has to take this one. Where that segment still
            // waits for packets, its worker is not the only one or the queue has room.
            previous = current
                .replace(sender)
                .filter(|_| segmenter.has_leading_pictures())
                .map(|sender| (sender, Some(packet.clone())));
            if !hand_over(segment) {
                return;
            }
        } else if segmenter.is_leading(&packet)
            && let Some((sender, start)) = &mut previous
        {
            if let Some(start) = start.take() {
                let _ended = sender.send((start, Role::Borrowed));
            }
            let _ended = sender.send((packet, Role::Own));
            continue;
        } else if !packet.data.is_empty() {
            // empty packets fill the time in AVI, even in front of leading pictures
            previous = None;
        }
        if let Some(sender) = &current
            && sender.send((packet, Role::Own)).is_err()
        {
            // the worker gave up on this segment, the next one may still be fine
            current = Some(sync_channel(0).0);
        }
    }
}

fn work(
    segments: &Mutex<Receiver<Segment<'_>>>,
    track: &Track,
    options: &CheckOptions,
    crew: &Crew<'_>,
) -> Result<Vec<Outcome>> {
    let mut outcomes = Vec::new();
    let mut failure = None;
    loop {
        let next = segments.lock().unwrap_or_else(PoisonError::into_inner).recv();
        let Ok(segment) = next else {
            return failure.map_or(Ok(outcomes), Err);
        };
        crew.busy.fetch_add(1, Ordering::Relaxed);
        let result = check_segment(&segment, track, options, crew);
        crew.busy.fetch_sub(1, Ordering::Relaxed);
        let outcome = match result {
            Ok(outcome) => outcome,
            // goes on taking segments, or the thread that hands them out would wait forever
            Err(error) => {
                failure = Some(error);
                continue;
            }
        };
        if outcome.gave_up || options.stop_early && outcome.findings.count > 0 {
            crew.stop.store(true, Ordering::Relaxed);
        }
        outcomes.push(outcome);
    }
}

fn check_segment(segment: &Segment<'_>, track: &Track, options: &CheckOptions, crew: &Crew<'_>) -> Result<Outcome> {
    let mut outcome = Outcome {
        number: segment.number,
        frames: 0,
        findings: Findings::default(),
        gave_up: false,
        is_exact: true,
        is_doubtful: false,
    };
    let mut decoder = codecs::open(track, options.limits, options.control.flag())?;
    decoder.only_check();
    let mut threads = crew.threads_of_a_decoder();
    decoder.set_threads(threads);
    outcome.is_exact &= threads == 1;
    if let Some(prelude) = segment.prelude.packet(track) {
        // errors in here were already reported by the segment the parameter sets come from
        let _known = decoder.send(&prelude);
    }
    let record = |outcome: &mut Outcome, error: Error, place: Place| {
        let is_damage = matches!(error, Error::Malformed { .. } | Error::Truncated { .. });
        outcome.findings.add(error, place, options.max_problems)?;
        outcome.gave_up |= !is_damage;
        Ok::<_, Error>(())
    };
    let mut borrowed = 0;
    let mut last: Option<((u64, u64), Role, Place)> = None;
    for (packet, role) in &segment.packets {
        crew.meter.check()?;
        let share = crew.threads_of_a_decoder();
        if share != threads {
            threads = share;
            decoder.set_threads(threads);
            outcome.is_exact &= threads == 1;
        }
        borrowed += u64::from(role == Role::Borrowed);
        if let Err(error) = decoder.send(&packet) {
            let own = (role, Place::in_video(&packet, track.time_base));
            let before = last.filter(|&(data, ..)| is_of_last(&error, data, Some(&packet)));
            let (role, place) = before.map_or(own, |(_, role, place)| (role, place));
            match role {
                Role::Own => record(&mut outcome, error, place)?,
                // decoders with several threads tell of faults later, so it may be one of the pictures before
                Role::Borrowed => outcome.is_doubtful |= !outcome.is_exact,
            }
        }
        if role == Role::Own {
            crew.meter.add(1);
        }
        last = Some((bytes_of(&packet), role, Place::in_video(&packet, track.time_base)));
        while decoder.skip() {
            outcome.frames += 1;
        }
        let is_enough = options.stop_early && outcome.findings.count > 0;
        if outcome.gave_up || is_enough || (options.stop_early && crew.stop.load(Ordering::Relaxed)) {
            return Ok(outcome);
        }
    }
    if let Err(error) = decoder.flush() {
        let place = last.filter(|&(data, ..)| is_of_last(&error, data, None));
        record(
            &mut outcome,
            error,
            place.map_or_else(Place::default, |(.., place)| place),
        )?;
    }
    while decoder.skip() {
        outcome.frames += 1;
    }
    outcome.frames = outcome.frames.saturating_sub(borrowed);
    Ok(outcome)
}
