//! What a Matroska file says about its tracks and itself, for a file of another container.

use super::{
    MkvDemuxer,
    element::{Element, id},
    tracks::{NANOSECONDS, Packing},
};
use crate::containers::convert::{
    Chapter, Label, Language, Pcm, PcmValue, SoundCodec, SoundSettings, Story, TextFormat, Topic,
};

/// Names of tags, the one to write first when a topic has more of them.
pub(super) const TOPICS: [(Topic, &str); 9] = [
    (Topic::Artist, "ARTIST"),
    (Topic::Composer, "COMPOSER"),
    (Topic::Genre, "GENRE"),
    (Topic::Date, "DATE_RELEASED"),
    (Topic::Date, "DATE"),
    (Topic::Comment, "COMMENT"),
    (Topic::Description, "DESCRIPTION"),
    (Topic::Synopsis, "SYNOPSIS"),
    (Topic::Copyright, "COPYRIGHT"),
];
/// The film, not a part of it or the collection it belongs to; also what a tag means that does not say it.
pub(super) const WHOLE_FILE: u64 = 50;

/// Some programs keep the settings of ALAC with the box of MP4 around them.
fn alac_settings(private: &[u8]) -> &[u8] {
    const BOX: usize = 12;
    const NAME_AT: std::ops::Range<usize> = 4..8;
    match private.get(NAME_AT) {
        Some(b"alac") => private.get(BOX..).unwrap_or_default(),
        _ => private,
    }
}

impl MkvDemuxer<'_> {
    fn entry(&self, track: u32) -> Option<Element> {
        let entries = self.find_top_level(id::TRACKS)?;
        entries.children(self.data).map_while(Result::ok).find(|entry| {
            let number = entry
                .child(self.data, id::TRACK_NUMBER)
                .and_then(|number| number.unsigned(self.data));
            entry.id == id::TRACK_ENTRY && number == Some(track.into())
        })
    }

    pub(super) fn settings_of_sound(&self, track: u32) -> Option<SoundSettings> {
        const DEFAULT_BITS: u64 = 16;
        let entry = self.entry(track).filter(|_| self.is_readable(track))?;
        let payload = |id| Some(entry.child(self.data, id)?.payload(self.data));
        let private = || payload(id::CODEC_PRIVATE).unwrap_or_default();
        let pcm = |is_big_endian, value| {
            let depth = entry
                .child(self.data, id::AUDIO)
                .and_then(|audio| audio.child(self.data, id::BIT_DEPTH)?.unsigned(self.data));
            let bits = u16::try_from(depth.unwrap_or(DEFAULT_BITS)).ok()?;
            Pcm::new(bits, is_big_endian, value)
                .or_else(|| Pcm::new(bits, is_big_endian, PcmValue::Unsigned))
                .map(|pcm| SoundSettings::Codec(SoundCodec::Pcm(pcm)))
        };
        match payload(id::CODEC_ID)? {
            b"A_ALAC" => Some(SoundSettings::Codec(SoundCodec::Alac(
                alac_settings(private()).to_vec(),
            ))),
            b"A_VORBIS" => Some(SoundSettings::Codec(SoundCodec::Vorbis(private().to_vec()))),
            name if name.starts_with(b"A_DTS") => Some(SoundSettings::Codec(SoundCodec::Dts)),
            b"A_PCM/INT/LIT" => pcm(false, PcmValue::Signed),
            b"A_PCM/INT/BIG" => pcm(true, PcmValue::Signed),
            b"A_PCM/FLOAT/IEEE" => pcm(false, PcmValue::Float),
            b"A_MS/ACM" => Some(SoundSettings::Wave(private().to_vec())),
            _ => None,
        }
    }

    fn is_readable(&self, track: u32) -> bool {
        self.track(track).is_some_and(|track| track.packing != Packing::Kept)
    }

    pub(super) fn text_format_of(&self, track: u32) -> Option<TextFormat> {
        let entry = self.entry(track).filter(|_| self.is_readable(track))?;
        match entry.child(self.data, id::CODEC_ID)?.payload(self.data) {
            b"S_TEXT/UTF8" | b"S_TEXT/ASCII" => Some(TextFormat::Plain),
            b"S_TEXT/ASS" | b"S_TEXT/SSA" | b"S_ASS" | b"S_SSA" => Some(TextFormat::SubStation),
            b"S_TEXT/WEBVTT" => Some(TextFormat::WebCue),
            b"D_WEBVTT/SUBTITLES" | b"D_WEBVTT/CAPTIONS" => Some(TextFormat::WebBlock),
            _ => None,
        }
    }

    fn text(&self, parent: &Element, id: u32) -> Option<String> {
        let bytes = parent.child(self.data, id)?.payload(self.data);
        let text = String::from_utf8_lossy(bytes);
        Some(text.trim_end_matches('\0').to_owned())
    }

    pub(super) fn label_of(&self, track: u32) -> Label {
        let Some(entry) = self.entry(track) else {
            return Label::default();
        };
        let language = entry.child(self.data, id::LANGUAGE);
        Label {
            language: language.map_or(Language::ENGLISH, |code| {
                Language::new(code.payload(self.data)).unwrap_or_default()
            }),
            name: self.text(&entry, id::NAME).unwrap_or_default(),
        }
    }

    pub(super) fn own_story(&self) -> Story {
        let info = self.find_top_level(id::INFO);
        let mut story = Story {
            title: info.and_then(|info| self.text(&info, id::TITLE)).unwrap_or_default(),
            notes: Vec::new(),
            chapters: self.chapters(),
        };
        self.add_notes(&mut story);
        story
    }

    fn is_about_the_file(&self, tag: &Element) -> bool {
        const UIDS: [u32; 4] = [
            id::TAG_TRACK_UID,
            id::TAG_EDITION_UID,
            id::TAG_CHAPTER_UID,
            id::TAG_ATTACHMENT_UID,
        ];
        let Some(targets) = tag.child(self.data, id::TARGETS) else {
            return true;
        };
        let level = targets.child(self.data, id::TARGET_TYPE_VALUE);
        let level = level.and_then(|level| level.unsigned(self.data));
        let mut parts = targets.children(self.data).map_while(Result::ok);
        // number 0 stands for all tracks, editions and so on
        let names_a_part = parts.any(|part| UIDS.contains(&part.id) && part.unsigned(self.data) != Some(0));
        level.unwrap_or(WHOLE_FILE) == WHOLE_FILE && !names_a_part
    }

    fn add_notes(&self, story: &mut Story) {
        let Some(tags) = self.find_top_level(id::TAGS) else {
            return;
        };
        let tags = tags.children(self.data).map_while(Result::ok);
        for tag in tags.filter(|tag| tag.id == id::TAG && self.is_about_the_file(tag)) {
            let lines = tag.children(self.data).map_while(Result::ok);
            for line in lines.filter(|line| line.id == id::SIMPLE_TAG) {
                let name = self.text(&line, id::TAG_NAME).unwrap_or_default();
                let known = TOPICS.iter().find(|(_, known)| name.eq_ignore_ascii_case(known));
                let Some(&(topic, _)) = known else { continue };
                story.add_note(topic, self.text(&line, id::TAG_STRING).unwrap_or_default());
            }
        }
    }

    /// Those of the first edition, without the ones inside of others.
    fn chapters(&self) -> Vec<Chapter> {
        const MOST: usize = 10_000;
        let edition = self
            .find_top_level(id::CHAPTERS)
            .and_then(|chapters| chapters.child(self.data, id::EDITION_ENTRY));
        let Some(edition) = edition else { return Vec::new() };
        let atoms = edition.children(self.data).map_while(Result::ok).take(MOST);
        let number = |atom: &Element, id| atom.child(self.data, id).and_then(|child| child.unsigned(self.data));
        let moved = self.seconds_moved();
        let seconds = |atom: &Element, id| number(atom, id).map(|time| time as f64 / f64::from(NANOSECONDS) + moved);
        let mut chapters: Vec<_> = atoms
            .filter(|atom| atom.id == id::CHAPTER_ATOM && number(atom, id::CHAPTER_FLAG_HIDDEN).unwrap_or(0) == 0)
            .map(|atom| {
                let display = atom.child(self.data, id::CHAPTER_DISPLAY);
                let title = display.and_then(|display| self.text(&display, id::CHAPTER_STRING));
                Chapter {
                    start: seconds(&atom, id::CHAPTER_START).unwrap_or(0.0),
                    end: seconds(&atom, id::CHAPTER_END),
                    title: title.unwrap_or_default(),
                }
            })
            .collect();
        chapters.sort_by(|a, b| a.start.total_cmp(&b.start));
        chapters
    }
}
