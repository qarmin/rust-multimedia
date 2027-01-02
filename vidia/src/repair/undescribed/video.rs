//! What the pictures of a track are.

use super::step;
use crate::{
    codecs::{self, parameters, samples},
    containers::undescribed::{Description, MOST_BYTES},
    decoders::common::stream_units::{LENGTH_BYTES, unit_with_length_of},
    error::Result,
    media::{Orientation, Packet, Track, TrackKind, VideoCodec, VideoTrack},
    repair::{RepairOptions, bare},
};

/// Packets looked at for their form.
const PROBE: usize = 50;
/// Of a hundred, that have to have the right form: some may be damaged.
const LEAST_RIGHT: usize = 80;
/// Key pictures that are decoded for the size, in case that the first one is damaged.
const TRIALS: usize = 4;
/// Sizes of the length fields of units, the usual one first.
const LENGTHS: [usize; 4] = [LENGTH_BYTES, 2, 1, 3];
/// Codecs whose key pictures bring all that a decoder needs, those with the clearest marks first.
const COMPLETE: [VideoCodec; 9] = [
    VideoCodec::Dv,
    VideoCodec::Mjpeg,
    VideoCodec::Vp8,
    VideoCodec::Vp9,
    VideoCodec::Mpeg2,
    VideoCodec::Mpeg4Part2,
    VideoCodec::Av1,
    VideoCodec::H264,
    VideoCodec::Hevc,
];

/// The description, and whether parts of it are only likely.
pub(super) fn describe(
    data: &[u8],
    track: &Track,
    packets: &[&Packet<'_>],
    options: &RepairOptions,
) -> Result<Option<(Description, bool)>> {
    let length_bytes = LENGTHS
        .into_iter()
        .find(|&bytes| share(packets, |data| units(bytes, data).is_some()) >= LEAST_RIGHT);
    if let Some(length_bytes) = length_bytes {
        let settings = bare::settings(data, &stream_of(length_bytes, packets), options)?;
        return Ok(settings.map(|mut settings| {
            set_length_bytes(settings.codec, &mut settings.config, length_bytes);
            let video = description(track, packets, settings.codec, settings.config, settings.size);
            (video, settings.are_guessed)
        }));
    }
    let known = match &track.kind {
        TrackKind::Video(video) if !matches!(video.codec, VideoCodec::Other(_)) => Some(video.codec),
        _ => None,
    };
    for codec in COMPLETE {
        if known.is_none_or(|known| known == codec)
            && share(packets, |data| has_form(codec, data)) >= LEAST_RIGHT
            && let Some(video) = decoded(track, packets, codec, options)
        {
            return Ok(Some((video, false)));
        }
    }
    Ok(None)
}

/// Packets of a hundred that pass a test.
fn share(packets: &[&Packet<'_>], is_right: impl Fn(&[u8]) -> bool) -> usize {
    const HUNDRED: usize = 100;
    let count = packets.len().min(PROBE);
    let right = packets.iter().take(PROBE).filter(|packet| is_right(&packet.data));
    right.count() * HUNDRED / count.max(1)
}

/// Units of H.264 or HEVC with their lengths of so many bytes in front, up to the end of the packet.
fn units(length_bytes: usize, data: &[u8]) -> Option<Vec<&[u8]>> {
    let mut units = Vec::new();
    let mut at = 0;
    while at < data.len() {
        let unit = unit_with_length_of(length_bytes, data, at).filter(|unit| !unit.is_empty())?;
        at += length_bytes + unit.len();
        units.push(unit);
    }
    (!units.is_empty()).then_some(units)
}

/// The packets one behind another, with the usual lengths.
fn stream_of(length_bytes: usize, packets: &[&Packet<'_>]) -> Vec<u8> {
    let mut stream = Vec::new();
    for packet in packets {
        if stream.len() + packet.data.len() > MOST_BYTES {
            break;
        }
        if length_bytes == LENGTH_BYTES {
            stream.extend_from_slice(&packet.data);
            continue;
        }
        for unit in units(length_bytes, &packet.data).into_iter().flatten() {
            stream.extend((unit.len() as u32).to_be_bytes());
            stream.extend_from_slice(unit);
        }
    }
    stream
}

/// Writes the size of the length fields into `avcC` or `hvcC`.
fn set_length_bytes(codec: VideoCodec, config: &mut [u8], length_bytes: usize) {
    const MASK: u8 = 3;
    let place = if codec == VideoCodec::H264 { 4 } else { 21 };
    if let Some(field) = config.get_mut(place) {
        *field = *field & !MASK | (length_bytes as u8 - 1);
    }
}

/// Type of the first unit of H.264 or HEVC behind a start code, when it is one that begins a packet.
fn first_unit(codec: VideoCodec, data: &[u8]) -> Option<u8> {
    let rest = data.strip_prefix(&[0]).unwrap_or(data).strip_prefix(&[0, 0, 1])?;
    let header = *rest.first()?;
    let (kind, is_known) = if codec == VideoCodec::H264 {
        (header & 0x1F, matches!(header & 0x1F, 1 | 5..=9))
    } else {
        (header >> 1, matches!(header >> 1, 0..=21 | 32..=35 | 39))
    };
    (is_known && header >> 7 == 0).then_some(kind)
}

/// Whether the packet brings the settings of its sequence.
fn has_sequence(codec: VideoCodec, data: &[u8]) -> bool {
    /// Of units in front of the first slice.
    const LONGEST: usize = 1 << 12;
    let start = data.get(..LONGEST).unwrap_or(data);
    memchr::memmem::find_iter(start, &[0, 0, 1])
        .filter_map(|at| start.get(at + 3))
        .any(|&header| match codec {
            VideoCodec::H264 => header & 0x9F == 7,
            _ => header >> 1 == 33,
        })
}

fn has_form(codec: VideoCodec, data: &[u8]) -> bool {
    const FRAME_MARKER_OF_VP9: u8 = 0b10;
    match codec {
        // the packets between the key pictures have no mark
        VideoCodec::Vp8 => data.len() > size_of::<u32>(),
        VideoCodec::Vp9 => data.first().is_some_and(|first| first >> 6 == FRAME_MARKER_OF_VP9),
        VideoCodec::H264 | VideoCodec::Hevc => first_unit(codec, data).is_some(),
        _ => samples::has_right_form(codec, data),
    }
}

/// Tries the codec on the key pictures, which tell the size.
fn decoded(track: &Track, packets: &[&Packet<'_>], codec: VideoCodec, options: &RepairOptions) -> Option<Description> {
    let is_key = |data: &[u8]| match codec {
        VideoCodec::H264 | VideoCodec::Hevc => has_sequence(codec, data),
        _ => parameters::key_test(codec).is_some_and(|is_key| is_key(data)),
    };
    let keys = packets.iter().filter(|packet| is_key(&packet.data)).take(TRIALS);
    keys.into_iter().find_map(|packet| {
        let codec = match codec {
            VideoCodec::Mpeg2 if !has_extension(&packet.data) => VideoCodec::Mpeg1,
            codec => codec,
        };
        configs_of(codec, &packet.data, options).into_iter().find_map(|config| {
            let trial = description(track, packets, codec, config, (0, 0));
            let opened = Track {
                kind: trial.kind.clone(),
                codec_config: trial.config.clone(),
                ..track.clone()
            };
            let mut decoder = codecs::open(&opened, options.limits, options.control.flag()).ok()?;
            decoder.send(packet).ok()?;
            let frame = decoder.receive().or_else(|| {
                decoder.flush().ok()?;
                decoder.receive()
            })?;
            let is_whole = !frame.damaged && frame.width > 0 && frame.height > 0;
            is_whole.then(|| description(track, packets, codec, trial.config, (frame.width, frame.height)))
        })
    })
}

/// What `CodecPrivate` may be for the codec, from its key picture or the references. Nothing when what is needed is nowhere.
fn configs_of(codec: VideoCodec, key: &[u8], options: &RepairOptions) -> Vec<Vec<u8>> {
    match codec {
        #[cfg(feature = "av1")]
        VideoCodec::Av1 => codecs::av1_sequence::record(key).into_iter().collect(),
        VideoCodec::Mpeg4Part2 => {
            if let Some(own) = parameters::header_finder(codec).and_then(|headers| headers(key)) {
                return vec![own.to_vec()];
            }
            let given = options
                .references
                .iter()
                .filter(|reference| reference.video.codec == codec);
            given.map(|given| given.config.clone()).collect()
        }
        _ => vec![Vec::new()],
    }
}

/// `sequence_extension`, which MPEG-1 does not have.
fn has_extension(data: &[u8]) -> bool {
    const SEQUENCE_EXTENSION: [u8; 4] = [0, 0, 1, 0xB5];
    const LONGEST_HEADER: usize = 160;
    let start = data.get(..LONGEST_HEADER).unwrap_or(data);
    memchr::memmem::find(start, &SEQUENCE_EXTENSION).is_some()
}

fn description(
    track: &Track,
    packets: &[&Packet<'_>],
    codec: VideoCodec,
    config: Vec<u8>,
    (width, height): (u32, u32),
) -> Description {
    Description {
        track: track.id,
        kind: TrackKind::Video(VideoTrack {
            codec,
            width,
            height,
            orientation: Orientation::UPRIGHT,
            pixel_aspect: None,
            color: Default::default(),
            hdr: Default::default(),
            scanning: None,
        }),
        sound: None,
        config,
        frame_rate: even_rate(track, packets),
    }
}

/// Pictures a second when all but a few are the same time apart.
fn even_rate(track: &Track, packets: &[&Packet<'_>]) -> Option<f64> {
    const LEAST_EVEN: usize = 90;
    const HUNDRED: usize = 100;
    /// Times are rounded to a tick, at both ends.
    const TOLERANCE: f64 = 1.5;
    let step = step(track, packets)?;
    let mut times: Vec<i64> = packets.iter().filter_map(|packet| packet.pts).collect();
    times.sort_unstable();
    let tick = track.time_base.seconds(1);
    let is_even = |pair: &&[i64]| match pair {
        [first, second] => ((second - first) as f64 - step / tick).abs() <= TOLERANCE,
        _ => false,
    };
    let even = times.windows(2).filter(is_even).count();
    (even * HUNDRED >= times.len().saturating_sub(1) * LEAST_EVEN).then(|| rounded(step.recip()))
}

/// The usual rate that is meant, as times in milliseconds tell it only roughly.
fn rounded(rate: f64) -> f64 {
    const NTSC: f64 = 1000.0 / 1001.0;
    const CLOSE: f64 = 0.0004;
    const USUAL: [f64; 12] = [
        24.0 * NTSC,
        24.0,
        25.0,
        30.0 * NTSC,
        30.0,
        50.0,
        60.0 * NTSC,
        60.0,
        120.0 * NTSC,
        120.0,
        15.0,
        12.5,
    ];
    let distance = |usual: &f64| (rate / usual - 1.0).abs();
    let closest = USUAL.into_iter().min_by(|a, b| distance(a).total_cmp(&distance(b)));
    closest.filter(|usual| distance(usual) < CLOSE).unwrap_or(rate)
}
