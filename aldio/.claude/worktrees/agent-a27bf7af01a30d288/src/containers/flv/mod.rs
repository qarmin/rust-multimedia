//! FLV (Flash Video): tags with sound, pictures or notes, each followed by its own size. Only the sound is read.

#[cfg(feature = "aac")]
mod guess;
mod tag;
mod walk;
#[cfg(feature = "repair")]
mod writer;

pub(super) use self::{tag::is_start, walk::find_first_tag};
use self::{
    tag::{HEADER_BYTES, SIZE_BYTES, Sound, TAG_HEADER_BYTES, mpeg_samples},
    walk::{Role, TagPlace, Walk},
};
#[cfg(feature = "repair")]
pub(crate) use self::{
    walk::{Role as TagRole, TagPlace as Tag},
    writer::FlvWriter,
};
use super::{
    ContainerFormat,
    listed::{Entry, ListedDemuxer},
};
use crate::{
    control::Cancel,
    error::{Error, Result},
    input::Input,
    media::{Codec, TimeBase, Track},
    problem::Problem,
};

/// Times are milliseconds.
const TIME_UNITS: u32 = 1000;
/// Long packets are cut, so that none takes long to decode. Every kind of sample fits into it a whole number of times.
const MOST_PCM_BYTES: u32 = 1 << 18;
const AAC_SAMPLES: u64 = 1024;
const NELLY_BLOCK_BYTES: u64 = 64;
const NELLY_BLOCK_SAMPLES: u64 = 256;
/// Packets at the start from which the usual length of one is taken.
const MEASURED: usize = 64;

pub(crate) struct FlvFile<'a> {
    pub(crate) demuxer: ListedDemuxer<'a>,
    /// All whole tags in the order of the file.
    #[cfg_attr(not(feature = "repair"), expect(dead_code, reason = "only for writing a new file"))]
    pub(crate) tags: Vec<TagPlace>,
    /// What the first byte of every packet should be.
    #[cfg_attr(not(feature = "repair"), expect(dead_code, reason = "only for writing a new file"))]
    pub(crate) sound_byte: u8,
}

impl<'a> FlvFile<'a> {
    pub(crate) fn open(mut input: Input<'a>, start: u64) -> Result<Self> {
        let is_described = is_start(input.up_to(start, HEADER_BYTES)?);
        let first = if is_described {
            start + (HEADER_BYTES + SIZE_BYTES) as u64
        } else {
            find_first_tag(&mut input, start)?.ok_or_else(|| Error::damaged("no tag of FLV was found", start))?
        };
        let Walk {
            sound,
            #[cfg_attr(not(feature = "aac"), expect(unused_mut, reason = "only AAC can be guessed"))]
            mut config,
            start: packet_start,
            tags,
            mut problems,
            ..
        } = Walk::go(&mut input, first)?;
        if !is_described {
            let error = Error::damaged("the header of the FLV file is damaged or missing", start);
            problems.push(Problem::of_container(&error));
        }
        let Some(sound) = sound else {
            return Err(Error::unsupported("FLV without sound"));
        };
        let mut entries = entries_of(&tags, sound);
        #[cfg(feature = "aac")]
        if sound.format == Sound::AAC
            && config.is_empty()
            && let Some(guess) = guess::guess_config(&mut input, sound, &entries)?
        {
            let error = Error::damaged("the description of AAC is missing", start);
            problems.push(Problem::of_container(&error));
            config = guess;
        }
        let mut track = sound.track(config, &packet_start);
        if matches!(track.codec, Codec::Pcm(_)) && entries.iter().any(|entry| entry.bytes > MOST_PCM_BYTES) {
            entries = entries.into_iter().flat_map(cut).collect();
        }
        track.samples = Some(count_samples(
            &track,
            &packet_start,
            &mut entries,
            &input.control().cancel,
        )?);
        track.coded_bytes = Some(entries.iter().map(|entry| u64::from(entry.bytes)).sum());
        Ok(Self {
            demuxer: ListedDemuxer {
                input,
                format: ContainerFormat::Flv,
                tracks: [track],
                entries,
                verify: |_, _| Ok(()),
                next: 0,
                problems,
            },
            tags,
            sound_byte: sound.byte,
        })
    }
}

/// The packets with their times in milliseconds from the first one.
fn entries_of(tags: &[TagPlace], sound: Sound) -> Vec<Entry> {
    let packets = || tags.iter().filter(|tag| tag.role == Role::Packet);
    let first = packets().find_map(|tag| tag.time).map_or(0, i64::from);
    let header_bytes = sound.header_bytes() as u32;
    let mut last = 0;
    packets()
        .map(|tag| {
            let time = tag.time.map(|time| u64::try_from(i64::from(time) - first).unwrap_or(0));
            last = time.unwrap_or(last);
            Entry {
                offset: tag.offset + TAG_HEADER_BYTES as u64 + u64::from(header_bytes),
                bytes: tag.bytes.saturating_sub(header_bytes),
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

/// Replaces the times, which are rounded to milliseconds, by samples, and sets how long the packets are, which the tags do not tell. Returns the samples of the whole file.
fn count_samples(track: &Track, start: &[u8], entries: &mut [Entry], cancel: &Cancel) -> Result<u64> {
    /// Times are rounded, maybe twice on their way into the file.
    const TOLERANCE_TICKS: i64 = 2;
    let ticks = TimeBase::new(1, TIME_UNITS);
    let of_ticks = |time: i64| ticks.to_samples(time, track.sample_rate).unsigned_abs();
    let usual = of_ticks(usual_step(entries).map_or(0, |(step, _)| step.cast_signed()));
    let of_packet = |bytes: u32| match track.codec {
        // Twice as many samples when high frequencies are added.
        Codec::Aac if usual > AAC_SAMPLES * 3 / 2 => AAC_SAMPLES * 2,
        Codec::Aac => AAC_SAMPLES,
        Codec::Mp3 => mpeg_samples(start),
        Codec::Nellymoser => u64::from(bytes) / NELLY_BLOCK_BYTES * NELLY_BLOCK_SAMPLES,
        Codec::Pcm(layout) => u64::from(bytes) / u64::from(layout.bytes) / u64::from(track.channels.count()),
        _ => usual,
    };
    let (mut total, mut last) = (0, 0);
    for (index, entry) in entries.iter_mut().enumerate() {
        cancel.check_step(index)?;
        let samples = of_packet(entry.bytes);
        let gap = of_ticks(entry.time.cast_signed()).saturating_sub(total);
        let tolerance = of_ticks(TOLERANCE_TICKS);
        if gap > tolerance {
            // Mostly some whole packets are missing.
            let whole = (gap + last / 2).checked_div(last).unwrap_or(0) * last;
            total += if whole.abs_diff(gap) <= tolerance { whole } else { gap };
        }
        last = samples;
        entry.time = total;
        entry.duration = samples as u32;
        total += samples;
    }
    Ok(total)
}
