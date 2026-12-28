//! A movie box without a sample, for tracks that come from another container.

use std::ops::Range;

use super::{
    account::{write_name, write_story},
    assembly::{DEFAULT_FTYP, FTYP, add_to_box, put, write_box, write_full_box},
    boxes::{FourCc, kind},
};
use crate::{
    containers::convert::{NewKind, NewTrack, Pcm, PcmValue, SoundCodec, SoundFormat, Story},
    error::{Error, Result},
    media::{Orientation, Rotation},
};

const ONE: u32 = 1 << 16;
const MOVIE_SCALE: u32 = 1000;

/// The matrix of ISO/IEC 14496-12 section 6.2.2.
fn matrix(orientation: Orientation) -> [u32; 9] {
    const LAST: u32 = 1 << 30;
    const MINUS: u32 = ONE.wrapping_neg();
    let (a, b, c, d) = match orientation.rotation {
        Rotation::None => (ONE, 0, 0, ONE),
        Rotation::Clockwise90 => (0, ONE, MINUS, 0),
        Rotation::Half => (MINUS, 0, 0, MINUS),
        Rotation::Clockwise270 => (0, MINUS, ONE, 0),
    };
    let (a, b) = if orientation.mirrored {
        (a.wrapping_neg(), b.wrapping_neg())
    } else {
        (a, b)
    };
    [a, b, 0, c, d, 0, 0, 0, LAST]
}

fn put_all(out: &mut Vec<u8>, values: &[u32]) {
    for &value in values {
        put(out, value);
    }
}

fn write_descriptor(out: &mut Vec<u8>, tag: u8, content: &[u8]) {
    const GROUPS: [u32; 3] = [21, 14, 7];
    const MORE: u32 = 0x80;
    const VALUE: u32 = 0x7F;
    let length = content.len() as u32;
    out.push(tag);
    out.extend(GROUPS.map(|shift| (length >> shift & VALUE | MORE) as u8));
    out.push((length & VALUE) as u8);
    out.extend_from_slice(content);
}

/// `esds` of ISO/IEC 14496-14 section 5.6.
fn write_stream(out: &mut Vec<u8>, object_type: u8, config: &[u8]) {
    const STREAM: u8 = 3;
    const DECODER: u8 = 4;
    const SETTINGS: u8 = 5;
    const SYNC: u8 = 6;
    const PREDEFINED_FOR_MP4: u8 = 2;
    /// With the reserved bit behind it.
    const SOUND: u8 = 5 << 2 | 1;
    /// The buffer and the two bit rates.
    const UNKNOWN: [u8; 11] = [0; 11];
    let mut decoder = vec![object_type, SOUND];
    decoder.extend(UNKNOWN);
    if !config.is_empty() {
        write_descriptor(&mut decoder, SETTINGS, config);
    }
    // no number and no flags
    let mut stream = vec![0; 3];
    write_descriptor(&mut stream, DECODER, &decoder);
    write_descriptor(&mut stream, SYNC, &[PREDEFINED_FOR_MP4]);
    write_full_box(out, *b"esds", 0, |out| write_descriptor(out, STREAM, &stream));
}

/// `OpusSpecificBox`: the same fields as in `OpusHead`, but with the highest byte first.
fn write_opus(out: &mut Vec<u8>, head: &[u8]) {
    const VERSION: u8 = 0;
    const FIXED: usize = 19;
    const FAMILY_AT: usize = 18;
    const CHANNELS_AT: usize = 9;
    /// Samples to skip, rate and gain.
    const NUMBERS: [Range<usize>; 3] = [10..12, 12..16, 16..18];
    let Some((fixed, rest)) = head.split_first_chunk::<FIXED>() else {
        return;
    };
    out.extend([VERSION, fixed[CHANNELS_AT]]);
    for number in NUMBERS {
        out.extend(fixed.iter().take(number.end).skip(number.start).rev());
    }
    out.push(fixed[FAMILY_AT]);
    if fixed[FAMILY_AT] != 0 {
        out.extend_from_slice(rest);
    }
}

/// ISO/IEC 23003-5 section 4.1, and `chnl` of ISO/IEC 14496-12 section 12.2.4 for the usual order of channels.
fn write_pcm(out: &mut Vec<u8>, pcm: Pcm, channels: u16) {
    const IS_LITTLE: u8 = 1;
    /// `ChannelConfiguration` of ISO/IEC 23091-3 for one and two channels.
    const MOST_KNOWN_CHANNELS: u16 = 2;
    const STREAM_HAS_CHANNELS: u8 = 1;
    if channels <= MOST_KNOWN_CHANNELS {
        write_full_box(out, *b"chnl", 0, |out| {
            out.extend([STREAM_HAS_CHANNELS, channels as u8]);
            // no channel is left out
            out.extend([0; 8]);
        });
    }
    write_full_box(out, *b"pcmC", 0, |out| {
        out.extend([if pcm.is_big_endian { 0 } else { IS_LITTLE }, pcm.bits as u8]);
    });
}

fn write_sound(out: &mut Vec<u8>, sound: &SoundFormat) -> Result<()> {
    const AAC: u8 = 0x40;
    const MPEG1: u8 = 0x6B;
    const MPEG2: u8 = 0x69;
    const LOWEST_MPEG1_RATE: u32 = 32_000;
    const BITS: u16 = 16;
    const FLAC_NAME: usize = 4;
    let unsupported = || Error::Unsupported("this kind of sound in MP4".to_owned());
    let bits = match &sound.codec {
        SoundCodec::Pcm(pcm) => pcm.bits,
        _ => BITS,
    };
    let name: FourCc = match sound.codec {
        SoundCodec::Aac(_) | SoundCodec::Mpeg(_) => *b"mp4a",
        SoundCodec::Ac3(_) => *b"ac-3",
        SoundCodec::Eac3(_) => *b"ec-3",
        SoundCodec::Opus(_) => *b"Opus",
        SoundCodec::Flac(_) => *b"fLaC",
        SoundCodec::Alac(_) => *b"alac",
        SoundCodec::Pcm(pcm) => match pcm.value {
            PcmValue::Signed if pcm.bits >= BITS => *b"ipcm",
            PcmValue::Float => *b"fpcm",
            _ => return Err(unsupported()),
        },
        SoundCodec::Vorbis(_) | SoundCodec::Dts | SoundCodec::Wave(_) => return Err(unsupported()),
    };
    write_box(out, name, |out| {
        out.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 1]);
        out.extend_from_slice(&[0; 8]);
        out.extend_from_slice(&sound.channels.to_be_bytes());
        out.extend_from_slice(&bits.to_be_bytes());
        put(out, 0);
        // higher rates have no place here, decoders go by the settings
        put(out, u16::try_from(sound.rate).map_or(0, |rate| u32::from(rate) << 16));
        match &sound.codec {
            SoundCodec::Aac(config) => write_stream(out, AAC, config),
            SoundCodec::Mpeg(_) => {
                let is_first = sound.rate >= LOWEST_MPEG1_RATE;
                write_stream(out, if is_first { MPEG1 } else { MPEG2 }, &[]);
            }
            SoundCodec::Ac3(content) => write_box(out, *b"dac3", |out| out.extend_from_slice(content)),
            SoundCodec::Eac3(content) => write_box(out, *b"dec3", |out| out.extend_from_slice(content)),
            SoundCodec::Opus(head) => write_box(out, *b"dOps", |out| write_opus(out, head)),
            SoundCodec::Flac(metadata) => write_full_box(out, *b"dfLa", 0, |out| {
                out.extend_from_slice(metadata.get(FLAC_NAME..).unwrap_or_default());
            }),
            SoundCodec::Alac(settings) => write_full_box(out, *b"alac", 0, |out| out.extend_from_slice(settings)),
            SoundCodec::Pcm(pcm) => write_pcm(out, *pcm, sound.channels),
            SoundCodec::Vorbis(_) | SoundCodec::Dts | SoundCodec::Wave(_) => {}
        }
    });
    Ok(())
}

/// The description of timed text, 3GPP TS 26.245 section 5.16: white at the bottom of the picture.
fn write_text(out: &mut Vec<u8>) {
    const ENTRY: [u8; 8] = [0, 0, 0, 0, 0, 0, 0, 1];
    const NOWHERE_SCROLLING: [u8; 4] = [0; 4];
    const CENTRE_AND_BOTTOM: [u8; 2] = [1, 0xFF];
    const NO_BACKGROUND: [u8; 4] = [0; 4];
    const WHOLE_TRACK: [u8; 8] = [0; 8];
    const FONT: u8 = 1;
    const SIZE: u8 = 18;
    const NAME: &[u8] = b"Sans-Serif";
    write_box(out, *b"tx3g", |out| {
        out.extend(ENTRY);
        out.extend(NOWHERE_SCROLLING);
        out.extend(CENTRE_AND_BOTTOM);
        out.extend(NO_BACKGROUND);
        out.extend(WHOLE_TRACK);
        // for all characters, not bold and in white
        out.extend([0, 0, 0, 0, 0, FONT, 0, SIZE, 0xFF, 0xFF, 0xFF, 0xFF]);
        write_box(out, *b"ftab", |out| {
            out.extend([0, 1, 0, FONT, NAME.len() as u8]);
            out.extend_from_slice(NAME);
        });
    });
}

fn write_track(out: &mut Vec<u8>, track: &NewTrack<'_>) -> Result<()> {
    /// Enabled and part of the movie.
    const SHOWN: u32 = 3;
    const FULL_VOLUME: u32 = 0x0100 << 16;
    let mut entry = Vec::new();
    let (handler, orientation, volume): (FourCc, _, _) = match &track.kind {
        NewKind::Video(video, orientation) => {
            let described = video.mp4_entry.as_deref();
            entry.extend_from_slice(described.ok_or_else(|| Error::Unsupported("this codec in MP4".to_owned()))?);
            (*b"vide", *orientation, 0)
        }
        NewKind::Sound(sound) => {
            write_sound(&mut entry, sound)?;
            (*b"soun", Orientation::UPRIGHT, FULL_VOLUME)
        }
        NewKind::Text => {
            write_text(&mut entry);
            (*b"sbtl", Orientation::UPRIGHT, 0)
        }
    };
    write_box(out, kind::TRAK, |out| {
        write_box(out, kind::TKHD, |out| {
            put_all(out, &[SHOWN, 0, 0, track.number, 0, 0, 0, 0, 0, volume]);
            put_all(out, &matrix(orientation));
            // the size comes with the video
            put_all(out, &[0, 0]);
        });
        write_box(out, kind::MDIA, |out| {
            write_full_box(out, kind::MDHD, 0, |out| {
                put_all(
                    out,
                    &[0, 0, track.scale, 0, u32::from(track.label.language.packed()) << 16],
                );
            });
            write_full_box(out, kind::HDLR, 0, |out| {
                put(out, 0);
                out.extend_from_slice(&handler);
                put_all(out, &[0, 0, 0]);
                out.push(0);
            });
            write_box(out, kind::MINF, |out| {
                match track.kind {
                    NewKind::Video(..) => write_box(out, *b"vmhd", |out| put_all(out, &[1, 0, 0])),
                    NewKind::Sound(_) => write_full_box(out, *b"smhd", 0, |out| put(out, 0)),
                    NewKind::Text => write_full_box(out, *b"nmhd", 0, |_| {}),
                }
                write_box(out, *b"dinf", |out| {
                    write_full_box(out, *b"dref", 0, |out| {
                        put(out, 1);
                        // the data is in this file
                        write_box(out, *b"url ", |out| put(out, 1));
                    });
                });
                write_box(out, kind::STBL, |out| {
                    write_full_box(out, kind::STSD, 0, |out| {
                        put(out, 1);
                        out.extend_from_slice(&entry);
                    });
                    write_full_box(out, kind::STSZ, 0, |out| put_all(out, &[0, 0]));
                });
            });
        });
        write_name(out, track.label);
    });
    Ok(())
}

pub(in crate::containers) fn empty_file(tracks: &[NewTrack<'_>], story: &Story) -> Result<Vec<u8>> {
    const FULL_VOLUME: u32 = 0x0100 << 16;
    let mut entries = Vec::new();
    for track in tracks {
        write_track(&mut entries, track)?;
    }
    let mut moov = Vec::new();
    write_box(&mut moov, kind::MOOV, |out| {
        write_full_box(out, kind::MVHD, 0, |out| {
            put_all(out, &[0, 0, MOVIE_SCALE, 0, ONE, FULL_VOLUME, 0, 0]);
            put_all(out, &matrix(Orientation::UPRIGHT));
            put_all(out, &[0; 6]);
            put(out, tracks.len() as u32 + 1);
        });
    });
    let mut file = Vec::new();
    write_box(&mut file, FTYP, |out| out.extend_from_slice(DEFAULT_FTYP));
    write_story(&mut entries, story);
    file.extend(add_to_box(moov, &entries));
    Ok(file)
}
