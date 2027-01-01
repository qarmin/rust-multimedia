//! AVI files without a description. Their chunks have no times, so the length of the sound tells the rate of the pictures.

use super::{LEAST_PACKETS, video};
use crate::{
    codecs::{rate::rate_of_times, samples::dv_frame_time},
    containers::{
        AviDemuxer, StreamKind,
        mp4::bare::{SoundEntry, SoundSample},
        undescribed::SoundName,
    },
    error::Result,
    media::{Packet, TimeBase, TrackKind, VideoCodec},
    repair::{
        Method, RepairOptions, Repaired, SEARCH_SHARE,
        reference::with_codec,
        salvage,
        sound::{self, ChunkSound, Gap},
    },
};

const DEFAULT_FRAME_TIME: TimeBase = TimeBase::new(1, 25);

struct Pictures {
    track: u32,
    codec: VideoCodec,
    config: Vec<u8>,
    size: (u32, u32),
    are_guessed: bool,
}

pub(super) fn repair<'a>(data: &'a [u8], options: &RepairOptions) -> Result<Option<Repaired<'a>>> {
    let cancel = options.control.flag();
    let Some(found) = AviDemuxer::undescribed(data, options.limits, cancel) else {
        return Ok(None);
    };
    let remains = &found.remains;
    let of_track = |id: u32| -> Vec<&Packet<'_>> {
        let packets = remains.packets.iter();
        packets
            .filter(|packet| packet.track == id && !packet.data.is_empty())
            .collect()
    };
    let mut pictures = None;
    for track in remains.tracks.iter().filter(|track| track.video().is_some()) {
        let packets = of_track(track.id);
        if packets.len() >= LEAST_PACKETS
            && let Some((description, are_guessed)) = video::describe(data, track, &packets, options)?
            && let TrackKind::Video(video) = description.kind
        {
            pictures = Some(Pictures {
                track: track.id,
                codec: video.codec,
                config: description.config,
                size: (video.width, video.height),
                are_guessed,
            });
            break;
        }
    }
    let Some(pictures) = pictures else { return Ok(None) };
    let known = known_rate(&pictures, &of_track(pictures.track), options);
    let mut measured = None;
    let mut kinds = Vec::new();
    let sounds = remains.tracks.iter();
    let sounds = sounds.filter(|track| matches!(track.kind, TrackKind::Audio { .. }));
    let mut is_complete = true;
    for track in sounds {
        let (gaps, count) = gaps(&remains.packets, pictures.track, track.id);
        let rate = known.map(|time| time.seconds(1).recip());
        let Some(found) = sound::of_chunks(data, &gaps, count, rate, options)? else {
            is_complete = false;
            continue;
        };
        measured = measured.or(Some(found.frame_time));
        match described(&found) {
            Some(kind) => kinds.push((track.id, kind)),
            None => is_complete = false,
        }
    }
    let (width, height) = pictures.size;
    kinds.push((
        pictures.track,
        StreamKind::Video {
            codec: pictures.codec,
            width,
            height,
            config: pictures.config,
            frame_time: measured.or(known).unwrap_or(DEFAULT_FRAME_TIME),
        },
    ));
    let (head, first) = found.describe(&kinds);
    let demuxer = AviDemuxer::with_description(data, &head, first, options.limits, cancel)?;
    let options = options.for_part(SEARCH_SHARE);
    let result = salvage::salvage(Box::new(demuxer), data, Method::DescriptionRebuilt, None, &options)?;
    Ok(result.map(|result| Repaired {
        output: result.output.with_input(data),
        method: result.method,
        has_guessed_settings: pictures.are_guessed,
        sound_lost: result.sound_lost.filter(|_| is_complete),
        ..result
    }))
}

/// Seconds of a picture as the video or a reference tells it.
fn known_rate(pictures: &Pictures, packets: &[&Packet<'_>], options: &RepairOptions) -> Option<TimeBase> {
    const LOOKED_AT: usize = 100;
    let given = with_codec(&options.references, pictures.codec, pictures.size);
    let given = given.first().and_then(|&place| options.references.get(place));
    let own = || match pictures.codec {
        VideoCodec::Mpeg4Part2 => {
            let mut stream = pictures.config.clone();
            for packet in packets.iter().take(LOOKED_AT) {
                stream.extend_from_slice(&packet.data);
            }
            let (rate, per) = rate_of_times(&stream)?;
            Some(TimeBase::new(per, rate))
        }
        VideoCodec::Dv => packets.iter().find_map(|packet| dv_frame_time(&packet.data)),
        _ => None,
    };
    given.map(|reference| reference.frame_time).or_else(own)
}

/// The chunks of a track of sound, and the number of all pictures.
fn gaps(packets: &[Packet<'_>], video: u32, sound: u32) -> (Vec<Gap>, usize) {
    let mut pictures = 0;
    let mut gaps = Vec::new();
    for packet in packets {
        if packet.track == video {
            pictures += 1;
        } else if packet.track == sound && !packet.data.is_empty() {
            let start = packet.offset as usize;
            gaps.push(Gap {
                range: start..start + packet.data.len(),
                pictures,
            });
        }
    }
    (gaps, pictures)
}

fn described(
    ChunkSound {
        sound,
        starts,
        first_frame,
        ..
    }: &ChunkSound,
) -> Option<StreamKind> {
    let first = sound.samples.first()?;
    let (name, config, sample_bytes) = match &sound.entry {
        SoundEntry::Aac(config) => (SoundName::Aac, config.clone(), 0),
        SoundEntry::Mpeg => (SoundName::of_mpeg(first_frame)?, Vec::new(), 0),
        SoundEntry::Ac3(_) => (SoundName::Ac3, Vec::new(), 0),
        SoundEntry::Eac3(_) => (SoundName::EnhancedAc3, Vec::new(), 0),
        SoundEntry::Pcm {
            bytes,
            is_big_endian: false,
        } => (SoundName::Plain, Vec::new(), *bytes),
        SoundEntry::Law { is_a } => (SoundName::Law { is_a: *is_a }, Vec::new(), 1),
        SoundEntry::Pcm { .. } | SoundEntry::Amr { .. } => return None,
    };
    let is_plain = matches!(name, SoundName::Plain | SoundName::Law { .. });
    let is_whole = |sample: &&SoundSample| {
        let chunk = starts.binary_search(&sample.range.start);
        chunk.is_ok_and(|at| starts.get(at + 1) == Some(&sample.range.end))
    };
    // the first and the last chunk may be cut
    const MOST_CUT: usize = 2;
    let whole = sound.samples.iter().filter(is_whole).count();
    let is_framed = !is_plain && whole + MOST_CUT >= sound.samples.len() && whole + MOST_CUT >= starts.len() - 1;
    if !is_framed && matches!(sound.entry, SoundEntry::Aac(_)) {
        return None;
    }
    let bytes: usize = sound.samples.iter().map(|sample| sample.range.len()).sum();
    let samples: u64 = sound.samples.iter().map(|sample| u64::from(sample.duration)).sum();
    let bytes_per_second = if is_plain {
        sound.rate * u32::from(sample_bytes) * u32::from(sound.channels)
    } else {
        (bytes as f64 * f64::from(sound.rate) / samples.max(1) as f64).round() as u32
    };
    Some(StreamKind::Sound {
        name,
        config,
        rate: sound.rate,
        channels: sound.channels,
        sample_bytes,
        samples_per_chunk: is_framed.then_some(first.duration),
        bytes_per_second,
    })
}
