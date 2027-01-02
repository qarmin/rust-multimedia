//! The sound of a file without an index: what lies between the pictures, told by the form of its frames or by how smooth
//! uncompressed samples are.

mod clock;
mod frames;
mod plain;

use std::ops::Range;

use clock::{Clock, Timing, choose};
use frames::{Frames, Search};

use super::{Reference, RepairOptions};
use crate::{
    codecs::sound::{
        ac3::Content,
        search::{Format, Kind},
    },
    containers::mp4::bare::{BareDemuxer, BareSound, SoundEntry, SoundSample},
    error::Result,
    media::{AudioCodec, TimeBase, TrackKind},
};

/// Data between two pictures, which belongs to other tracks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Gap {
    pub(super) range: Range<usize>,
    /// In front of it.
    pub(super) pictures: usize,
}

/// Description of the sound of an intact file, where it is AAC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ReferenceSound {
    pub(super) config: Vec<u8>,
    pub(super) rate: u32,
    pub(super) channels: u16,
}

/// Puts the sound of the file into the demuxer when it is found. Its length tells the rate of the pictures where nothing
/// else does.
pub(super) fn add(
    data: &[u8],
    demuxer: &mut BareDemuxer<'_>,
    is_rate_known: bool,
    likeliest: Option<usize>,
    options: &RepairOptions,
) -> Result<()> {
    let pictures = demuxer.pictures().count();
    let gaps = gaps(data.len(), demuxer.pictures().cloned());
    let known = is_rate_known.then(|| demuxer.frame_time().seconds(1).recip());
    let search = Search {
        data,
        gaps: &gaps,
        pictures,
        options,
    };
    let given = given(options, likeliest);
    if let Some((frames, _, timing)) = coded_frames(&search, &given, known)? {
        if let Some(sound) = coded(data, &frames, timing.rate, &given) {
            demuxer.add_sound(sound, timing.frame_time, timing.times);
        }
    } else if let Some((sound, timing)) = plain::find(data, &gaps, pictures, known) {
        demuxer.add_sound(sound, timing.frame_time, timing.times);
    }
    Ok(())
}

/// Of the pictures, by the length of the sound between them.
pub(super) fn picture_time(
    data: &[u8],
    demuxer: &BareDemuxer<'_>,
    options: &RepairOptions,
) -> Result<Option<TimeBase>> {
    let gaps = gaps(data.len(), demuxer.pictures().cloned());
    let search = Search {
        data,
        gaps: &gaps,
        pictures: demuxer.pictures().count(),
        options,
    };
    if let Some((.., timing)) = coded_frames(&search, &given(options, None), None)? {
        return Ok(Some(timing.frame_time));
    }
    Ok(plain::find(data, &gaps, search.pictures, None).map(|(_, timing)| timing.frame_time))
}

/// The sound of all references, that of the likeliest one first.
pub(super) fn given(options: &RepairOptions, likeliest: Option<usize>) -> Vec<&ReferenceSound> {
    let first = likeliest.and_then(|place| options.references.get(place));
    let mut sounds: Vec<&ReferenceSound> = Vec::new();
    for sound in first
        .into_iter()
        .chain(&options.references)
        .filter_map(Reference::sound)
    {
        if !sounds.contains(&sound) {
            sounds.push(sound);
        }
    }
    sounds
}

/// The sound that fills the gaps, as chunks of a container.
#[cfg(feature = "avi")]
pub(super) fn of_chunks(
    data: &[u8],
    gaps: &[Gap],
    pictures: usize,
    known: Option<f64>,
    options: &RepairOptions,
) -> Result<Option<ChunkSound>> {
    let mut stream = Vec::new();
    let mut starts = vec![0];
    for gap in gaps {
        stream.extend_from_slice(data.get(gap.range.clone()).unwrap_or_default());
        starts.push(stream.len());
    }
    if let Some((sound, timing)) = plain::find(data, gaps, pictures, known) {
        return Ok(Some(ChunkSound {
            sound,
            frame_time: timing.frame_time,
            starts,
            first_frame: Vec::new(),
        }));
    }
    // frames may go on in the next chunk
    let whole = [Gap {
        range: 0..stream.len(),
        pictures,
    }];
    let search = Search {
        data: &stream,
        gaps: &whole,
        pictures,
        options,
    };
    let given = given(options, None);
    let Some(readable) = search.find(&given)? else {
        return Ok(None);
    };
    let kind = readable.kind;
    let mut frames = search.all(readable.format(None), kind)?;
    // back to the chunks
    for frame in &mut frames.found {
        let behind = starts.partition_point(|&start| start <= frame.range.start);
        frame.gap = behind.saturating_sub(1);
    }
    let search = Search { gaps, ..search };
    let fitting = readable.fitting(&given);
    let rates = readable.likely_rates(&fitting);
    let mut timing = timing(&frames, &rates, known, &search);
    if kind.rate().is_some() || !fitting.is_empty() {
        let measured = self::timing(&frames, &rates, None, &search);
        if timing.is_far_from(&measured) {
            timing = measured;
        }
    }
    Ok(coded(&stream, &frames, timing.rate, &fitting).map(|sound| ChunkSound {
        sound,
        frame_time: timing.frame_time,
        starts,
        first_frame: frames
            .found
            .first()
            .and_then(|frame| stream.get(frame.range.clone()))
            .unwrap_or_default()
            .to_vec(),
    }))
}

/// Sound that lies in the chunks of a container.
#[cfg(feature = "avi")]
pub(super) struct ChunkSound {
    /// With places in the joined chunks.
    pub(super) sound: BareSound,
    /// Of the pictures, by the length of the sound.
    pub(super) frame_time: TimeBase,
    /// Where the chunks begin when they are joined, and where the last one ends.
    pub(super) starts: Vec<usize>,
    pub(super) first_frame: Vec<u8>,
}

/// Places in ascending order where sound lies that something else took for pictures, with the rest of the sound around it.
/// `is_unit` tells where a picture may begin.
#[cfg(any(feature = "h264", feature = "hevc"))]
pub(super) fn mistaken(
    data: &[u8],
    pictures: Vec<Range<usize>>,
    is_unit: impl Fn(usize) -> bool,
    options: &RepairOptions,
) -> Result<Vec<Range<usize>>> {
    let (pictures, gaps) = (pictures.len(), gaps(data.len(), pictures.into_iter()));
    let search = Search {
        data,
        gaps: &gaps,
        pictures,
        options,
    };
    let Some((frames, format, _)) = coded_frames(&search, &given(options, None), None)? else {
        return Ok(Vec::new());
    };
    let mut places = search.beyond(format, frames.kind, &frames.found, is_unit);
    if !places.is_empty() {
        places.extend(frames.found.into_iter().map(|frame| frame.range));
        places.sort_unstable_by_key(|place| place.start);
    }
    Ok(places)
}

fn coded_frames(
    search: &Search<'_>,
    given: &[&ReferenceSound],
    known: Option<f64>,
) -> Result<Option<(Frames, Format, Timing)>> {
    let Some(readable) = search.find(given)? else {
        return Ok(None);
    };
    let kind = readable.kind;
    let format = readable.format(None);
    let rates = readable.likely_rates(&readable.fitting(given));
    let mut frames = search.all(format, kind)?;
    let timing = timing(&frames, &rates, known, search);
    let format = readable.format(Some(timing.rate));
    if format != readable.format(None) {
        frames = search.all(format, kind)?;
    }
    Ok(Some((frames, format, timing)))
}

fn gaps(end: usize, pictures: impl Iterator<Item = Range<usize>>) -> Vec<Gap> {
    let mut gaps = Vec::new();
    let mut position = 0;
    for (count, picture) in pictures.chain(std::iter::once(end..end)).enumerate() {
        if picture.start > position {
            gaps.push(Gap {
                range: position..picture.start,
                pictures: count,
            });
        }
        position = picture.end;
    }
    gaps
}

fn timing(frames: &Frames, rates: &[u32], known: Option<f64>, search: &Search<'_>) -> Timing {
    let pieces = frames
        .found
        .iter()
        .map(|frame| (frame.gap, frame.time, frame.time + u64::from(frames.samples)));
    let clock = Clock::new(pieces, search.gaps, search.pictures);
    let bytes: usize = frames.found.iter().map(|frame| frame.range.len()).sum();
    let samples = frames.found.len() as f64 * f64::from(frames.samples);
    let bits = (bytes * 8) as f64 / samples;
    choose(rates, &clock, known, Some(bits))
}

fn coded(data: &[u8], frames: &Frames, rate: u32, given: &[&ReferenceSound]) -> Option<BareSound> {
    let first = frames.found.first()?;
    let given = given
        .iter()
        .find(|given| given.rate == rate && given.channels == frames.kind.channels());
    let entry = match frames.kind {
        Kind::Aac(_) => SoundEntry::Aac(given.map_or_else(|| frames.kind.config(rate), |given| given.config.clone())),
        Kind::Mpeg { .. } => SoundEntry::Mpeg,
        Kind::Amr { is_wide } => SoundEntry::Amr { is_wide },
        Kind::Ac3 { .. } => match crate::codecs::sound::ac3::describe(data.get(first.range.clone())?)?.content {
            Content::Plain(content) => SoundEntry::Ac3(content),
            Content::Enhanced(content) => SoundEntry::Eac3(content),
        },
    };
    let samples = frames.found.iter().map(|frame| SoundSample {
        range: frame.range.clone(),
        time: frame.time.cast_signed(),
        duration: frames.samples,
    });
    let channels = frames.kind.channels();
    Some(BareSound {
        kind: TrackKind::Audio {
            codec: frames.kind.codec(),
            sample_rate: rate,
            channels,
        },
        entry,
        rate,
        channels,
        samples: samples.collect(),
        delay: delay(frames, data),
    })
}

/// Samples in front of the first one that the encoder was given, where the encoder names itself.
fn delay(frames: &Frames, data: &[u8]) -> u32 {
    const NAME: &[u8] = b"Lavc";
    const DELAY: u32 = 1024;
    const FIRST: usize = 3;
    let is_named = |frame: &frames::Found| {
        let frame = data.get(frame.range.clone()).unwrap_or_default();
        frame.windows(NAME.len()).any(|bytes| bytes == NAME)
    };
    let is_aac = frames.kind.codec() == AudioCodec::Aac;
    if is_aac && frames.found.iter().take(FIRST).any(is_named) {
        DELAY
    } else {
        0
    }
}

impl ReferenceSound {
    pub(super) fn new(config: &[u8], codec: AudioCodec) -> Option<Self> {
        let _is_readable = Format::of_aac(config).filter(|_| codec == AudioCodec::Aac)?;
        let (rate, channels) = crate::codecs::aac::rate_and_channels(config)?;
        Some(Self {
            config: config.to_vec(),
            rate,
            channels,
        })
    }

    pub(super) fn format(&self) -> Option<Format> {
        Format::of_aac(&self.config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gaps_lie_between_pictures() {
        let pictures = [10..20, 20..30, 35..40];
        let found = gaps(50, pictures.into_iter());
        let found: Vec<_> = found.into_iter().map(|gap| (gap.range, gap.pictures)).collect();
        assert_eq!(found, [(0..10, 0), (30..35, 2), (40..50, 3)]);
    }
}
