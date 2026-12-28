//! The track of sound in an MP4 file.

use std::io;

use super::{
    LANGUAGE_UNDETERMINED, MATRIX, NORMAL_SPEED, TRACK_ENABLED_IN_MOVIE, TRACK_ID, data_reference, descriptors,
    full_box, places, put32, write_box,
};
use crate::encoders::mux::sound::{OPUS_FAMILY_AT, OPUS_HEAD, SoundCodec, SoundStream};

const OBJECT_AAC: u8 = 0x40;
const OBJECT_MPEG1: u8 = 0x6B;
const OBJECT_MPEG2: u8 = 0x69;
const STREAM_TYPE_AUDIO: u8 = 0x15;
pub(super) const SOUND_TRACK_ID: u32 = TRACK_ID + 1;

#[derive(Debug, Clone, Copy)]
struct SoundSample {
    offset: u64,
    size: u32,
    /// In samples of each channel.
    duration: u32,
}

pub(super) struct SoundTrack {
    stream: SoundStream,
    samples: Vec<SoundSample>,
}

impl SoundTrack {
    pub(super) const fn new(stream: SoundStream) -> Self {
        Self {
            stream,
            samples: Vec::new(),
        }
    }

    pub(super) fn add(&mut self, offset: u64, size: usize, duration: u32) -> io::Result<()> {
        self.samples.push(SoundSample {
            offset,
            size: u32::try_from(size).map_err(|_| io::ErrorKind::InvalidInput)?,
            duration,
        });
        Ok(())
    }

    /// Everything in samples of each channel, with the lead.
    fn length(&self) -> u64 {
        self.samples.iter().map(|sample| u64::from(sample.duration)).sum()
    }

    /// How long it is heard, in ticks of the movie.
    pub(super) fn duration(&self, timescale: u32) -> u32 {
        let heard = self.length().saturating_sub(u64::from(self.stream.lead));
        let ticks = u128::from(heard) * u128::from(timescale) / u128::from(self.stream.sample_rate);
        u32::try_from(ticks).unwrap_or(u32::MAX)
    }

    pub(super) fn write(&self, moov: &mut Vec<u8>, timescale: u32, wide: bool) {
        /// 1.0 in front of 16 reserved bits.
        const FULL_VOLUME: u32 = 0x0100 << 16;
        let duration = self.duration(timescale);
        write_box(moov, *b"trak", |trak| {
            full_box(trak, *b"tkhd", TRACK_ENABLED_IN_MOVIE, |out| {
                put32(out, &[0, 0, SOUND_TRACK_ID, 0, duration, 0, 0, 0, FULL_VOLUME]);
                put32(out, &MATRIX);
                put32(out, &[0, 0]);
            });
            if self.stream.lead > 0 {
                write_box(trak, *b"edts", |edts| {
                    full_box(edts, *b"elst", 0, |out| {
                        put32(out, &[1, duration, self.stream.lead, NORMAL_SPEED]);
                    });
                });
            }
            write_box(trak, *b"mdia", |mdia| {
                full_box(mdia, *b"mdhd", 0, |out| {
                    let length = u32::try_from(self.length()).unwrap_or(u32::MAX);
                    put32(out, &[0, 0, self.stream.sample_rate, length]);
                    out.extend_from_slice(&LANGUAGE_UNDETERMINED.to_be_bytes());
                    out.extend_from_slice(&[0; 2]);
                });
                full_box(mdia, *b"hdlr", 0, |out| {
                    put32(out, &[0]);
                    out.extend_from_slice(b"soun");
                    out.extend_from_slice(&[0; 12]);
                    out.extend_from_slice(b"SoundHandler\0");
                });
                write_box(mdia, *b"minf", |minf| {
                    full_box(minf, *b"smhd", 0, |out| put32(out, &[0]));
                    data_reference(minf);
                    write_box(minf, *b"stbl", |stbl| self.write_tables(stbl, wide));
                });
            });
        });
    }

    fn write_tables(&self, stbl: &mut Vec<u8>, wide: bool) {
        full_box(stbl, *b"stsd", 0, |out| {
            put32(out, &[1]);
            sound_entry(out, &self.stream);
        });
        full_box(stbl, *b"stts", 0, |out| {
            let runs = self.samples.chunk_by(|a, b| a.duration == b.duration);
            put32(out, &[runs.clone().count() as u32]);
            runs.for_each(|run| put32(out, &[run.len() as u32, run[0].duration]));
        });
        let samples: Vec<_> = self.samples.iter().map(|sample| (sample.offset, sample.size)).collect();
        places(stbl, &samples, wide);
    }
}

/// `AudioSampleEntry` with the settings of the codec.
fn sound_entry(out: &mut Vec<u8>, stream: &SoundStream) {
    const LOWEST_MPEG1_RATE: u32 = 32_000;
    const BITS: u16 = 16;
    const FLAC_MARKER: usize = 4;
    let kind = match stream.codec {
        SoundCodec::Aac | SoundCodec::Mp3 => *b"mp4a",
        SoundCodec::Opus => *b"Opus",
        SoundCodec::Flac => *b"fLaC",
    };
    write_box(out, kind, |out| {
        out.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 1]);
        out.extend_from_slice(&[0; 8]);
        out.extend_from_slice(&stream.channels.to_be_bytes());
        out.extend_from_slice(&BITS.to_be_bytes());
        // higher rates have no place here, decoders go by the settings
        let rate = u16::try_from(stream.sample_rate).map_or(0, |rate| u32::from(rate) << 16);
        put32(out, &[0, rate]);
        let config = &stream.codec_config;
        match stream.codec {
            SoundCodec::Aac => descriptors(out, OBJECT_AAC, STREAM_TYPE_AUDIO, config),
            SoundCodec::Mp3 => {
                let is_mpeg1 = stream.sample_rate >= LOWEST_MPEG1_RATE;
                let object = if is_mpeg1 { OBJECT_MPEG1 } else { OBJECT_MPEG2 };
                descriptors(out, object, STREAM_TYPE_AUDIO, &[]);
            }
            SoundCodec::Opus => write_box(out, *b"dOps", |out| opus_settings(out, config)),
            SoundCodec::Flac => full_box(out, *b"dfLa", 0, |out| {
                out.extend_from_slice(config.get(FLAC_MARKER..).unwrap_or_default());
            }),
        }
    });
}

/// An `OpusHead` as MP4 has it: without its name, as version 0 and with the most significant bytes first.
fn opus_settings(out: &mut Vec<u8>, head: &[u8]) {
    const VERSION: u8 = 0;
    const CHANNELS_AT: usize = 9;
    let Some((fixed, table)) = head.split_first_chunk::<OPUS_HEAD>() else {
        return;
    };
    out.extend([VERSION, fixed[CHANNELS_AT]]);
    // samples to skip, rate and gain
    for number in [10..12, 12..16, 16..18] {
        out.extend(fixed[number].iter().rev());
    }
    out.push(fixed[OPUS_FAMILY_AT]);
    out.extend_from_slice(table);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(codec: SoundCodec, codec_config: &[u8]) -> SoundStream {
        SoundStream {
            codec,
            sample_rate: 48_000,
            channels: 2,
            lead: 312,
            codec_config: codec_config.to_vec(),
        }
    }

    #[test]
    fn opus_has_its_numbers_the_other_way_round() {
        let mut out = Vec::new();
        let head = b"OpusHead\x01\x02\x38\x01\x80\xBB\0\0\x05\0\0";
        sound_entry(&mut out, &stream(SoundCodec::Opus, head));
        assert_eq!(out[4..8], *b"Opus");
        assert_eq!(out[24..28], [0, 2, 0, 16], "channels and bits");
        assert_eq!(out[32..36], [0xBB, 0x80, 0, 0], "rate");
        assert_eq!(out[36..], *b"\0\0\0\x13dOps\0\x02\x01\x38\0\0\xBB\x80\0\x05\0");
    }

    #[test]
    fn the_lead_is_not_heard() {
        let mut track = SoundTrack::new(stream(SoundCodec::Mp3, &[]));
        for index in 0..3 {
            track.add(100 + 10 * index, 10, 960).unwrap();
        }
        assert_eq!(track.duration(1000), (3 * 960 - 312) / 48);
        let mut out = Vec::new();
        track.write(&mut out, 1000, false);
        let content = |kind: &[u8; 4]| {
            let start = out.windows(4).position(|bytes| bytes == kind).unwrap();
            // behind the kind and the flags
            out[start + 8..]
                .as_chunks()
                .0
                .iter()
                .map(|&bytes| u32::from_be_bytes(bytes))
                .take(4)
                .collect::<Vec<_>>()
        };
        assert_eq!(content(b"elst"), [1, 53, 312, NORMAL_SPEED]);
        assert_eq!(content(b"stts")[..3], [1, 3, 960]);
        assert_eq!(content(b"stco"), [3, 100, 110, 120]);
    }
}
