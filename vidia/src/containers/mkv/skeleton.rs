//! A Matroska file without a packet, for tracks that come from another container.

use super::{
    account::{TOPICS, WHOLE_FILE},
    element::id,
    tracks::NANOSECONDS,
    writer::{DEFAULT_HEADER, write_element, write_unsigned},
};
use crate::{
    containers::convert::{Chapter, NewKind, NewTrack, Note, Pcm, PcmValue, SoundCodec, SoundFormat, Story},
    error::{Error, Result},
    media::Rotation,
};

/// Degrees around the upright axis: what was left is right afterwards.
const HALF_TURN: f64 = 180.0;
const TYPE_VIDEO: u64 = 1;
const TYPE_AUDIO: u64 = 2;
const TYPE_SUBTITLE: u64 = 17;
const NAME: &[u8] = b"vidia";

/// Nanoseconds that Opus needs in front of a place to sound right there, RFC 7845 section 4.6.
const OPUS_PRE_ROLL: u64 = 80_000_000;

const fn pcm_name(pcm: Pcm) -> Option<&'static str> {
    const BYTE: u16 = 8;
    match (pcm.value, pcm.is_big_endian) {
        (PcmValue::Float, false) => Some("A_PCM/FLOAT/IEEE"),
        // samples of eight bits have no sign here
        (PcmValue::Signed, _) if pcm.bits == BYTE => None,
        (PcmValue::Unsigned, _) | (PcmValue::Signed, false) => Some("A_PCM/INT/LIT"),
        (PcmValue::Signed, true) => Some("A_PCM/INT/BIG"),
        (PcmValue::Float, true) => None,
    }
}

/// Nanoseconds at the start that are not shown, from an `OpusHead`.
fn opus_delay(head: &[u8]) -> u64 {
    const SKIPPED_AT: usize = 10;
    const RATE: u64 = 48_000;
    let skipped = head.get(SKIPPED_AT..).and_then(|rest| rest.first_chunk());
    skipped.map_or(0, |bytes| {
        u64::from(u16::from_le_bytes(*bytes)) * u64::from(NANOSECONDS) / RATE
    })
}

fn write_sound(entry: &mut Vec<u8>, sound: &SoundFormat) -> Result<()> {
    let layer;
    let (name, settings): (&str, &[u8]) = match &sound.codec {
        SoundCodec::Aac(config) => ("A_AAC", config),
        SoundCodec::Mpeg(number) => {
            layer = format!("A_MPEG/L{number}");
            (&layer, &[])
        }
        SoundCodec::Ac3(_) => ("A_AC3", &[]),
        SoundCodec::Eac3(_) => ("A_EAC3", &[]),
        SoundCodec::Opus(head) => ("A_OPUS", head),
        SoundCodec::Flac(metadata) => ("A_FLAC", metadata),
        SoundCodec::Alac(settings) => ("A_ALAC", settings),
        SoundCodec::Vorbis(headers) => ("A_VORBIS", headers),
        SoundCodec::Dts => ("A_DTS", &[]),
        SoundCodec::Pcm(pcm) => {
            let name = pcm_name(*pcm);
            let missing = || Error::Unsupported("this kind of uncompressed sound in Matroska".to_owned());
            (name.ok_or_else(missing)?, &[])
        }
        SoundCodec::Wave(format) => ("A_MS/ACM", format),
    };
    write_element(entry, id::CODEC_ID, name.as_bytes());
    if !settings.is_empty() {
        write_element(entry, id::CODEC_PRIVATE, settings);
    }
    if let SoundCodec::Opus(head) = &sound.codec {
        write_unsigned(entry, id::CODEC_DELAY, opus_delay(head));
        write_unsigned(entry, id::SEEK_PRE_ROLL, OPUS_PRE_ROLL);
    }
    let mut audio = Vec::new();
    write_element(&mut audio, id::SAMPLING_FREQUENCY, &f64::from(sound.rate).to_be_bytes());
    write_unsigned(&mut audio, id::CHANNELS, sound.channels.into());
    if let SoundCodec::Pcm(pcm) = &sound.codec {
        write_unsigned(&mut audio, id::BIT_DEPTH, pcm.bits.into());
    }
    write_element(entry, id::AUDIO, &audio);
    Ok(())
}

/// The content of an edition; the chapters get numbers from the first one on.
pub(super) fn chapter_atoms(chapters: &[Chapter], first_number: u64) -> Vec<u8> {
    let nanoseconds = |seconds: f64| (seconds * f64::from(NANOSECONDS)) as u64;
    let mut edition = Vec::new();
    for (number, chapter) in (first_number..).zip(chapters) {
        let mut atom = Vec::new();
        write_unsigned(&mut atom, id::CHAPTER_UID, number);
        write_unsigned(&mut atom, id::CHAPTER_START, nanoseconds(chapter.start));
        if let Some(end) = chapter.end {
            write_unsigned(&mut atom, id::CHAPTER_END, nanoseconds(end));
        }
        let mut display = Vec::new();
        write_element(&mut display, id::CHAPTER_STRING, chapter.title.as_bytes());
        write_element(&mut display, id::CHAPTER_LANGUAGE, b"und");
        write_element(&mut atom, id::CHAPTER_DISPLAY, &display);
        write_element(&mut edition, id::CHAPTER_ATOM, &atom);
    }
    edition
}

pub(super) fn write_chapters(chapters: &[Chapter]) -> Vec<u8> {
    let mut out = Vec::new();
    write_element(&mut out, id::EDITION_ENTRY, &chapter_atoms(chapters, 1));
    out
}

fn write_tags(notes: &[Note]) -> Vec<u8> {
    let mut targets = Vec::new();
    write_unsigned(&mut targets, id::TARGET_TYPE_VALUE, WHOLE_FILE);
    let mut tag = Vec::new();
    write_element(&mut tag, id::TARGETS, &targets);
    for note in notes {
        let Some((_, name)) = TOPICS.iter().find(|(topic, _)| *topic == note.topic) else {
            continue;
        };
        let mut line = Vec::new();
        write_element(&mut line, id::TAG_NAME, name.as_bytes());
        write_element(&mut line, id::TAG_STRING, note.text.as_bytes());
        write_element(&mut tag, id::SIMPLE_TAG, &line);
    }
    let mut out = Vec::new();
    write_element(&mut out, id::TAG, &tag);
    out
}

pub(in crate::containers) fn empty_file(tracks: &[NewTrack<'_>], story: &Story) -> Result<Vec<u8>> {
    let mut info = Vec::new();
    let scale = tracks.first().map_or(1, |track| track.scale);
    write_unsigned(&mut info, id::TIMESTAMP_SCALE, u64::from(NANOSECONDS / scale.max(1)));
    if !story.title.is_empty() {
        write_element(&mut info, id::TITLE, story.title.as_bytes());
    }
    write_element(&mut info, id::MUXING_APP, NAME);
    write_element(&mut info, id::WRITING_APP, NAME);
    let mut entries = Vec::new();
    for track in tracks {
        let mut entry = Vec::new();
        write_unsigned(&mut entry, id::TRACK_NUMBER, track.number.into());
        write_unsigned(&mut entry, id::TRACK_UID, track.number.into());
        write_unsigned(&mut entry, id::FLAG_LACING, 0);
        write_element(&mut entry, id::LANGUAGE, &track.label.language.of_libraries());
        if !track.label.name.is_empty() {
            write_element(&mut entry, id::NAME, track.label.name.as_bytes());
        }
        match &track.kind {
            NewKind::Video(video, orientation) => {
                write_unsigned(&mut entry, id::TRACK_TYPE, TYPE_VIDEO);
                write_element(&mut entry, id::CODEC_ID, video.matroska_id.as_bytes());
                let mut look = Vec::new();
                if !orientation.is_upright() {
                    let mut projection = Vec::new();
                    write_unsigned(&mut projection, id::PROJECTION_TYPE, 0);
                    if orientation.mirrored {
                        write_element(&mut projection, id::PROJECTION_YAW, &HALF_TURN.to_be_bytes());
                    }
                    write_element(
                        &mut projection,
                        id::PROJECTION_ROLL,
                        &roll(orientation.rotation).to_be_bytes(),
                    );
                    write_element(&mut look, id::PROJECTION, &projection);
                }
                write_element(&mut entry, id::VIDEO, &look);
            }
            NewKind::Text => {
                write_unsigned(&mut entry, id::TRACK_TYPE, TYPE_SUBTITLE);
                write_element(&mut entry, id::CODEC_ID, b"S_TEXT/UTF8");
            }
            NewKind::Sound(sound) => {
                write_unsigned(&mut entry, id::TRACK_TYPE, TYPE_AUDIO);
                write_sound(&mut entry, sound)?;
            }
        }
        write_element(&mut entries, id::TRACK_ENTRY, &entry);
    }
    let mut segment = Vec::new();
    write_element(&mut segment, id::INFO, &info);
    write_element(&mut segment, id::TRACKS, &entries);
    if !story.chapters.is_empty() {
        write_element(&mut segment, id::CHAPTERS, &write_chapters(&story.chapters));
    }
    if !story.notes.is_empty() {
        write_element(&mut segment, id::TAGS, &write_tags(&story.notes));
    }
    let mut file = DEFAULT_HEADER.to_vec();
    write_element(&mut file, id::SEGMENT, &segment);
    Ok(file)
}

/// Degrees counterclockwise.
const fn roll(rotation: Rotation) -> f64 {
    match rotation {
        Rotation::None => 0.0,
        Rotation::Clockwise90 => -90.0,
        Rotation::Half => 180.0,
        Rotation::Clockwise270 => 90.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Cancel, Limits,
        containers::{
            convert::{Label, Topic},
            mkv::MkvDemuxer,
        },
    };

    #[test]
    fn notes_come_back() {
        let note = |topic, text: &str| Note {
            topic,
            text: text.to_owned(),
        };
        let story = Story {
            title: "Ćma".to_owned(),
            notes: vec![note(Topic::Date, "2026"), note(Topic::Comment, "Jaźń")],
            chapters: Vec::new(),
        };
        let label = Label::default();
        let track = NewTrack {
            number: 1,
            scale: 1000,
            kind: NewKind::Text,
            label: &label,
        };
        let file = empty_file(&[track], &story).unwrap();
        let demuxer = MkvDemuxer::new(&file, Limits::default(), &Cancel::default()).unwrap();
        assert_eq!(demuxer.own_story(), story);
    }
}
