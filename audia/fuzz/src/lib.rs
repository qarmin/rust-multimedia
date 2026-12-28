//! What the targets and the program that makes their seeds share.

use std::time::Duration;

use audia::{
    Control, Limits,
    media::{AdpcmKind, Codec, DsdLayout, Endian, GsmPacking, PcmEncoding, PcmLayout, TimeBase, Track, TrackLabel},
    samples::Channels,
};

/// Parts the packets in the input of the target `decode`; unlikely in coded sound.
const MARKER: &[u8] = b"PACK";
const SAMPLE_RATE: u32 = 44_100;

/// Every codec, some of them in several forms. The first byte of the input of `decode` is a position in it.
const CODECS: [Codec; 41] = [
    Codec::Flac,
    pcm(PcmEncoding::Signed, Endian::Little, 2),
    pcm(PcmEncoding::Signed, Endian::Big, 3),
    pcm(PcmEncoding::Unsigned, Endian::Little, 1),
    pcm(PcmEncoding::Float, Endian::Little, 4),
    pcm(PcmEncoding::Float, Endian::Big, 8),
    pcm(PcmEncoding::ALaw, Endian::Little, 1),
    Codec::Mp1,
    Codec::Mp2,
    Codec::Mp3,
    Codec::Vorbis,
    Codec::Aac,
    Codec::Alac,
    Codec::Opus,
    Codec::Ac3,
    Codec::Eac3,
    Codec::Adpcm(AdpcmKind::Microsoft),
    Codec::Adpcm(AdpcmKind::Ima),
    Codec::Adpcm(AdpcmKind::ImaOf { bits: 3 }),
    Codec::Adpcm(AdpcmKind::QuickTime),
    Codec::Adpcm(AdpcmKind::Adx),
    Codec::Adpcm(AdpcmKind::G722),
    Codec::Adpcm(AdpcmKind::G726 {
        bits: 3,
        endian: Endian::Big,
    }),
    Codec::WavPack,
    Codec::Ape,
    Codec::Sbc,
    Codec::TrueHd,
    Codec::Mlp,
    Codec::Nellymoser,
    Codec::Adpcm(AdpcmKind::Dfpwm),
    Codec::Adpcm(AdpcmKind::Yamaha),
    Codec::Adpcm(AdpcmKind::Creative),
    Codec::Adpcm(AdpcmKind::Dialogic),
    Codec::Adpcm(AdpcmKind::Flash),
    Codec::Musepack7,
    Codec::Musepack8,
    Codec::Speex,
    Codec::Dsd(DsdLayout {
        channel_bytes: 4096,
        is_lowest_first: true,
    }),
    Codec::Dsd(DsdLayout {
        channel_bytes: 1,
        is_lowest_first: false,
    }),
    Codec::Gsm(GsmPacking::Bytes33),
    Codec::Gsm(GsmPacking::Bytes65),
];

const fn pcm(encoding: PcmEncoding, endian: Endian, bytes: u8) -> Codec {
    let bits = bytes * 8;
    Codec::Pcm(PcmLayout {
        encoding,
        endian,
        bytes,
        bits,
    })
}

/// Tight, so that the fuzzer sees many short files instead of long silence.
pub fn control() -> Control {
    let mut limits = Limits::default();
    limits.max_packet_bytes = 1 << 22;
    limits.max_silence = Duration::from_secs(2);
    Control {
        limits,
        ..Control::default()
    }
}

/// Input of the target `decode`: the codec, the number of channels, then the configuration and the packets with markers between them. `None` for codecs that are not in the list.
pub fn decoder_input(track: &Track, packets: &[Vec<u8>]) -> Option<Vec<u8>> {
    let codec = CODECS.iter().position(|codec| *codec == track.codec)?;
    let mut input = vec![codec as u8, track.channels.count() as u8];
    input.extend(&track.codec_config);
    for packet in packets {
        input.extend(MARKER);
        input.extend(packet);
    }
    Some(input)
}

/// The opposite of [`decoder_input`] for any bytes.
pub fn track_and_packets(input: &[u8]) -> Option<(Track, Vec<&[u8]>)> {
    let (&[codec, channels], mut data) = input.split_first_chunk()?;
    let mut parts = Vec::new();
    while let Some(at) = data.windows(MARKER.len()).position(|window| window == MARKER) {
        parts.push(&data[..at]);
        data = &data[at + MARKER.len()..];
    }
    parts.push(data);
    let codec = CODECS[usize::from(codec) % CODECS.len()];
    let sample_format = match codec {
        Codec::Pcm(layout) => layout.sample_format(),
        _ => audia::samples::SampleFormat::I16,
    };
    let track = Track {
        id: 1,
        codec,
        sample_rate: SAMPLE_RATE,
        channels: Channels::new(u16::from(channels).max(1)),
        sample_format,
        time_base: TimeBase::of_samples(SAMPLE_RATE),
        samples: None,
        label: TrackLabel::NONE,
        coded_bytes: None,
        codec_config: parts.remove(0).to_vec(),
    };
    Some((track, parts))
}
