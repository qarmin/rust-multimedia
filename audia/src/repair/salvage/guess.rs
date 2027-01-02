//! Finds out how the sound of an MP4 is coded when nothing in the file describes it any more.

use super::{Locator, Place, Ruler, hear, packet_of, walk};
#[cfg(feature = "mp3")]
use crate::codecs::mpeg::header::FrameHeader as MpegHeader;
use crate::{
    codecs,
    containers::mp4::writer::{Description, boxed},
    error::Result,
    input::Input,
    media::{Codec, TimeBase, Track, TrackLabel},
    samples::{AudioBuffer, Channels, SampleFormat},
};

/// A description under which the first packets make sense.
#[derive(Debug, Clone)]
pub(super) struct Guess {
    pub(super) track: Track,
    pub(super) description: Description,
    /// Ticks in front of the first sample that is played.
    pub(super) start: i64,
}

/// Packets that are tried with every description.
const TRIED: usize = 64;
/// Bytes in which an encoder names itself.
const START_BYTES: usize = 1 << 16;
/// Fewer that follow each other may be chance, unless they have this many bytes or reach to the end.
const LEAST: usize = 3;
const LEAST_BYTES: u64 = 1 << 12;

/// The description under which most packets follow each other from the start of the sound and most of them can be decoded.
pub(super) fn guess(input: &mut Input<'_>, region: &std::ops::Range<u64>) -> Result<Option<Guess>> {
    let mut best: Vec<(Guess, u64)> = Vec::new();
    let mut most = 0;
    let start = input.up_to(region.start, START_BYTES)?.to_vec();
    for candidate in candidates(&start) {
        let Some(ruler) = Ruler::new(&candidate.track) else {
            continue;
        };
        let mut locator = Locator::new(input, ruler, region.clone(), Vec::new());
        let (count, end) = locator.count_from(region.start, TRIED)?;
        let is_no_chance = count >= LEAST || end - region.start >= LEAST_BYTES || end == region.end;
        if count < most.max(1) || !is_no_chance {
            continue;
        }
        if count > most {
            most = count;
            best.clear();
        }
        best.push((candidate, end));
    }
    let mut chosen = None;
    let mut fewest = (usize::MAX, true);
    for (mut candidate, end) in best {
        // Where frames end does not depend on every detail, but high frequencies rarely make sense with a wrong rate.
        let faults = (
            faults(input, &candidate.track, region.start..end)?,
            is_unusual(&candidate.track, &start),
        );
        if faults < fewest {
            fewest = faults;
            candidate.start = delay_of(&candidate.track, &start);
            chosen = Some(candidate);
        }
    }
    Ok(chosen)
}

/// Decoders play a single channel of AAC under a description with two, but hardly an encoder writes that.
fn is_unusual(track: &Track, start: &[u8]) -> bool {
    /// The kind of the first element stands in the first bits.
    const KIND_SHIFT: u32 = 5;
    const SINGLE: u8 = 0;
    const PAIR: u8 = 1;
    let kind = start.first().map(|first| first >> KIND_SHIFT);
    track.codec == Codec::Aac
        && match track.channels.count() {
            1 => kind == Some(PAIR),
            2 => kind == Some(SINGLE),
            _ => false,
        }
}

/// How many of the first packets cannot be decoded.
fn faults(input: &mut Input<'_>, track: &Track, place: std::ops::Range<u64>) -> Result<usize> {
    let found = walk(input, track, place)?;
    let track = hear(input, track, &found)?;
    let Ok(mut decoder) = codecs::open(&track, input.control()) else {
        return Ok(usize::MAX);
    };
    let mut samples = AudioBuffer::default();
    let mut faults = 0;
    for piece in &found.pieces {
        if let Place::File { offset, bytes } = piece.place {
            let data = input.exactly(offset, bytes as usize, "a packet")?;
            faults += usize::from(decoder.verify(&packet_of(data, offset), &mut samples).is_err());
        }
    }
    Ok(faults)
}

/// Some encoders write their name into the first frames, and their delay is known.
fn delay_of(track: &Track, start: &[u8]) -> i64 {
    const FFMPEG: &[u8] = b"Lavc";
    const LAME: &[u8] = b"LAME";
    const DELAY_OF_FFMPEG: i64 = 1024;
    /// With the delay of the decoder.
    const DELAY_OF_LAME: i64 = 576 + 529;
    /// Of the transform, which files usually leave out.
    const DELAY_OF_AC3: i64 = 256;
    let has = |name: &[u8]| start.windows(name.len()).any(|bytes| bytes == name);
    match track.codec {
        Codec::Aac if has(FFMPEG) => DELAY_OF_FFMPEG,
        Codec::Mp3 if has(LAME) => DELAY_OF_LAME,
        Codec::Ac3 | Codec::Eac3 => DELAY_OF_AC3,
        _ => 0,
    }
}

/// Descriptions that may fit, the most common ones first.
#[cfg_attr(
    not(any(feature = "flac", feature = "mp3", feature = "ac3")),
    expect(unused_variables, reason = "packets of the others do not describe themselves")
)]
fn candidates(start: &[u8]) -> Vec<Guess> {
    [
        #[cfg(feature = "aac")]
        aac::candidates().collect::<Vec<_>>(),
        #[cfg(feature = "alac")]
        alac::candidates().collect(),
        #[cfg(feature = "flac")]
        flac(start).into_iter().collect(),
        #[cfg(feature = "mp3")]
        mpeg(start).into_iter().collect(),
        #[cfg(feature = "ac3")]
        surround(start).into_iter().collect(),
        // Without any of them nothing can be guessed.
        Vec::new(),
    ]
    .concat()
}

fn guess_of(codec: Codec, (rate, channels): (u32, Channels), config: &[u8], entry: Vec<u8>) -> Guess {
    Guess {
        track: Track {
            id: 0,
            codec,
            sample_rate: rate,
            channels,
            sample_format: SampleFormat::F32,
            time_base: TimeBase::of_samples(rate),
            samples: None,
            label: TrackLabel::NONE,
            coded_bytes: None,
            codec_config: config.to_vec(),
        },
        description: Description { entry, time_rate: rate },
        start: 0,
    }
}

/// An entry of `stsd`.
fn entry(kind: [u8; 4], (rate, channels, bits): (u32, u16, u16), config: &[u8]) -> Vec<u8> {
    const RESERVED_AND_INDEX: [u8; 8] = [0, 0, 0, 0, 0, 0, 0, 1];
    let rate = u16::try_from(rate).unwrap_or(0);
    let fields = [
        &RESERVED_AND_INDEX[..],
        &[0; 8],
        &channels.to_be_bytes(),
        &bits.to_be_bytes(),
        &[0; 4],
        &rate.to_be_bytes(),
        &[0; 2],
        config,
    ];
    boxed(kind, &fields)
}

/// An entry that says from the start what a player otherwise only learns from the first frame of HE-AAC, which may be a silent one. `track` is the output, `None` for anything else.
#[cfg(feature = "aac")]
pub(super) fn entry_of_replicated(track: &Track) -> Option<Vec<u8>> {
    aac::entry_of_replicated(track)
}

/// The box `esds`.
#[cfg(any(feature = "aac", feature = "mp3"))]
fn descriptors(object_type: u8, config: &[u8]) -> Vec<u8> {
    const STREAM: u8 = 3;
    const DECODER: u8 = 4;
    const DECODER_CONFIG: u8 = 5;
    const SYNC: u8 = 6;
    const SOUND_STREAM: u8 = 5 << 2 | 1;
    let described = |tag: u8, parts: &[&[u8]]| {
        let len = parts.iter().map(|part| part.len()).sum::<usize>() as u8;
        [&[tag, len][..], &parts.concat()].concat()
    };
    let config = if config.is_empty() {
        Vec::new()
    } else {
        described(DECODER_CONFIG, &[config])
    };
    // The size of the buffer and the bit rates are not known.
    let decoder = described(DECODER, &[&[object_type, SOUND_STREAM], &[0; 11], &config]);
    let stream = described(STREAM, &[&[0; 3], &decoder, &described(SYNC, &[&[2]])]);
    boxed(*b"esds", &[&[0; 4], &stream])
}

#[cfg(feature = "aac")]
mod aac {
    use super::{Codec, Guess, Track, descriptors, entry, guess_of};
    use crate::codecs::aac::AacConfig;

    /// In the list of the format.
    const RATES: u16 = 12;
    const OBJECT_TYPE: u8 = 0x40;
    const LOW_COMPLEXITY: u16 = 2;

    pub(super) fn entry_of_replicated(track: &Track) -> Option<Vec<u8>> {
        const REPLICATED: u32 = 5;
        const WITH_STEREO: u32 = 29;
        let &[c0, c1] = track
            .codec_config
            .first_chunk()
            .filter(|_| track.codec_config.len() == 2)?;
        let config = u32::from(u16::from_be_bytes([c0, c1]));
        let core = AacConfig::parse(&track.codec_config).ok()?;
        let (rate, channels) = (config >> 7 & 15, config >> 3 & 15);
        let output = (0..RATES).find(|&rate| rate_at(rate) == Some(track.sample_rate))?;
        if track.codec != Codec::Aac || core.sample_rate.checked_mul(2) != Some(track.sample_rate) {
            return None;
        }
        let kind = if track.channels.count() > core.channels().count() {
            WITH_STEREO
        } else {
            REPLICATED
        };
        let fields = [
            (kind, 5),
            (rate, 4),
            (channels, 4),
            (u32::from(output), 4),
            (config >> 11, 5),
        ];
        let bits = fields.into_iter().fold(0, |bits, (value, count)| bits << count | value);
        const USED_BITS: u32 = 22;
        let config = (bits << (u32::BITS - USED_BITS)).to_be_bytes();
        let fields = (track.sample_rate, track.channels.count(), 16);
        Some(entry(*b"mp4a", fields, &descriptors(OBJECT_TYPE, &config)))
    }

    fn rate_at(place: u16) -> Option<u32> {
        AacConfig::parse(&config_of(place, 1))
            .ok()
            .map(|config| config.sample_rate)
    }

    /// `AudioSpecificConfig` of AAC-LC.
    fn config_of(rate: u16, channels: u16) -> [u8; 2] {
        (LOW_COMPLEXITY << 11 | rate << 7 | channels << 3).to_be_bytes()
    }

    pub(super) fn candidates() -> impl Iterator<Item = Guess> {
        AacConfig::usual().map(|(config, parsed)| {
            let layout = (parsed.sample_rate, parsed.channels());
            let fields = (layout.0, layout.1.count(), 16);
            let entry = entry(*b"mp4a", fields, &descriptors(OBJECT_TYPE, &config));
            guess_of(Codec::Aac, layout, &config, entry)
        })
    }
}

#[cfg(feature = "alac")]
mod alac {
    use super::{Codec, Guess, entry, guess_of};
    use crate::{codecs::alac::AlacConfig, containers::mp4::writer::boxed};

    const FRAME_SAMPLES: u32 = 4096;
    /// History, start and limit of the adaptive codes; every known encoder uses these.
    const RATES: [u8; 3] = [40, 10, 14];
    const LONGEST_RUN: u16 = 255;
    /// The packets do not tell it.
    const USUAL_RATE: u32 = 44_100;

    pub(super) fn candidates() -> impl Iterator<Item = Guess> {
        [16_u8, 24, 20, 32].into_iter().flat_map(|bits| {
            [2_u8, 1, 6, 3, 4, 5, 7, 8].into_iter().filter_map(move |channels| {
                let config = [
                    &FRAME_SAMPLES.to_be_bytes()[..],
                    &[0, bits],
                    &RATES,
                    &[channels],
                    &LONGEST_RUN.to_be_bytes(),
                    &[0; 8],
                    &USUAL_RATE.to_be_bytes(),
                ]
                .concat();
                let layout = AlacConfig::parse(&config).ok()?.channels();
                let cookie = boxed(*b"alac", &[&[0; 4], &config]);
                let fields = (USUAL_RATE, u16::from(channels), u16::from(bits));
                let entry = entry(*b"alac", fields, &cookie);
                Some(guess_of(Codec::Alac, (USUAL_RATE, layout), &config, entry))
            })
        })
    }
}

/// Every frame describes itself.
#[cfg(feature = "flac")]
fn flac(start: &[u8]) -> Option<Guess> {
    use crate::codecs::flac::{FrameHeader, StreamInfo, channel_layout};
    const STREAM_INFO_IS_LAST: [u8; 4] = [0x80, 0, 0, StreamInfo::BYTES as u8];
    let header = FrameHeader::parse(start)?;
    let format = header.format(None)?;
    let config = StreamInfo::of_frame(&header, format).to_bytes();
    let description = boxed(*b"dfLa", &[&[0; 4], &STREAM_INFO_IS_LAST, &config]);
    let fields = (format.sample_rate, u16::from(format.channels), u16::from(format.bits));
    let entry = entry(*b"fLaC", fields, &description);
    let layout = (format.sample_rate, channel_layout(format.channels));
    Some(guess_of(Codec::Flac, layout, &config, entry))
}

#[cfg(feature = "mp3")]
fn mpeg(start: &[u8]) -> Option<Guess> {
    use crate::{codecs::mpeg::header::Layer, containers::mp4::MPEG_1_AUDIO};
    let header = MpegHeader::parse(start).filter(|header| header.layer == Layer::III)?;
    let layout = (header.sample_rate(), header.channels());
    let fields = (layout.0, layout.1.count(), 16);
    let entry = entry(*b"mp4a", fields, &descriptors(MPEG_1_AUDIO, &[]));
    Some(guess_of(Codec::Mp3, layout, &[], entry))
}

#[cfg(feature = "ac3")]
fn surround(start: &[u8]) -> Option<Guess> {
    use crate::codecs::ac3::{describe::description_of, header::Group};
    let group = Group::parse(start)?;
    let (codec, kind, description) = if group.first.is_enhanced {
        (Codec::Eac3, *b"ec-3", *b"dec3")
    } else {
        (Codec::Ac3, *b"ac-3", *b"dac3")
    };
    let layout = (group.first.sample_rate, group.channels());
    let fields = (layout.0, layout.1.count(), 16);
    let entry = entry(kind, fields, &boxed(description, &[&description_of(start)?]));
    Some(guess_of(codec, layout, &[], entry))
}

impl Guess {
    /// From another file of the same recorder.
    pub(super) fn of_reference(reference: &crate::repair::Reference) -> Option<Self> {
        let sound = reference.of_mp4()?;
        Some(Self {
            track: sound.track.clone(),
            description: sound.description.clone(),
            start: sound.start,
        })
    }
}
