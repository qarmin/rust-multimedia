//! What the sound or the text of a track is.

use super::{super::sound::ReferenceSound, step};
use crate::{
    codecs::{
        aac::RATES,
        sound::{
            dts,
            search::{FORMATS, Kind},
        },
    },
    containers::undescribed::{Description, SoundName},
    media::{AudioCodec, Packet, Track, TrackKind},
    repair::RepairOptions,
};

/// Packets looked at.
const PROBE: usize = 60;
/// Of a hundred, that have to agree: some may be damaged.
const LEAST_RIGHT: usize = 80;
const HUNDRED: usize = 100;
/// Part by which the length of packets may differ from what their times tell.
const TOLERANCE: f64 = 0.03;

pub(super) fn describe(track: &Track, packets: &[&Packet<'_>], options: &RepairOptions) -> Option<Description> {
    let step = step(track, packets);
    let packets: Vec<&[u8]> = packets.iter().take(PROBE).map(|packet| &*packet.data).collect();
    let (sound, kind, config) = framed(&packets, step, options)
        .or_else(|| flac(&packets))
        .or_else(|| dts(&packets))
        .or_else(|| opus(&packets, step?))
        .or_else(|| is_text(&packets).then_some((SoundName::PlainText, TrackKind::Other, Vec::new())))?;
    Some(Description {
        track: track.id,
        kind,
        sound: Some(sound),
        config,
        frame_rate: None,
    })
}

type Found = (SoundName, TrackKind, Vec<u8>);

fn is_most(count: usize, packets: &[&[u8]]) -> bool {
    count * HUNDRED >= packets.len() * LEAST_RIGHT
}

const fn audio(codec: AudioCodec, sample_rate: u32, channels: u16) -> TrackKind {
    TrackKind::Audio {
        codec,
        sample_rate,
        channels,
    }
}

/// What all but a few values are.
fn usual<T: PartialEq>(values: impl Iterator<Item = T>, packets: &[&[u8]]) -> Option<T> {
    let values: Vec<T> = values.collect();
    let count = |wanted: &T| values.iter().filter(|value| *value == wanted).count();
    let best = values.iter().position(|value| is_most(count(value), packets))?;
    values.into_iter().nth(best)
}

/// AAC, AC-3 and MPEG audio, whose frames say where they end: that has to be the end of the packet.
fn framed(packets: &[&[u8]], step: Option<f64>, options: &RepairOptions) -> Option<Found> {
    let given = options.reference.as_ref().and_then(|reference| reference.sound());
    let given_format = given.and_then(ReferenceSound::format);
    let formats = FORMATS.iter().map(|(format, _)| *format);
    for format in given_format.into_iter().chain(formats) {
        let frames = packets.iter().filter_map(|packet| {
            let frame = format.frame(packet).filter(|frame| frame.bytes == packet.len())?;
            Some((frame.kind, frame.samples))
        });
        let Some((kind, samples)) = usual(frames, packets) else {
            continue;
        };
        let measured = step.map(|step| f64::from(samples) / step);
        let rate = kind.rate().or_else(|| closest_rate(measured?))?;
        let first = packets.iter().find(|packet| format.frame(packet).is_some())?;
        let sound = name(kind, first)?;
        let is_given = given.is_some_and(|given| given_format == Some(format) && given.rate == rate);
        let config = given.filter(|_| is_given).map(|given| given.config.clone());
        let config = config.unwrap_or_else(|| kind.config(rate));
        return Some((sound, audio(kind.codec(), rate, kind.channels()), config));
    }
    None
}

fn name(kind: Kind, frame: &[u8]) -> Option<SoundName> {
    Some(match kind {
        Kind::Aac(_) => SoundName::Aac,
        Kind::Ac3 { is_enhanced: false, .. } => SoundName::Ac3,
        Kind::Ac3 { is_enhanced: true, .. } => SoundName::EnhancedAc3,
        Kind::Mpeg { .. } => return SoundName::of_mpeg(frame),
        Kind::Amr { .. } => return None,
    })
}

fn closest_rate(measured: f64) -> Option<u32> {
    let distance = |rate: &u32| (measured / f64::from(*rate) - 1.0).abs();
    let closest = RATES.into_iter().min_by(|a, b| distance(a).total_cmp(&distance(b)));
    closest.filter(|rate| distance(rate) < TOLERANCE)
}

/// A frame header of FLAC, RFC 9639 section 9.1.
struct FlacHeader {
    block: u32,
    rate: u32,
    channels: u16,
    bits: u8,
}

impl FlacHeader {
    /// `None` also for the rare streams that keep some of it only in the lost settings.
    fn read(data: &[u8]) -> Option<Self> {
        const RATES: [u32; 11] = [
            88_200, 176_400, 192_000, 8000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000, 96_000,
        ];
        const LONGEST_NUMBER: u32 = 7;
        const STEREO_FORMS: std::ops::RangeInclusive<u8> = 8..=10;
        let &[0xFF, 0xF8 | 0xF9, sizes, form, number, ..] = data else {
            return None;
        };
        let number_bytes = match number.leading_ones() {
            0 => 1,
            count @ 2..=LONGEST_NUMBER => count as usize,
            _ => return None,
        };
        let behind = data.get(4 + number_bytes..)?;
        let block = match sizes >> 4 {
            1 => 192,
            code @ 2..=5 => 576 << (code - 2),
            6 => u32::from(*behind.first()?) + 1,
            7 => u32::from(u16::from_be_bytes(*behind.first_chunk()?)) + 1,
            code @ 8..=15 => 256 << (code - 8),
            _ => return None,
        };
        let rate = *RATES.get(usize::from(sizes & 0xF).checked_sub(1)?)?;
        let channels = match form >> 4 {
            code @ 0..=7 => u16::from(code) + 1,
            code if STEREO_FORMS.contains(&code) => 2,
            _ => return None,
        };
        let bits = match form >> 1 & 7 {
            1 => 8,
            2 => 12,
            4 => 16,
            5 => 20,
            6 => 24,
            7 => 32,
            _ => return None,
        };
        Some(Self {
            block,
            rate,
            channels,
            bits,
        })
    }
}

fn flac(packets: &[&[u8]]) -> Option<Found> {
    const LEAST_BLOCK: u32 = 16;
    let headers: Vec<_> = packets.iter().filter_map(|packet| FlacHeader::read(packet)).collect();
    let (rate, channels, bits) = usual(
        headers.iter().map(|header| (header.rate, header.channels, header.bits)),
        packets,
    )?;
    let block = headers.iter().map(|header| header.block).max()?.max(LEAST_BLOCK);
    let block = u16::try_from(block).unwrap_or(u16::MAX).to_be_bytes();
    // STREAMINFO of section 8.2: the sizes of the frames, the number of samples and the checksum are unknown
    let mut info = [block, block].concat();
    info.extend([0; 6]);
    let packed = u64::from(rate) << 44 | u64::from(channels - 1) << 41 | u64::from(bits - 1) << 36;
    info.extend(packed.to_be_bytes());
    info.extend([0; 16]);
    let config = [&b"fLaC\x80\0\0\x22"[..], &info].concat();
    Some((SoundName::Flac, audio(AudioCodec::Flac, rate, channels), config))
}

fn dts(packets: &[&[u8]]) -> Option<Found> {
    let cores = packets.iter().filter_map(|packet| dts::Core::read(packet));
    let (rate, channels) = usual(cores.map(|core| (core.rate, core.channels)), packets)?;
    Some((SoundName::Dts, audio(AudioCodec::Dts, rate, channels), Vec::new()))
}

/// The first byte of a packet of Opus says how long it is, RFC 6716 section 3.1, which has to be what the times say.
fn opus(packets: &[&[u8]], step: f64) -> Option<Found> {
    const RATE: u32 = 48_000;
    const STEREO: u8 = 0b100;
    /// What all encoders in use put in front.
    const SKIPPED: u16 = 312;
    let durations = packets.iter().filter_map(|packet| opus_duration(packet));
    let duration = usual(durations, packets)?;
    if (duration / step - 1.0).abs() > TOLERANCE {
        return None;
    }
    let stereo = packets
        .iter()
        .filter(|packet| packet.first().is_some_and(|first| first & STEREO != 0));
    let channels = if stereo.count() > 0 { 2 } else { 1 };
    let mut head = b"OpusHead\x01".to_vec();
    head.push(channels);
    head.extend(SKIPPED.to_le_bytes());
    head.extend(RATE.to_le_bytes());
    head.extend([0; 3]);
    Some((SoundName::Opus, audio(AudioCodec::Opus, RATE, channels.into()), head))
}

/// In seconds.
fn opus_duration(packet: &[u8]) -> Option<f64> {
    const LONGEST: f64 = 0.12;
    const SPEECH: [f64; 4] = [0.01, 0.02, 0.04, 0.06];
    const HYBRID: [f64; 2] = [0.01, 0.02];
    const MUSIC: [f64; 4] = [0.0025, 0.005, 0.01, 0.02];
    let &first = packet.first()?;
    let mode = usize::from(first >> 3);
    let frame = match mode {
        0..=11 => SPEECH.get(mode % 4),
        12..=15 => HYBRID.get(mode % 2),
        _ => MUSIC.get(mode % 4),
    }?;
    let count = match first & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => packet.get(1)? & 0x3F,
    };
    let duration = frame * f64::from(count);
    (count > 0 && duration <= LONGEST).then_some(duration)
}

/// Subtitles without any marks of a format.
fn is_text(packets: &[&[u8]]) -> bool {
    const LEAST_LETTERS: usize = 2;
    let is_plain = |packet: &&&[u8]| {
        std::str::from_utf8(packet).is_ok_and(|text| {
            let is_odd = |letter: char| letter.is_control() && !matches!(letter, '\n' | '\r' | '\t');
            text.chars().filter(|letter| letter.is_alphabetic()).count() >= LEAST_LETTERS && !text.contains(is_odd)
        })
    };
    packets.iter().filter(is_plain).count() == packets.len()
}
