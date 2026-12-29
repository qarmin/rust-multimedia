//! FLV (Flash Video): tags with sound, pictures or notes, each followed by its own size. Only the sound is read.

mod estimate;
mod extended;
#[cfg(feature = "mp3")]
mod frames;
#[cfg(feature = "aac")]
mod guess;
mod live;
mod notes;
mod pictures;
mod tag;
mod tracks;
mod walk;
#[cfg(feature = "repair")]
mod writer;

use alloc::{boxed::Box, vec::Vec};
use core::time::Duration;

use self::{
    estimate::{Estimate, estimate},
    extended::{NewCodec, START_BYTES},
    tag::{HEADER_BYTES, SIZE_BYTES, Sound, TAG_HEADER_BYTES, mpeg_samples},
    walk::{Role, TagPlace, Walk},
};
pub(super) use self::{tag::is_start, walk::find_first_tag};
#[cfg(feature = "repair")]
pub(crate) use self::{
    walk::{FAR_AHEAD, Role as TagRole, TagPlace as Tag},
    writer::FlvWriter,
};
#[cfg(feature = "std")]
use super::several::open_streams;
use super::{
    ContainerFormat, Demuxer, StatedLength,
    listed::{Entry, ListedDemuxer},
};
use crate::{
    control::Cancel,
    error::{Error, ErrorKind, Result},
    input::Input,
    media::{AdpcmKind, Codec, TimeBase, Track},
    problem::Problem,
};

/// Times are milliseconds.
const TIME_UNITS: u32 = 1000;
/// Long packets are cut, so that none takes long to decode. Every kind of sample fits into it a whole number of times.
const MOST_PCM_BYTES: u32 = 1 << 18;
const AAC_SAMPLES: u64 = 1024;
/// Longer notes are copied as they are.
const MOST_NOTES_BYTES: usize = 1 << 20;
const NELLY_BLOCK_BYTES: u64 = 64;
const NELLY_BLOCK_SAMPLES: u64 = 256;
/// Packets at the start from which the usual length of one is taken.
const MEASURED: usize = 64;

pub(crate) struct FlvFile<'a> {
    pub(crate) demuxer: ListedDemuxer<'a>,
    /// All whole tags in the order of the file.
    #[cfg_attr(not(feature = "repair"), expect(dead_code, reason = "only for writing a new file"))]
    pub(crate) tags: Vec<TagPlace>,
    /// What stands in front of every packet.
    #[cfg_attr(not(feature = "repair"), expect(dead_code, reason = "only for writing a new file"))]
    pub(crate) sound: Sound,
    /// The track shares its tags with others, or tells its number in them.
    #[cfg_attr(not(feature = "repair"), expect(dead_code, reason = "only for writing a new file"))]
    is_packed: bool,
}

#[cfg(feature = "repair")]
impl<'a> FlvFile<'a> {
    /// Opens a file that a new one is made of.
    pub(crate) fn open_to_copy(input: Input<'a>, start: u64) -> Result<Self> {
        let file = Self::open(input, start)?;
        if file.is_packed {
            return Err(Error::unsupported("writing FLV with several tracks in a tag"));
        }
        Ok(file)
    }
}

/// The tags of a file, for one of its tracks.
struct Tags {
    walk: Walk,
    /// Set when only a part of the file was read.
    bytes_per_tick: Option<f64>,
    /// Place of the first one.
    first: u64,
    is_described: bool,
}

impl Tags {
    fn read(input: &mut Input<'_>, start: u64) -> Result<Self> {
        let is_described = is_start(input.up_to(start, HEADER_BYTES)?);
        let first = if is_described {
            start + (HEADER_BYTES + SIZE_BYTES) as u64
        } else {
            find_first_tag(input, start)?.ok_or_else(|| Error::damaged("no tag of FLV was found", start))?
        };
        let is_long = is_described && input.may_estimate(input.size().saturating_sub(first));
        let estimated = if is_long { estimate(input, first)? } else { None };
        let (walk, bytes_per_tick) = match estimated {
            Some(Estimate { walk, bytes_per_tick }) => (walk, Some(bytes_per_tick)),
            None => (Walk::go(input, first)?, None),
        };
        Ok(Self {
            walk,
            bytes_per_tick,
            first,
            is_described,
        })
    }

    /// Those of all other tracks.
    #[cfg(feature = "std")]
    fn others(&self, input: &mut Input<'_>) -> Result<Vec<Self>> {
        let mut others = Vec::new();
        for track in self.walk.other_tracks() {
            match Walk::beside(input, self.first, track) {
                Ok(walk) => others.push(Self { walk, ..*self }),
                // The first track can still be played.
                Err(error) if matches!(error.kind(), ErrorKind::Damaged | ErrorKind::Unsupported) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(others)
    }
}

/// Opens all tracks of sound.
pub(super) fn open<'a>(mut input: Input<'a>, start: u64) -> Result<Box<dyn Demuxer + 'a>> {
    if input.is_endless() {
        return live::open(input, start);
    }
    let tags = Tags::read(&mut input, start)?;
    #[cfg(feature = "std")]
    {
        let others = tags.others(&mut input)?;
        open_streams(input, tags, others, |input, tags| {
            Ok(Box::new(FlvFile::of_tags(input, start, tags)?.demuxer))
        })
    }
    #[cfg(not(feature = "std"))]
    Ok(Box::new(FlvFile::of_tags(input, start, tags)?.demuxer))
}

impl<'a> FlvFile<'a> {
    #[cfg(feature = "repair")]
    fn open(mut input: Input<'a>, start: u64) -> Result<Self> {
        let tags = Tags::read(&mut input, start)?;
        Self::of_tags(input, start, tags)
    }

    fn of_tags(mut input: Input<'a>, start: u64, tags: Tags) -> Result<Self> {
        let Tags {
            walk,
            bytes_per_tick,
            is_described,
            ..
        } = tags;
        let Walk {
            sound,
            #[cfg_attr(not(feature = "aac"), expect(unused_mut, reason = "only AAC can be guessed"))]
            mut config,
            start: packet_start,
            tags,
            mut problems,
            is_packed,
            is_beside,
            ..
        } = walk;
        if !is_described && !is_beside {
            let error = Error::damaged("the header of the FLV file is damaged or missing", start);
            problems.push(Problem::of_container(&error));
        }
        let Some(sound) = sound else {
            return Err(Error::unsupported("FLV without sound"));
        };
        let mut entries = entries_of(&tags);
        #[cfg(feature = "aac")]
        if sound.is_aac()
            && config.is_empty()
            && let Some(guess) = guess::guess_config(&mut input, sound, &entries)?
        {
            let error = Error::damaged("the description of AAC is missing", start);
            problems.push(Problem::of_container(&error));
            config = guess;
        }
        let stated = if bytes_per_tick.is_none() {
            stated_length(&mut input, &tags)?
        } else {
            StatedLength::Unneeded
        };
        let mut track = sound.track(config, &packet_start);
        #[cfg(feature = "aac")]
        guess::correct_output(&mut input, &mut track, &entries)?;
        if matches!(track.codec, Codec::Pcm(_)) && entries.iter().any(|entry| entry.bytes > MOST_PCM_BYTES) {
            entries = entries.into_iter().flat_map(cut).collect();
        }
        #[cfg(feature = "mp3")]
        if track.codec == Codec::Mp3 {
            entries = frames::split(&mut input, &packet_start, entries)?;
        }
        if let Some(codec) = sound.new_codec {
            tell_durations(&mut input, codec, &mut entries)?;
        }
        let delay = sound.new_codec.map_or(0, |codec| codec.delay(&track.codec_config));
        let samples =
            count_samples(&track, &packet_start, &mut entries, &input.control().cancel)?.saturating_sub(delay.into());
        track.samples = Some(samples);
        track.coded_bytes = Some(if let Some(rate) = bytes_per_tick {
            input.note_estimate();
            let seconds = samples as f64 / f64::from(track.sample_rate.max(1));
            (seconds * f64::from(TIME_UNITS) * rate) as u64
        } else {
            entries.iter().map(|entry| u64::from(entry.bytes)).sum()
        });
        Ok(Self {
            demuxer: ListedDemuxer {
                input,
                format: ContainerFormat::Flv,
                tracks: [track],
                entries,
                delay,
                verify: |_, _| Ok(()),
                next: 0,
                problems,
                stated,
            },
            tags,
            sound,
            is_packed,
        })
    }
}

/// The length in the notes. Players take one that is missing or zero from the last tag.
fn stated_length(input: &mut Input<'_>, tags: &[TagPlace]) -> Result<StatedLength> {
    let mut told = None;
    for tag in tags.iter().take_while(|tag| tag.role != Role::Packet) {
        if tag.role == Role::Other && tag.bytes as usize <= MOST_NOTES_BYTES {
            let body = tag.offset + TAG_HEADER_BYTES as u64;
            told = told.or(notes::told_seconds(input.up_to(body, tag.bytes as usize)?));
        }
    }
    let told = told.and_then(|seconds| Duration::try_from_secs_f64(seconds).ok());
    let Some(told) = told.filter(|told| !told.is_zero()) else {
        return Ok(StatedLength::Unneeded);
    };
    let millis = |time: i64| Duration::from_millis(u64::try_from(time).unwrap_or(0));
    let last = tags.iter().filter_map(|tag| tag.time).max().unwrap_or(0);
    let mut reached = millis(last.into());
    if reached < told {
        reached = reached.max(pictures::last_shown(input, tags)?.map_or(Duration::ZERO, millis));
    }
    Ok(StatedLength::Expected { told, reached })
}

/// Asks packets of the newer form how long they are.
fn tell_durations(input: &mut Input<'_>, codec: NewCodec, entries: &mut [Entry]) -> Result<()> {
    if !codec.tells_durations() {
        return Ok(());
    }
    for entry in entries {
        let start = input.up_to(entry.offset, START_BYTES.min(entry.bytes as usize))?;
        entry.duration = codec.duration(start, entry.bytes.into()).unwrap_or(0);
    }
    Ok(())
}

/// The packets with their times in milliseconds from the first one.
fn entries_of(tags: &[TagPlace]) -> Vec<Entry> {
    let packets = || tags.iter().filter(|tag| tag.role == Role::Packet);
    let first = packets().find_map(|tag| tag.time).map_or(0, i64::from);
    let mut last = 0;
    packets()
        .map(|tag| {
            let time = tag.time.map(|time| u64::try_from(i64::from(time) - first).unwrap_or(0));
            last = time.unwrap_or(last);
            Entry {
                offset: tag.offset + TAG_HEADER_BYTES as u64 + u64::from(tag.packet.start),
                bytes: tag.packet.bytes,
                time: last,
                duration: 0,
            }
        })
        .collect()
}

/// Milliseconds between two of the first packets: the usual ones, and their mean.
fn usual_step(entries: &[Entry]) -> Option<(u64, f64)> {
    /// Times are rounded.
    const TOLERANCE_TICKS: u64 = 2;
    let mut steps: Vec<_> = entries
        .iter()
        .zip(entries.iter().skip(1))
        .take(MEASURED)
        .map(|(entry, next)| next.time.saturating_sub(entry.time))
        .filter(|&step| step > 0)
        .collect();
    steps.sort_unstable();
    let usual = *steps.get(steps.len() / 2)?;
    steps.retain(|step| step.abs_diff(usual) <= TOLERANCE_TICKS);
    let mean = steps.iter().sum::<u64>() as f64 / steps.len() as f64;
    Some((usual, mean))
}

/// Makes several packets of a long one.
fn cut(entry: Entry) -> impl Iterator<Item = Entry> {
    (0..entry.bytes)
        .step_by(MOST_PCM_BYTES as usize)
        .map(move |start| Entry {
            offset: entry.offset + u64::from(start),
            bytes: MOST_PCM_BYTES.min(entry.bytes - start),
            ..entry
        })
}

/// Replaces the times of packets, which are rounded to milliseconds, by samples, and sets how long the packets are, which the tags do not tell.
struct Clock {
    /// Samples between two packets by the times of the first ones.
    usual: u64,
    /// Samples in a packet of AAC of a type that is not decoded, whose frames may be shorter.
    of_other_aac: Option<u64>,
    /// Samples so far.
    total: u64,
    /// Of the last packet.
    last: u64,
    /// Where the last packet ends by its own time.
    told_end: u64,
}

impl Clock {
    /// Times are rounded, maybe twice on their way into the file.
    const TOLERANCE_TICKS: i64 = 2;

    fn new(track: &Track, usual_step: Option<(u64, f64)>) -> Self {
        let mean = usual_step.map(|(_, mean)| mean * f64::from(track.sample_rate) / f64::from(TIME_UNITS));
        Self {
            usual: samples_of(track, usual_step.map_or(0, |(step, _)| step.cast_signed())),
            of_other_aac: mean.filter(|_| is_other_aac(track)).map(|mean| (mean + 0.5) as u64),
            total: 0,
            last: 0,
            told_end: 0,
        }
    }

    /// `start` is that of the first packet.
    fn place(&mut self, track: &Track, start: &[u8], entry: &mut Entry) {
        let samples = if entry.duration > 0 {
            entry.duration.into()
        } else {
            self.samples_in(track, start, entry.bytes)
        };
        let told = samples_of(track, entry.time.cast_signed());
        let gap = told.saturating_sub(self.total);
        let rounding = samples_of(track, Self::TOLERANCE_TICKS);
        // Live streams tell when a frame was sent, which wavers by some milliseconds.
        let wavering = if matches!(track.codec, Codec::Pcm(_)) {
            0
        } else {
            self.last / 2
        };
        let tolerance = rounding.max(wavering);
        // Where a packet is lost, the time makes a step of its length. Small steps that add up are the clock of the sender, which is only followed when it is more than a packet ahead.
        let is_step = told.saturating_sub(self.told_end) > tolerance + wavering / 2;
        self.told_end = told + samples;
        if gap > tolerance && (is_step || gap > self.last + tolerance) {
            // Mostly some whole packets are missing.
            let whole = (gap + self.last / 2).checked_div(self.last).unwrap_or(0) * self.last;
            self.total += if whole.abs_diff(gap) <= tolerance { whole } else { gap };
        }
        self.last = samples;
        entry.time = self.total;
        entry.duration = samples as u32;
        self.total += samples;
    }

    fn samples_in(&self, track: &Track, start: &[u8], bytes: u32) -> u64 {
        match track.codec {
            Codec::Aac => self.of_other_aac.unwrap_or(
                // Twice as many samples when high frequencies are added.
                if self.usual > AAC_SAMPLES * 3 / 2 {
                    AAC_SAMPLES * 2
                } else {
                    AAC_SAMPLES
                },
            ),
            Codec::Mp3 => mpeg_samples(start),
            Codec::Nellymoser => u64::from(bytes) / NELLY_BLOCK_BYTES * NELLY_BLOCK_SAMPLES,
            Codec::Adpcm(AdpcmKind::Flash) => {
                let code_bits = AdpcmKind::flash_code_bits(start.first().copied().unwrap_or_default());
                AdpcmKind::flash_samples(code_bits, bytes.into(), track.channels.count())
            }
            Codec::Pcm(layout) => u64::from(bytes) / u64::from(layout.bytes) / u64::from(track.channels.count()),
            _ => self.usual,
        }
    }
}

#[cfg(feature = "aac")]
fn is_other_aac(track: &Track) -> bool {
    track.codec == Codec::Aac
        && !track.codec_config.is_empty()
        && crate::codecs::aac::AacConfig::parse(&track.codec_config).is_err()
}

#[cfg(not(feature = "aac"))]
const fn is_other_aac(_track: &Track) -> bool {
    false
}

/// Samples in so many milliseconds.
fn samples_of(track: &Track, ticks: i64) -> u64 {
    TimeBase::new(1, TIME_UNITS)
        .to_samples(ticks, track.sample_rate)
        .unsigned_abs()
}

/// Gives all packets their times and returns the samples of the whole file.
fn count_samples(track: &Track, start: &[u8], entries: &mut [Entry], cancel: &Cancel) -> Result<u64> {
    let mut clock = Clock::new(track, usual_step(entries));
    for (index, entry) in entries.iter_mut().enumerate() {
        cancel.check_step(index)?;
        clock.place(track, start, entry);
    }
    Ok(clock.total)
}
