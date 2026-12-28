//! Finds out how the packets of a track are coded.

use alloc::{vec, vec::Vec};

use super::survey::FoundPacket;
#[cfg(feature = "aac")]
use crate::{
    codecs,
    media::{Codec, TimeBase, Trim},
    samples::{AudioBuffer, SampleFormat},
};
use crate::{
    error::Result,
    input::Input,
    media::{Packet, Track, TrackLabel},
};

/// Fewer packets may be anything.
const LEAST_PACKETS: usize = 3;
/// Two of the usual sample rates differ by 8 % at least.
const TOLERANCE: f64 = 0.03;
/// Nanoseconds of a tick in nearly all files.
const USUAL_SCALE: f64 = 1e6;
const NANOSECONDS: f64 = 1e9;

/// A description of a track that fits its packets.
#[derive(Debug)]
pub(super) struct Guess {
    /// As Matroska names the codec.
    pub(super) codec: &'static [u8],
    pub(super) config: Vec<u8>,
    pub(super) sample_rate: u32,
    pub(super) channels: u16,
    /// Mean time from packet to packet in ticks.
    pub(super) step: Option<f64>,
    /// Nanoseconds of a tick, measured with the packets.
    pub(super) scale: Option<f64>,
}

struct Sample {
    place: FoundPacket,
    data: Vec<u8>,
}

/// What the packets of a codec are like. The last field are the samples of each of them.
type Described = (&'static [u8], Vec<u8>, (u32, u16), Vec<u32>);

/// The description of the track with these packets, `None` when they are no sound that describes itself.
pub(super) fn guess(input: &mut Input<'_>, packets: &[FoundPacket]) -> Result<Option<Guess>> {
    let limit = input.control().limits.max_packet_bytes as u64;
    if packets.len() < LEAST_PACKETS || packets.iter().any(|packet| packet.bytes == 0 || packet.bytes > limit) {
        return Ok(None);
    }
    let mut samples = Vec::with_capacity(packets.len());
    for &place in packets {
        let data = input.up_to(place.offset, place.bytes as usize)?;
        // The last one of a cut file.
        if data.len() as u64 == place.bytes {
            samples.push(Sample {
                place,
                data: data.to_vec(),
            });
        }
    }
    if samples.len() < LEAST_PACKETS {
        return Ok(None);
    }
    let described = [ac3, truehd, mpeg, flac].iter().find_map(|describe| describe(&samples));
    let described = match described {
        Some(described) => Some(described),
        None => aac(input, &samples)?.or_else(|| opus(&samples)),
    };
    Ok(
        described.map(|(codec, config, (sample_rate, channels), lengths)| Guess {
            codec,
            config,
            sample_rate,
            channels,
            step: ticks_per(&samples, &vec![1; samples.len()]),
            scale: ticks_per(&samples, &lengths).map(|ticks| NANOSECONDS / f64::from(sample_rate) / ticks),
        }),
    )
}

/// Mean ticks for each unit of `lengths`, one of which belongs to each packet.
fn ticks_per(samples: &[Sample], lengths: &[u32]) -> Option<f64> {
    let (mut ticks, mut units) = (0, 0_u64);
    let mut start = samples.first()?.place;
    let mut waiting = 0_u64;
    for (sample, &length) in samples.iter().zip(lengths) {
        let place = sample.place;
        if place.is_time_whole != start.is_time_whole {
            (start, waiting) = (place, 0);
        } else if place.ticks > start.ticks {
            ticks += place.ticks - start.ticks;
            units += waiting;
            (start, waiting) = (place, 0);
        }
        waiting += u64::from(length);
    }
    (ticks > 0 && units > 0).then(|| ticks as f64 / units as f64)
}

/// Whether ticks of the usual length give the samples of the packets.
fn has_usual_times(samples: &[Sample], sample_rate: u32, lengths: &[u32]) -> bool {
    ticks_per(samples, lengths)
        .is_some_and(|ticks| (ticks * f64::from(sample_rate) * USUAL_SCALE / NANOSECONDS - 1.0).abs() < TOLERANCE)
}

#[cfg(feature = "ac3")]
fn ac3(samples: &[Sample]) -> Option<Described> {
    use crate::codecs::ac3::header::{Group, samples_in_packet};
    let first = Group::parse(&samples.first()?.data)?;
    let lengths = samples.iter().map(|sample| {
        let group = Group::parse(&sample.data).filter(|group| group.is_same_stream(&first))?;
        samples_in_packet(&sample.data, sample.data.len() as u64).filter(|_| group.bytes <= sample.data.len())
    });
    let lengths = lengths.collect::<Option<Vec<_>>>()?;
    let name: &[u8] = if first.first.is_enhanced { b"A_EAC3" } else { b"A_AC3" };
    let layout = (first.first.sample_rate, first.channels().count());
    Some((name, Vec::new(), layout, lengths))
}

/// Each packet is a unit whose length it tells, and some of them describe the stream.
#[cfg(feature = "truehd")]
fn truehd(samples: &[Sample]) -> Option<Described> {
    use crate::codecs::truehd::{MajorSync, is_one_unit};
    let sync = samples.iter().find_map(|sample| MajorSync::parse(&sample.data))?;
    let are_units = |sample: &Sample| is_one_unit(&sample.data, sample.data.len() as u64);
    let lengths = vec![sync.unit_samples() as u32; samples.len()];
    let name: &[u8] = if sync.is_mlp { b"A_MLP" } else { b"A_TRUEHD" };
    let layout = (sync.sample_rate, sync.channels().count());
    samples
        .iter()
        .all(are_units)
        .then_some((name, Vec::new(), layout, lengths))
}

#[cfg(feature = "mp3")]
fn mpeg(samples: &[Sample]) -> Option<Described> {
    use crate::codecs::mpeg::header::{FrameHeader, Layer};
    let first = FrameHeader::parse(&samples.first()?.data)?;
    let lengths = samples.iter().map(|sample| {
        let header = FrameHeader::parse(&sample.data).filter(|header| header.is_same_stream(first))?;
        let is_whole = header.is_free_format() || header.frame_bytes(None) == Some(sample.data.len());
        is_whole.then(|| header.samples())
    });
    let lengths = lengths.collect::<Option<Vec<_>>>()?;
    let name: &[u8] = match first.layer {
        Layer::I => b"A_MPEG/L1",
        Layer::II => b"A_MPEG/L2",
        Layer::III => b"A_MPEG/L3",
    };
    let layout = (first.sample_rate(), first.channels().count());
    Some((name, Vec::new(), layout, lengths))
}

#[cfg(feature = "flac")]
fn flac(samples: &[Sample]) -> Option<Described> {
    use crate::codecs::flac::{FrameHeader, StreamInfo};
    const START: [u8; 8] = [b'f', b'L', b'a', b'C', 0x80, 0, 0, StreamInfo::BYTES as u8];
    let header = FrameHeader::parse(&samples.first()?.data)?;
    let format = header.format(None)?;
    let lengths = samples.iter().map(|sample| {
        let header = FrameHeader::parse(&sample.data).filter(|header| header.format(None) == Some(format))?;
        Some(u32::from(header.block_size))
    });
    let lengths = lengths.collect::<Option<Vec<_>>>()?;
    let info = StreamInfo::of_frame(&header, format).to_bytes();
    let layout = (format.sample_rate, u16::from(format.channels));
    Some((b"A_FLAC", [&START[..], &info].concat(), layout, lengths))
}

/// Nothing in its packets tells the sample rate, so the times or the decoder have to.
#[cfg(feature = "aac")]
fn aac(input: &Input<'_>, samples: &[Sample]) -> Result<Option<Described>> {
    const FRAME_SAMPLES: u32 = 1024;
    let lengths = vec![FRAME_SAMPLES; samples.len()];
    let mut best = (0, None);
    let mut out = AudioBuffer::default();
    for needs_usual_times in [true, false] {
        for (config, parsed) in codecs::aac::AacConfig::usual() {
            if has_usual_times(samples, parsed.sample_rate, &lengths) != needs_usual_times {
                continue;
            }
            let track = Track {
                id: 0,
                codec: Codec::Aac,
                sample_rate: parsed.sample_rate,
                channels: parsed.channels(),
                sample_format: SampleFormat::F32,
                time_base: TimeBase::of_samples(parsed.sample_rate),
                samples: None,
                label: TrackLabel::NONE,
                coded_bytes: None,
                codec_config: config.to_vec(),
            };
            let mut decoder = codecs::open(&track, input.control())?;
            let mut good = 0;
            for sample in samples {
                good += usize::from(decoder.decode(&packet_of(sample), &mut out).is_ok());
            }
            if good > best.0 {
                best = (good, Some((config, parsed)));
            }
        }
        // Where frames begin inside of lost sound, the first may be damaged.
        if best.0 + 1 >= samples.len() {
            break;
        }
        best = (0, None);
    }
    Ok(best.1.map(|(config, parsed)| {
        let layout = (parsed.sample_rate, parsed.channels().count());
        (&b"A_AAC"[..], config.to_vec(), layout, lengths)
    }))
}

#[cfg(feature = "aac")]
fn packet_of(sample: &Sample) -> Packet<'_> {
    Packet {
        track: 0,
        offset: sample.place.offset,
        time: None,
        duration: None,
        trim: Trim::default(),
        new_track: None,
        data: (&sample.data[..]).into(),
    }
}

/// Any byte may begin a packet, but its length has to fit the times.
#[cfg(feature = "opus")]
fn opus(samples: &[Sample]) -> Option<Described> {
    use crate::codecs::opus::{Head, SAMPLE_RATE, duration};
    let lengths = samples.iter().map(|sample| duration(&sample.data));
    let lengths = lengths.collect::<Option<Vec<_>>>()?;
    if !has_usual_times(samples, SAMPLE_RATE, &lengths) {
        return None;
    }
    let layout = (SAMPLE_RATE, Head::GUESSED_CHANNELS);
    Some((b"A_OPUS", Head::guessed(), layout, lengths))
}

#[cfg(not(feature = "truehd"))]
const fn truehd(_samples: &[Sample]) -> Option<Described> {
    None
}

#[cfg(not(feature = "ac3"))]
const fn ac3(_samples: &[Sample]) -> Option<Described> {
    None
}

#[cfg(not(feature = "mp3"))]
const fn mpeg(_samples: &[Sample]) -> Option<Described> {
    None
}

#[cfg(not(feature = "flac"))]
const fn flac(_samples: &[Sample]) -> Option<Described> {
    None
}

#[cfg(not(feature = "aac"))]
#[expect(clippy::unnecessary_wraps, reason = "the real one may be stopped")]
const fn aac(_input: &Input<'_>, _samples: &[Sample]) -> Result<Option<Described>> {
    Ok(None)
}

#[cfg(not(feature = "opus"))]
const fn opus(_samples: &[Sample]) -> Option<Described> {
    None
}
