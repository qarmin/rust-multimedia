//! MP4 files that lost their movie box: the pictures are found by what they look like, and a new index is made for them.
//!
//! The parameter sets come from what is left of a sample description, from the stream itself, from an intact file of
//! the same source, or are guessed.

mod recognizer;
mod scan;
mod sets;

use std::{
    cmp::Reverse,
    ops::Range,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
};

use recognizer::Recognizer;
use scan::Picture;
use sets::ParameterSets;

#[cfg(feature = "sound")]
use super::sound;
use super::{Reference, RepairOptions};
use crate::{
    codecs,
    containers::mp4::bare::{BareDemuxer, BareSample, SampleEntry},
    decoders::common::guessing::Counted,
    error::{Error, Result},
    media::{Orientation, Packet, TimeBase, Track, VideoCodec, VideoTrack},
};

/// Data in which candidates for the parameter sets are tried.
const TRIAL_BYTES: usize = 32 << 20;
const TRIAL_PICTURES: usize = 40;
/// Different sets in one file that are worth a trial.
const MAX_CANDIDATES: usize = 16;
const DEFAULT_FRAME_TIME: TimeBase = TimeBase::new(1, 25);
const PLAUSIBLE_RATES: std::ops::RangeInclusive<f64> = 1.0..=1000.0;

struct Source {
    sets: ParameterSets,
    frame_time: TimeBase,
    is_rate_known: bool,
    is_guessed: bool,
}

pub(super) struct Rebuilt<'a> {
    pub(super) demuxer: BareDemuxer<'a>,
    pub(super) has_guessed_settings: bool,
    /// The stream or a reference tells the rate of the pictures.
    pub(super) is_rate_known: bool,
}

/// Finds the pictures of the video in a file without a usable index.
pub(super) fn open<'a>(data: &'a [u8], options: &RepairOptions) -> Result<Option<Rebuilt<'a>>> {
    let Some(source) = find_source(data, options)? else {
        return Ok(None);
    };
    let Some(found) = demuxer(data, data, &source, &[], options)? else {
        return Ok(None);
    };
    #[cfg(feature = "sound")]
    let found = without_sound(found, data, &source, options)?;
    let mut demuxer = found;
    // pictures predicted from nothing decode without an error, but show nothing
    if !demuxer.pictures.iter().any(|picture| picture.is_key) {
        return Ok(None);
    }
    find_order(&mut demuxer, options)?;
    Ok(Some(Rebuilt {
        demuxer: demuxer.demuxer,
        has_guessed_settings: source.is_guessed,
        is_rate_known: source.is_rate_known,
    }))
}

/// Bytes of sound may look like the start of a picture, which would swallow all that follows. The sound itself tells.
#[cfg(feature = "sound")]
fn without_sound<'a>(
    mut found: Found<'a>,
    data: &'a [u8],
    source: &Source,
    options: &RepairOptions,
) -> Result<Found<'a>> {
    const MOST_ROUNDS: usize = 4;
    let Some(recognizer) = Recognizer::new(&source.sets) else {
        return Ok(found);
    };
    let is_unit = |start: usize| sets::unit_at(data, start).is_some_and(|unit| recognizer.classify(unit).is_some());
    for _ in 0..MOST_ROUNDS {
        let taken = sound::mistaken(data, found.demuxer.pictures().cloned().collect(), is_unit, options)?;
        if taken.is_empty() {
            break;
        }
        let Some(better) = demuxer(data, data, source, &taken, options)? else {
            break;
        };
        found = better;
    }
    Ok(found)
}

/// The stream of a track whose parameter sets are known.
pub(super) struct Stream(Recognizer);

impl Stream {
    pub(super) fn new(track: &Track) -> Option<Self> {
        let sets = ParameterSets::from_config(track.video()?.codec, &track.codec_config)?;
        Recognizer::new(&sets).map(Self)
    }

    /// Pictures that begin at a `likely` place need no other proof.
    pub(super) fn pictures(&self, data: &[u8], likely: &[usize], options: &RepairOptions) -> Result<Vec<Range<usize>>> {
        let pictures = scan::pictures(data, &self.0, (likely, &[]), options.limits, options.control.flag())?;
        Ok(pictures.into_iter().map(|picture| picture.range).collect())
    }
}

/// Settings of a stream, taken from anywhere in a file or found by trying them out.
pub(super) struct Settings {
    pub(super) codec: VideoCodec,
    pub(super) config: Vec<u8>,
    pub(super) size: (u32, u32),
    pub(super) are_guessed: bool,
}

/// The settings with which the pictures of `stream` decode, that are nothing but one behind another.
pub(super) fn settings(file: &[u8], stream: &[u8], options: &RepairOptions) -> Result<Option<Settings>> {
    let boxes = sets::in_boxes(file, options.control.flag());
    let source = best_source(boxes, stream, options)?;
    Ok(source.and_then(|source| {
        Some(Settings {
            codec: source.sets.codec,
            config: source.sets.config()?,
            size: source.sets.picture_size()?,
            are_guessed: source.is_guessed,
        })
    }))
}

fn find_source(data: &[u8], options: &RepairOptions) -> Result<Option<Source>> {
    best_source(sets::in_boxes(data, options.control.flag()), data, options)
}

/// The candidate with which most pictures decode.
fn best_source(
    described: impl Iterator<Item = ParameterSets>,
    data: &[u8],
    options: &RepairOptions,
) -> Result<Option<Source>> {
    let trial = data.get(..TRIAL_BYTES).unwrap_or(data);
    let mut known: Vec<ParameterSets> = Vec::new();
    for sets in described.chain(sets::in_stream(trial, options.control.flag())) {
        if known.len() < MAX_CANDIDATES && !known.contains(&sets) {
            known.push(sets);
        }
    }
    let given = options.reference.as_ref().and_then(Reference::source);
    let found = known.into_iter().map(|sets| {
        let frame_time = sets.frame_time().filter(|&frame_time| is_plausible(frame_time));
        Source {
            sets,
            frame_time: frame_time.unwrap_or(DEFAULT_FRAME_TIME),
            is_rate_known: frame_time.is_some(),
            is_guessed: false,
        }
    });
    let mut best = None;
    for source in found.chain(given) {
        let score = decodable(trial, &source, options)?;
        if score > best.as_ref().map_or(0, |(score, _)| *score) {
            best = Some((score, source));
        }
    }
    if best.is_none() && !options.only_known_settings {
        best = guessed(data, options)?.map(|source| (0, source));
    }
    Ok(best.map(|(_, source)| source))
}

/// Parameter sets found by trying them out.
fn guessed(data: &[u8], options: &RepairOptions) -> Result<Option<Source>> {
    let helpers = options.threads.borrow_all();
    let (threads, cancel) = (helpers.with_own(), options.control.flag());
    for codec in likely_codecs(data, options)? {
        let units = match codec {
            #[cfg(feature = "h264")]
            VideoCodec::H264 => crate::decoders::h264::guess(data, threads, cancel)?,
            #[cfg(feature = "hevc")]
            VideoCodec::Hevc => crate::decoders::hevc::guess(data, threads, cancel)?.map(Vec::from),
            _ => None,
        };
        if let Some(units) = units {
            return Ok(source_of(codec, units, options));
        }
    }
    Ok(None)
}

/// The pictures of each codec that the data seems to have.
fn counted(data: &[u8], options: &RepairOptions) -> Result<Vec<(VideoCodec, Counted)>> {
    let cancel = options.control.flag();
    Ok(vec![
        #[cfg(feature = "h264")]
        (VideoCodec::H264, crate::decoders::h264::count_pictures(data, cancel)?),
        #[cfg(feature = "hevc")]
        (VideoCodec::Hevc, crate::decoders::hevc::count_pictures(data, cancel)?),
    ])
}

/// Whether the data is certainly one of these streams, though nobody knows its settings yet.
pub(super) fn is_stream(data: &[u8], options: &RepairOptions) -> Result<bool> {
    Ok(counted(data, options)?.iter().any(|(_, counted)| counted.is_stream()))
}

/// Codecs whose pictures the data may have, the likeliest first. Headers of H.264 are none of HEVC and the other way round, but in
/// large pictures something looks like the other codec now and then, and a search in it takes long and finds nothing.
fn likely_codecs(data: &[u8], options: &RepairOptions) -> Result<Vec<VideoCodec>> {
    /// With so few pictures of any codec chance decides.
    const FEW_PICTURES: usize = 8;
    /// Share of the pictures of the likeliest codec.
    const RARELY: usize = 8;
    let mut counted = counted(data, options)?;
    counted.sort_by_key(|(_, counted)| Reverse(counted.pictures));
    let most = counted.first().map_or(0, |(_, counted)| counted.pictures);
    counted.retain(|(_, counted)| most < FEW_PICTURES || counted.pictures * RARELY >= most);
    Ok(counted.into_iter().map(|(codec, _)| codec).collect())
}

fn source_of(codec: VideoCodec, units: Vec<Vec<u8>>, options: &RepairOptions) -> Option<Source> {
    let reference = options.reference.as_ref();
    Some(Source {
        sets: ParameterSets::new(codec, units)?,
        frame_time: reference.map_or(DEFAULT_FRAME_TIME, |reference| reference.frame_time),
        is_rate_known: reference.is_some(),
        is_guessed: true,
    })
}

fn is_plausible(frame_time: TimeBase) -> bool {
    let seconds = frame_time.seconds(1);
    seconds > 0.0 && PLAUSIBLE_RATES.contains(&seconds.recip())
}

/// Pictures at the start of the data that decode with these sets.
fn decodable(trial: &[u8], source: &Source, options: &RepairOptions) -> Result<usize> {
    let Some(found) = demuxer(trial, trial, source, &[], options)? else {
        return Ok(0);
    };
    let Some(mut decoder) = found.decoder(options) else {
        return Ok(0);
    };
    decoder.only_check();
    let first = found.pictures.iter().position(|picture| picture.is_key).unwrap_or(0);
    let mut count = 0;
    for index in first..found.pictures.len().min(first + TRIAL_PICTURES) {
        options.control.check()?;
        if let Some(packet) = found.demuxer.packet(index) {
            count += usize::from(decoder.send(&packet).is_ok());
            while decoder.skip() {}
        }
    }
    Ok(count)
}

struct Found<'a> {
    demuxer: BareDemuxer<'a>,
    pictures: Vec<Picture>,
}

impl Found<'_> {
    fn decoder(&self, options: &RepairOptions) -> Option<Box<dyn codecs::VideoDecoder + Send>> {
        codecs::open(self.demuxer.track()?, options.limits, options.control.flag()).ok()
    }
}

fn demuxer<'a>(
    data: &'a [u8],
    scanned: &[u8],
    source: &Source,
    taken: &[Range<usize>],
    options: &RepairOptions,
) -> Result<Option<Found<'a>>> {
    let (Some(recognizer), Some(config), Some((width, height))) = (
        Recognizer::new(&source.sets),
        source.sets.config(),
        source.sets.picture_size(),
    ) else {
        return Ok(None);
    };
    let pictures = scan::pictures(
        scanned,
        &recognizer,
        (&[], taken),
        options.limits,
        options.control.flag(),
    )?;
    if pictures.is_empty() {
        return Ok(None);
    }
    let samples = pictures.iter().map(|picture| BareSample {
        range: picture.range.clone(),
        key: picture.is_key,
        rank: None,
    });
    let video = VideoTrack {
        codec: source.sets.codec,
        width,
        height,
        orientation: Orientation::UPRIGHT,
        pixel_aspect: None,
        color: Default::default(),
        hdr: Default::default(),
        scanning: None,
    };
    let entry = match source.sets.codec {
        VideoCodec::Hevc => SampleEntry::Hevc,
        _ => SampleEntry::H264,
    };
    Ok(Some(Found {
        demuxer: BareDemuxer::new(data, video, entry, config, source.frame_time, samples.collect()),
        pictures,
    }))
}

/// Decodes everything once to learn the order in which the pictures are shown, which only the decoder knows.
fn find_order(found: &mut Found<'_>, options: &RepairOptions) -> Result<()> {
    let starts = found
        .pictures
        .iter()
        .enumerate()
        .filter(|(_, picture)| picture.restarts);
    let mut bounds: Vec<_> = [0].into_iter().chain(starts.map(|(index, _)| index)).collect();
    bounds.dedup();
    bounds.push(found.pictures.len());
    let next = AtomicUsize::new(0);
    let shared = &*found;
    let work = || {
        let mut orders = Vec::new();
        while let Some(&[start, end]) = bounds
            .get(next.fetch_add(1, Ordering::Relaxed)..)
            .and_then(<[_]>::first_chunk)
        {
            orders.push((start, order_of(shared, start..end, options)?));
        }
        Ok::<_, Error>(orders)
    };
    let helpers = options.threads.borrow_all();
    let orders = thread::scope(|scope| {
        let workers: Vec<_> = (0..helpers.count).map(|_| scope.spawn(work)).collect();
        let mut orders = work()?;
        for worker in workers {
            orders.extend(worker.join().map_err(|_| Error::Cancelled)??);
        }
        Ok::<_, Error>(orders)
    })?;
    let samples = found.demuxer.samples_mut();
    for (start, order) in orders {
        for (rank, index) in (start..).zip(order) {
            if let Some(sample) = samples.get_mut(index) {
                sample.rank = u32::try_from(rank).ok();
            }
        }
    }
    Ok(())
}

/// Indexes of the pictures of one part in the order the decoder shows them.
fn order_of(found: &Found<'_>, part: Range<usize>, options: &RepairOptions) -> Result<Vec<usize>> {
    let Some(mut decoder) = found.decoder(options) else {
        return Ok(Vec::new());
    };
    let mut order = Vec::new();
    for index in part {
        options.control.check()?;
        let Some(packet) = found.demuxer.packet(index) else {
            continue;
        };
        let _damage_is_judged_later = decoder.send(&Packet {
            pts: i64::try_from(index).ok(),
            ..packet
        });
        order.extend(std::iter::from_fn(|| decoder.receive()).filter_map(|frame| frame.pts));
    }
    let _damage_is_judged_later = decoder.flush();
    order.extend(std::iter::from_fn(|| decoder.receive()).filter_map(|frame| frame.pts));
    Ok(order
        .into_iter()
        .filter_map(|index| usize::try_from(index).ok())
        .collect())
}

impl Reference {
    fn source(&self) -> Option<Source> {
        Some(Source {
            sets: ParameterSets::from_config(self.codec, &self.config)?,
            frame_time: self.frame_time,
            is_rate_known: true,
            is_guessed: false,
        })
    }
}

#[cfg(all(test, feature = "h264", feature = "hevc"))]
mod tests {
    use super::*;

    #[test]
    fn units_tell_the_codec() {
        let codecs = |name: &str| {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/corpus")
                .join(name);
            likely_codecs(&std::fs::read(path).unwrap(), &RepairOptions::default()).unwrap()
        };
        assert_eq!(codecs("hevc/main.mp4"), [VideoCodec::Hevc]);
        assert_eq!(codecs("h264/main_cabac_b.mp4"), [VideoCodec::H264]);
        // nothing rules out one of them
        assert_eq!(codecs("av1/aom.mp4").len(), 2);
    }
}
