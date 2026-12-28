//! Writes the tables of MP4 and CAF anew, for files that are cut, miss bytes in the middle or lost their tables. Packets are found by decoding.

#[cfg(feature = "caf")]
pub(super) mod caf;
#[cfg(feature = "mp4")]
mod guess;
mod locate;
#[cfg(feature = "mp4")]
pub(super) mod mp4;
mod ruler;

use self::{
    locate::{Expected, Found, Locator, Piece, Place},
    ruler::Ruler,
};
use super::{
    Change, ChangeKind, Changes, DamagedSound, RepairOptions,
    filler::{filler_of, forget_checksum},
};
use crate::{
    codecs,
    error::{Error, Result},
    input::Input,
    media::{Codec, Packet, Track, Trim},
    output::Output,
    samples::AudioBuffer,
};

/// Bytes of silent packets in one file.
const MOST_SILENCE_BYTES: usize = 1 << 24;

enum Content {
    File { offset: u64, bytes: u32 },
    New(Vec<u8>),
}

impl Content {
    const fn bytes(&self) -> u32 {
        match self {
            Self::File { bytes, .. } => *bytes,
            Self::New(data) => data.len() as u32,
        }
    }
}

struct NewPacket {
    content: Content,
    /// In ticks.
    duration: u32,
}

/// What the new file is to hold.
struct Sound {
    packets: Vec<NewPacket>,
    /// Whether every packet that was expected is there and good.
    is_whole: bool,
    is_start_dropped: bool,
}

impl Sound {
    fn duration(&self) -> u64 {
        self.packets.iter().map(|packet| u64::from(packet.duration)).sum()
    }
}

fn copy_content(content: &Content, input: &mut Input<'_>, out: &mut Output<'_>) -> Result<()> {
    match content {
        Content::File { offset, bytes } => out.copy(input, *offset..*offset + u64::from(*bytes)),
        Content::New(data) => out.write(data),
    }
}

/// Copies sound that has no packets or only blocks of the same size. Nothing tells where bytes are missing in it, so everything is played one after the other, but what cannot be a block becomes silent.
fn copy_blocks(
    input: &mut Input<'_>,
    track: &Track,
    place: std::ops::Range<u64>,
    bytes: u32,
    (out, options, changes): (&mut Output<'_>, &RepairOptions, &mut Changes),
) -> Result<()> {
    let is_plain = matches!(track.codec, Codec::Pcm(_)) || options.damaged_sound == DamagedSound::Keep;
    if is_plain || bytes as usize > input.control().limits.max_packet_bytes {
        return out.copy(input, place);
    }
    let mut decoder = codecs::open(track, &options.control)?;
    let mut filler = filler_of(track);
    let mut samples = AudioBuffer::default();
    let mut offset = place.start;
    while offset < place.end {
        let end = place.end.min(offset + u64::from(bytes));
        let len = (end - offset) as usize;
        let data = input.exactly(offset, len, "a block")?;
        match decoder.decode(&packet_of(data, offset), &mut samples) {
            Ok(()) => out.write(data)?,
            Err(error) if error.is_damage() => {
                changes.push(Change::new(ChangeKind::Silenced, Some(offset)));
                let silence = filler.as_mut().and_then(|filler| filler.silence_in(data));
                out.write(silence.as_deref().unwrap_or(data))?;
            }
            Err(error) => return Err(error),
        }
        offset = end;
    }
    Ok(())
}

/// Finds the packets of a track with the help of its table and without it, and takes what gives more. The last part of the places tells whether pieces of the file kept their places although bytes are missing in others.
fn find(
    input: &mut Input<'_>,
    track: &Track,
    (region, likely, has_own_places): (std::ops::Range<u64>, Vec<i64>, bool),
    expected: &[Expected],
    can_walk: bool,
) -> Result<Found> {
    let ruler = || Ruler::new(track).ok_or_else(|| Error::unsupported(format!("finding packets of {}", track.codec)));
    let mut locator = Locator::new(input, ruler()?, region.clone(), likely);
    locator.has_own_places = has_own_places;
    let found = locator.follow(expected)?;
    // Fragments whose description is gone are not expected.
    let is_whole = !has_own_places && found.good() == found.pieces.len() && found.pieces.len() == expected.len();
    if is_whole && !expected.is_empty() || !can_walk || !ruler()?.can_measure() {
        return Ok(found);
    }
    let walked = walk(input, track, region)?;
    Ok(if walked.good() > found.good() { walked } else { found })
}

/// Finds the packets of a track that is alone in a part of the file.
fn walk(input: &mut Input<'_>, track: &Track, region: std::ops::Range<u64>) -> Result<Found> {
    let ruler = Ruler::new(track).ok_or_else(|| Error::unsupported(format!("finding packets of {}", track.codec)))?;
    let rate = core_rate(track);
    let ticks_of = |samples: u32| {
        let ticks = track.time_base.ticks_of_samples(i64::from(samples), rate);
        u32::try_from(ticks).unwrap_or(0)
    };
    Locator::new(input, ruler, region, Vec::new()).walk(ticks_of)
}

/// The rate in which the ruler counts samples.
fn core_rate(track: &Track) -> u32 {
    #[cfg(feature = "aac")]
    if track.codec == Codec::Aac
        && let Ok(config) = codecs::aac::AacConfig::parse(&track.codec_config)
    {
        return config.sample_rate;
    }
    track.sample_rate
}

/// The track as its first packets sound, which for HE-AAC is not what the tables say.
#[cfg(feature = "aac")]
fn hear(input: &mut Input<'_>, track: &Track, found: &Found) -> Result<Track> {
    use codecs::aac::probe::{Probe, Start};
    let with = |(sample_rate, channels)| Track {
        sample_rate,
        channels,
        ..track.clone()
    };
    let mut probe = match Probe::start(track) {
        Start::Plain => return Ok(track.clone()),
        Start::Known(rate, channels) => return Ok(with((rate, channels))),
        Start::Open(probe) => probe,
    };
    for piece in &found.pieces {
        if let Place::File { offset, bytes } = piece.place {
            let data = input.exactly(offset, bytes as usize, "a packet")?;
            if !probe.look(&packet_of(data, offset)) {
                break;
            }
        }
    }
    Ok(probe.finish(track).map_or_else(|| track.clone(), with))
}

#[cfg(not(feature = "aac"))]
#[expect(clippy::unnecessary_wraps, reason = "only AAC may turn out to be something else")]
fn hear(_input: &mut Input<'_>, track: &Track, _found: &Found) -> Result<Track> {
    Ok(track.clone())
}

const fn packet_of(data: &[u8], offset: u64) -> Packet<'_> {
    Packet {
        track: 0,
        offset,
        time: None,
        duration: None,
        trim: Trim { start: 0, end: 0 },
        new_track: None,
        data: std::borrow::Cow::Borrowed(data),
    }
}

/// Pieces with the same fate that follow each other.
struct Run {
    kind: ChangeKind,
    offset: Option<u64>,
    start: i64,
    duration: i64,
}

/// Decodes everything in the new order and decides what becomes of packets that are not good. `start` is the time of the first sample that is played.
fn settle(
    input: &mut Input<'_>,
    track: &Track,
    found: &Found,
    start: i64,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<Sound> {
    let mut decoder = codecs::open(track, &options.control)?;
    let mut filler =
        filler_of(track).ok_or_else(|| Error::unsupported(format!("silent packets of {}", track.codec)))?;
    let mut samples = AudioBuffer::default();
    let is_good = |piece: &Piece| matches!(piece.place, Place::File { .. });
    let (Some(first), Some(last)) = (
        found.pieces.iter().position(is_good),
        found.pieces.iter().rposition(is_good),
    ) else {
        return Err(Error::damaged("no packet of the sound is whole", input.size()));
    };
    if let Some(Place::File { offset, bytes }) = found.pieces.get(first).map(|piece| piece.place) {
        filler.imitate(input.exactly(offset, bytes as usize, "a packet")?);
    }
    let mut sound = Sound {
        packets: Vec::with_capacity(found.pieces.len()),
        is_whole: true,
        is_start_dropped: first > 0 && options.trim_start,
    };
    let mut time = start.saturating_neg();
    let mut run: Option<Run> = None;
    let mut silence_bytes = 0;
    let end_run = |run: &mut Option<Run>, changes: &mut Changes| {
        if let Some(run) = run.take() {
            changes.push(Change {
                time: Some(track.time_base.to_time(run.start, track.sample_rate)),
                duration: Some(track.time_base.to_time(run.duration, track.sample_rate)),
                ..Change::new(run.kind, run.offset)
            });
        }
    };
    let size = input.size();
    for (index, piece) in found.pieces.iter().enumerate() {
        let duration = piece.duration;
        let (offset, bytes) = match piece.place {
            Place::File { offset, bytes } | Place::Damaged { offset, bytes } => (Some(offset), bytes),
            Place::Lost => (None, 0),
        };
        options.control.report(offset.unwrap_or(0), size);
        let mut is_right = false;
        if let Place::File { offset, bytes } = piece.place {
            let data = input.exactly(offset, bytes as usize, "a packet")?;
            is_right = filler.has_all_of(data);
            if is_right && let Err(error) = decoder.decode(&packet_of(data, offset), &mut samples) {
                if !error.is_damage() {
                    return Err(error);
                }
                is_right = false;
            }
            if is_right {
                filler.went_on(data);
                end_run(&mut run, changes);
                sound.packets.push(NewPacket {
                    content: Content::File { offset, bytes },
                    duration,
                });
            }
        }
        if !is_right {
            sound.is_whole = false;
            let is_dropped = index < first && options.trim_start || index > last && options.trim_end;
            let kind = match (options.damaged_sound, offset) {
                _ if is_dropped => ChangeKind::Removed,
                (DamagedSound::Remove, _) => ChangeKind::Removed,
                (DamagedSound::Keep, Some(_)) => ChangeKind::Kept,
                (DamagedSound::Keep | DamagedSound::Silence, _) => ChangeKind::Silenced,
            };
            if run.as_ref().is_some_and(|run| run.kind != kind) {
                end_run(&mut run, changes);
            }
            let run = run.get_or_insert(Run {
                kind,
                offset,
                start: time,
                duration: 0,
            });
            run.duration += i64::from(duration);
            run.offset = run.offset.or(offset);
            let content = match (kind, offset) {
                (ChangeKind::Kept, Some(offset)) => Some(Content::File { offset, bytes }),
                (ChangeKind::Silenced, _) => {
                    let len = track.time_base.to_samples(i64::from(duration), track.sample_rate);
                    let old = offset.filter(|_| bytes as usize <= options.control.limits.max_packet_bytes);
                    let data = match old {
                        Some(offset) => filler.silence_in(input.exactly(offset, bytes as usize, "a packet")?),
                        None => None,
                    };
                    filler.expect_good(found.pieces.get(index + 1).is_some_and(is_good));
                    let data = data.or_else(|| filler.silence(u32::try_from(len).ok()?));
                    let data = data.ok_or_else(|| Error::unsupported("silence of a senseless length"))?;
                    silence_bytes += data.len();
                    if silence_bytes > MOST_SILENCE_BYTES {
                        return Err(Error::limit("the silence in the new file", MOST_SILENCE_BYTES));
                    }
                    if decoder.decode(&packet_of(&data, 0), &mut samples).is_err() {
                        decoder.reset();
                    }
                    Some(Content::New(data))
                }
                _ => None,
            };
            if let Some(content) = content {
                sound.packets.push(NewPacket { content, duration });
            }
        }
        time = time.saturating_add(i64::from(duration));
    }
    end_run(&mut run, changes);
    Ok(sound)
}
