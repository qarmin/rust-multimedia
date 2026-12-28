//! What the first packet of a stream of sound says about its codec, for a file of another container.

use std::collections::BTreeMap;

use super::{
    OggDemuxer,
    link::{laced, second_packet, vorbis_headers},
    page::Page,
};
use crate::{
    codecs::sound::vorbis::Blocks,
    containers::convert::{Chapter, Label, Language, SoundSettings, Story, Topic, flac_metadata},
    error::Result,
    reader::ByteReader,
};

const VORBIS: &[u8] = b"\x01vorbis";
/// What the packets with comments of Theora, Vorbis and Opus begin with.
const COMMENTS: [&[u8]; 3] = [b"\x81theora", b"\x03vorbis", b"OpusTags"];
const TITLE: &str = "TITLE";
const LANGUAGE: &str = "LANGUAGE";
const TOPICS: [(Topic, &str); 7] = [
    (Topic::Artist, "ARTIST"),
    (Topic::Composer, "COMPOSER"),
    (Topic::Genre, "GENRE"),
    (Topic::Date, "DATE"),
    (Topic::Comment, "COMMENT"),
    (Topic::Description, "DESCRIPTION"),
    (Topic::Copyright, "COPYRIGHT"),
];

/// Comments such as `CHAPTER002=00:01:30.000` and `CHAPTER002NAME=The second one`.
const CHAPTER: &str = "CHAPTER";
const CHAPTER_NAME: &str = "NAME";

/// What the comments with one number say.
#[derive(Default)]
struct NumberedChapter {
    /// Seconds.
    start: Option<f64>,
    title: String,
}

type NumberedChapters = BTreeMap<u32, NumberedChapter>;

/// From the comments of all streams, in the order of their first pages.
pub(super) fn story(demuxer: &OggDemuxer<'_>) -> Story {
    let mut story = Story::default();
    let mut position = demuxer.beginning.link;
    while let Ok(page) = Page::parse(demuxer.data, position) {
        if !page.is_first {
            break;
        }
        position = page.end();
        if let Some(packet) = second_packet(demuxer.data, &page)
            && let Some(comments) = comments_in(&packet)
        {
            // what lies in front of the damage counts
            let _ = read_comments(&mut story, comments);
        }
    }
    story
}

fn comments_in(packet: &[u8]) -> Option<&[u8]> {
    COMMENTS.iter().find_map(|mark| packet.strip_prefix(*mark))
}

/// The language in the comments of the stream; its title may be that of the whole file.
pub(super) fn label_of(demuxer: &OggDemuxer<'_>, track: u32) -> Label {
    let mut position = demuxer.beginning.link;
    while let Ok(page) = Page::parse(demuxer.data, position) {
        if !page.is_first {
            break;
        }
        position = page.end();
        if page.serial == track {
            let packet = second_packet(demuxer.data, &page).unwrap_or_default();
            return Label {
                language: comments_in(&packet).and_then(language_in).unwrap_or_default(),
                name: String::new(),
            };
        }
    }
    Label::default()
}

/// Only codes of three letters: names such as "English" have no fixed form.
fn language_in(comments: &[u8]) -> Option<Language> {
    let mut language = None;
    let read = |name: &str, text: &str| {
        if name.eq_ignore_ascii_case(LANGUAGE) && language.is_none() {
            language = Language::new(text.trim().to_ascii_lowercase().as_bytes());
        }
    };
    // what lies in front of the damage counts
    let _ = each_comment(comments, read);
    language
}

/// Hands over the names and the texts of all comments.
fn each_comment(comments: &[u8], mut take: impl FnMut(&str, &str)) -> Result<()> {
    let mut reader = ByteReader::new(comments, 0, "comments of an Ogg stream");
    let vendor = reader.u32_le()?;
    reader.skip(vendor as usize)?;
    for _ in 0..reader.u32_le()? {
        let length = reader.u32_le()?;
        let comment = String::from_utf8_lossy(reader.bytes(length as usize)?);
        if let Some((name, text)) = comment.split_once('=') {
            take(name, text);
        }
    }
    Ok(())
}

/// The comment header of Vorbis, which others have taken over.
fn read_comments(story: &mut Story, comments: &[u8]) -> Result<()> {
    let mut chapters = NumberedChapters::new();
    let result = read_lines(story, &mut chapters, comments);
    if story.chapters.is_empty() {
        story.chapters = chapters
            .into_values()
            .filter_map(|chapter| {
                Some(Chapter {
                    start: chapter.start?,
                    end: None,
                    title: chapter.title,
                })
            })
            .collect();
        story.chapters.sort_by(|a, b| a.start.total_cmp(&b.start));
    }
    result
}

/// Hours, minutes and seconds with a fraction, in seconds.
fn seconds_of(time: &str) -> Option<f64> {
    let mut parts = time.trim().split(':');
    let hours: u32 = parts.next()?.parse().ok()?;
    let minutes: u32 = parts.next()?.parse().ok()?;
    let seconds: f64 = parts.next()?.parse().ok()?;
    let is_time = parts.next().is_none() && minutes < 60 && (0.0..60.0).contains(&seconds);
    is_time.then(|| f64::from(hours) * 3600.0 + f64::from(minutes) * 60.0 + seconds)
}

/// Returns whether the comment is about a chapter.
fn read_chapter(chapters: &mut NumberedChapters, name: &str, text: &str) -> bool {
    let Some((mark, rest)) = name.split_at_checked(CHAPTER.len()) else {
        return false;
    };
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let (number, field) = rest.split_at(digits);
    let Some(number) = number.parse().ok().filter(|_| mark.eq_ignore_ascii_case(CHAPTER)) else {
        return false;
    };
    if field.is_empty() {
        if let Some(start) = seconds_of(text) {
            chapters.entry(number).or_default().start = Some(start);
        }
    } else if field.eq_ignore_ascii_case(CHAPTER_NAME) {
        text.clone_into(&mut chapters.entry(number).or_default().title);
    }
    true
}

fn read_lines(story: &mut Story, chapters: &mut NumberedChapters, comments: &[u8]) -> Result<()> {
    each_comment(comments, |name, text| {
        if read_chapter(chapters, name, text) {
            return;
        }
        let topic = TOPICS.iter().find(|(_, known)| name.eq_ignore_ascii_case(known));
        if let Some(&(topic, _)) = topic {
            story.add_note(topic, text.to_owned());
        } else if name.eq_ignore_ascii_case(TITLE) && story.title.is_empty() {
            text.clone_into(&mut story.title);
        }
    })
}

/// `None` for sound whose packets do not tell how long they are.
pub(super) fn settings_of_sound(demuxer: &OggDemuxer<'_>, track: u32) -> Option<SoundSettings> {
    let mut position = demuxer.beginning.link;
    while let Ok(page) = Page::parse(demuxer.data, position) {
        if !page.is_first {
            break;
        }
        position = page.end();
        if page.serial == track {
            let (part, _) = page.part(0)?;
            return if part.data.starts_with(VORBIS) {
                settings_of_vorbis(demuxer, &page)
            } else {
                settings_of(part.data)
            };
        }
    }
    None
}

/// `None` when a later link of a chained file has other settings, without which its packets are noise.
fn settings_of_vorbis(demuxer: &OggDemuxer<'_>, first: &Page<'_>) -> Option<SoundSettings> {
    let headers = vorbis_headers(demuxer.data, first)?;
    let [identification, _, setup] = &headers;
    let mut position = demuxer.beginning.first_pages_end;
    while let Ok(page) = Page::parse(demuxer.data, position) {
        position = page.end();
        let is_other_start = page.is_first && page.part(0).is_some_and(|(part, _)| part.data.starts_with(VORBIS));
        if demuxer.cancel.is_cancelled() {
            return None;
        }
        if is_other_start {
            let [other, _, other_setup] = vorbis_headers(demuxer.data, &page)?;
            if (&other, &other_setup) != (identification, setup) {
                return None;
            }
        }
    }
    let blocks = Blocks::parse(identification, setup)?;
    Some(SoundSettings::Vorbis(laced(&headers), blocks))
}

fn settings_of(first: &[u8]) -> Option<SoundSettings> {
    const OPUS: &[u8] = b"OpusHead";
    const LEAD_AT: usize = 10;
    const FLAC: &[u8] = b"\x7FFLAC";
    /// Version, number of headers, the name of the format and the header of the first block.
    const BEFORE_INFO: usize = 2 + 2 + 4 + 4;
    if first.starts_with(OPUS) {
        return Some(SoundSettings::Named {
            bytes: first.to_vec(),
            lead: u16::from_le_bytes(*first.get(LEAD_AT..)?.first_chunk()?).into(),
        });
    }
    let info = first.strip_prefix(FLAC)?.get(BEFORE_INFO..)?;
    let (least, most) = info
        .split_first_chunk::<2>()
        .map(|(least, rest)| (least, rest.first_chunk::<2>()))?;
    (Some(least) == most).then(|| SoundSettings::Named {
        bytes: flac_metadata(info),
        lead: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::containers::convert::Note;

    #[test]
    fn comments_tell_chapters() {
        let mut chapters = NumberedChapters::new();
        for (name, text) in [
            ("CHAPTER002NAME", "The end"),
            ("chapter001", "00:00:00.000"),
            ("CHAPTER002", "01:02:03.5"),
            ("CHAPTER003", "00:61:00"),
            ("CHAPTER001URL", "x"),
        ] {
            assert!(read_chapter(&mut chapters, name, text), "{name}");
        }
        for name in ["CHAPTER", "CHAPTERS", "TITLE", "Ä"] {
            assert!(!read_chapter(&mut chapters, name, "00:00:00"), "{name}");
        }
        let found: Vec<_> = chapters
            .values()
            .map(|chapter| (chapter.start, chapter.title.as_str()))
            .collect();
        assert_eq!(found, [(Some(0.0), ""), (Some(3723.5), "The end")]);
    }

    #[test]
    fn comments_have_names() {
        let mut comments = b"\x05\0\0\0maker".to_vec();
        let lines = [
            "title=Ćma",
            "ENCODER=x",
            "Language=POL",
            "nothing",
            "Artist=a=b",
            "ARTIST=c",
        ];
        comments.extend((lines.len() as u32 + 1).to_le_bytes());
        for line in lines {
            comments.extend((line.len() as u32).to_le_bytes());
            comments.extend_from_slice(line.as_bytes());
        }
        let mut story = Story::default();
        // one more was announced
        read_comments(&mut story, &comments).unwrap_err();
        assert_eq!(story.title, "Ćma");
        assert_eq!(language_in(&comments), Language::new(b"pol"));
        let expected = Note {
            topic: Topic::Artist,
            text: "a=b".to_owned(),
        };
        assert_eq!(story.notes, [expected]);
    }
}
