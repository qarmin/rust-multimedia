//! What an MP4 file says about its sound, its tracks and itself, for a file of another container.

use super::{
    Mp4Demuxer,
    assembly::{put, write_box, write_full_box},
    boxes::{Boxes, FourCc, Mp4Box, kind},
    chapters, keyed,
    movie::Mp4Track,
    sample_entry::{first_entry, sound_boxes},
};
use crate::containers::convert::{
    Chapter, Label, Language, Law, Note, Pcm, PcmValue, SoundCodec, SoundSettings, Story, TextFormat, Topic,
};

pub(super) const UDTA: FourCc = *b"udta";
pub(super) const META: FourCc = *b"meta";
pub(super) const ILST: FourCc = *b"ilst";
pub(super) const DATA: FourCc = *b"data";
const TITLE: FourCc = *b"\xA9nam";
const NAME: FourCc = *b"name";
const PCM_SETTINGS: FourCc = *b"pcmC";
const TOPICS: [(Topic, FourCc); 8] = [
    (Topic::Artist, *b"\xA9ART"),
    (Topic::Composer, *b"\xA9wrt"),
    (Topic::Genre, *b"\xA9gen"),
    (Topic::Date, *b"\xA9day"),
    (Topic::Comment, *b"\xA9cmt"),
    (Topic::Description, *b"desc"),
    (Topic::Synopsis, *b"ldes"),
    (Topic::Copyright, *b"cprt"),
];

/// `OpusHead` from `OpusSpecificBox`, the opposite of what the new file gets.
fn opus_head(dops: &[u8]) -> Option<Vec<u8>> {
    const VERSION: u8 = 1;
    let (&[_, channels, s0, s1, r0, r1, r2, r3, g0, g1, family], mapping) = dops.split_first_chunk()?;
    let mut head = b"OpusHead".to_vec();
    head.extend([VERSION, channels, s1, s0, r3, r2, r1, r0, g1, g0, family]);
    head.extend_from_slice(mapping);
    Some(head)
}

/// ISO/IEC 23003-5 section 4.1.
fn standard_pcm(settings: &[u8], is_float: bool) -> Option<Pcm> {
    const LITTLE: u8 = 1;
    let &[_, _, _, _, flags, bits, ..] = settings else {
        return None;
    };
    let value = if is_float { PcmValue::Float } else { PcmValue::Signed };
    Pcm::new(bits.into(), flags & LITTLE == 0, value)
}

/// Uncompressed sound of `QuickTime`, whose names tell most of it.
fn quicktime_pcm(name: FourCc, bits: u16, flags: Option<u32>, is_little: bool) -> Option<Pcm> {
    const IS_FLOAT: u32 = 1;
    const IS_BIG: u32 = 2;
    const IS_SIGNED: u32 = 4;
    let is_big = !is_little;
    match (&name, flags) {
        (b"lpcm", Some(flags)) => {
            let value = match (flags & IS_FLOAT != 0, flags & IS_SIGNED != 0) {
                (true, _) => PcmValue::Float,
                (false, true) => PcmValue::Signed,
                (false, false) => PcmValue::Unsigned,
            };
            Pcm::new(bits, flags & IS_BIG != 0, value)
        }
        (b"sowt", _) => Pcm::new(bits, false, PcmValue::Signed),
        (b"twos", _) => Pcm::new(bits, true, PcmValue::Signed),
        (b"raw ", _) => Pcm::new(bits, false, PcmValue::Unsigned),
        (b"in24", _) => Pcm::new(24, is_big, PcmValue::Signed),
        (b"in32", _) => Pcm::new(32, is_big, PcmValue::Signed),
        (b"fl32", _) => Pcm::new(32, is_big, PcmValue::Float),
        (b"fl64", _) => Pcm::new(64, is_big, PcmValue::Float),
        _ => None,
    }
}

/// Sound of the description, unless only MP4 can hold it.
fn settings_of_entry(stsd: &Mp4Box<'_>) -> Option<SoundSettings> {
    const VORBIS: u8 = 0xDD;
    const DTS: u8 = 0xA9;
    const FULL_BOX: usize = 4;
    const ALAC_BYTES: usize = 24;
    let entry = sound_boxes(stsd)?;
    let payload = |kind: FourCc| Some(entry.find(kind)?.payload);
    let codec = match &entry.name {
        b"Opus" => {
            // the edit list takes care of the samples at the start
            return Some(SoundSettings::Named {
                bytes: opus_head(payload(*b"dOps")?)?,
                lead: 0,
            });
        }
        b"fLaC" => {
            let blocks = payload(*b"dfLa")?.get(FULL_BOX..)?;
            return Some(SoundSettings::Named {
                bytes: [b"fLaC", blocks].concat(),
                lead: 0,
            });
        }
        b"alac" => {
            let settings = payload(*b"alac")?.get(FULL_BOX..)?;
            SoundCodec::Alac(settings.get(..ALAC_BYTES)?.to_vec())
        }
        b"dtsc" | b"dtsh" | b"dtsl" | b"dtse" => SoundCodec::Dts,
        b"mp4a" => match entry.stream()? {
            (VORBIS, headers) if !headers.is_empty() => SoundCodec::Vorbis(headers),
            (DTS, _) => SoundCodec::Dts,
            _ => return None,
        },
        b"ipcm" => SoundCodec::Pcm(standard_pcm(payload(PCM_SETTINGS)?, false)?),
        b"fpcm" => SoundCodec::Pcm(standard_pcm(payload(PCM_SETTINGS)?, true)?),
        &name => {
            let is_little = payload(*b"enda").is_some_and(|value| value.ends_with(&[1]));
            SoundCodec::Pcm(quicktime_pcm(name, entry.bits, entry.flags, is_little)?)
        }
    };
    Some(SoundSettings::Codec(codec))
}

/// A child of the box for metadata, which has no version in front of its children in `QuickTime`.
pub(super) fn part_of_meta<'m>(meta: &Mp4Box<'m>, kind: FourCc) -> Option<&'m [u8]> {
    const VERSION: usize = 4;
    let find = |skipped: usize| {
        let mut children = Boxes::new(meta.payload.get(skipped..)?, 0).map_while(Result::ok);
        Some(children.find(|child| child.kind == kind)?.payload)
    };
    find(VERSION).or_else(|| find(0))
}

/// The boxes of iTunes inside of the user data.
fn items(udta: &Mp4Box<'_>) -> Option<Vec<u8>> {
    Some(part_of_meta(&udta.child(META)?, ILST)?.to_vec())
}

/// A text of the user data, `items` are those of iTunes.
fn text_of(udta: &Mp4Box<'_>, items: &[u8], kind: FourCc) -> Option<String> {
    /// Its type and its language.
    const BEFORE_TEXT: usize = 8;
    /// Its length and its language.
    const BEFORE_QUICKTIME_TEXT: usize = 4;
    /// Boxes with other names have another form outside of the list of iTunes.
    const QUICKTIME_PREFIX: u8 = 0xA9;
    let find = |boxes: &[u8], kind: FourCc, skipped: usize| {
        let mut boxes = Boxes::new(boxes, 0).map_while(Result::ok);
        let found = boxes.find(|child| child.kind == kind)?;
        Some(found.payload.get(skipped..)?.to_vec())
    };
    let of_itunes = find(items, kind, 0).and_then(|item| find(&item, DATA, BEFORE_TEXT));
    let of_quicktime = || {
        let is_text = kind.starts_with(&[QUICKTIME_PREFIX]);
        is_text
            .then(|| find(udta.payload, kind, BEFORE_QUICKTIME_TEXT))
            .flatten()
    };
    let text = of_itunes.or_else(of_quicktime)?;
    Some(String::from_utf8_lossy(&text).into_owned())
}

fn notes_of(udta: &Mp4Box<'_>, items: &[u8]) -> Vec<Note> {
    let notes = TOPICS.iter().filter_map(|&(topic, kind)| {
        let text = text_of(udta, items, kind).filter(|text| !text.is_empty())?;
        Some(Note { topic, text })
    });
    notes.collect()
}

impl Mp4Demuxer<'_> {
    fn mdia(&self, track: u32) -> Option<Mp4Box<'_>> {
        let found = self.tracks.iter().find(|known| known.info.id == track)?;
        found.trak.child(kind::MDIA)
    }

    fn descriptions(&self, track: u32) -> Option<Mp4Box<'_>> {
        let path = [kind::MINF, kind::STBL, kind::STSD];
        path.iter()
            .try_fold(self.mdia(track)?, |parent, &kind| parent.child(kind))
    }

    /// Name of the first sample description.
    pub(super) fn entry_name(&self, track: u32) -> Option<FourCc> {
        first_entry(&self.descriptions(track)?).map(|entry| entry.kind)
    }

    pub(super) fn settings_of_sound(&self, track: u32) -> Option<SoundSettings> {
        let known = self.tracks.iter().find(|known| known.info.id == track)?;
        let law = match &self.entry_name(track)? {
            b"alaw" => Law::A,
            b"ulaw" => Law::Mu,
            _ => return settings_of_entry(&self.descriptions(track)?),
        };
        law.settings(&known.info)
    }

    pub(super) fn text_format_of(&self, track: u32) -> Option<TextFormat> {
        const REFERENCES: FourCc = *b"tref";
        const TIMED: FourCc = *b"tx3g";
        const WEB: FourCc = *b"wvtt";
        const CHAPTERS: FourCc = *b"chap";
        const TEXT: [FourCc; 3] = [TIMED, *b"text", WEB];
        let name = self.entry_name(track).filter(|name| TEXT.contains(name))?;
        let has_chapters = |known: &Mp4Track<'_>| {
            let references = known.trak.child(REFERENCES).and_then(|found| found.child(CHAPTERS));
            references.is_some_and(|found| found.payload.as_chunks::<4>().0.contains(&track.to_be_bytes()))
        };
        if self.tracks.iter().any(has_chapters) {
            return Some(TextFormat::Chapters);
        }
        match name {
            TIMED => Some(TextFormat::Timed),
            WEB => Some(TextFormat::WebBoxes),
            _ => None,
        }
    }

    pub(super) fn label_of(&self, track: u32) -> Label {
        /// In `mdhd`, by its version.
        const LANGUAGE_AT: [usize; 2] = [20, 32];
        let language = self.mdia(track).and_then(|mdia| {
            let mdhd = mdia.child(kind::MDHD)?.payload;
            let at = LANGUAGE_AT.get(usize::from(*mdhd.first()?))?;
            Language::unpack(u16::from_be_bytes(*mdhd.get(*at..)?.first_chunk()?))
        });
        let trak = self.tracks.iter().find(|known| known.info.id == track);
        let name = trak.and_then(|known| known.trak.child(UDTA)?.child(NAME));
        Label {
            language: language.unwrap_or_default(),
            name: name.map_or_else(String::new, |name| {
                String::from_utf8_lossy(name.payload).trim_end_matches('\0').to_owned()
            }),
        }
    }

    pub(super) fn own_story(&self) -> Story {
        let mut story = story_of_movie(&self.moov);
        if story.chapters.is_empty() {
            let ids = self.tracks.iter().map(|track| track.info.id);
            let with_titles = ids.filter(|&id| self.text_format_of(id) == Some(TextFormat::Chapters));
            let mut found = with_titles.map(|id| chapters::of_track(self, id));
            story.chapters = found.find(|chapters| !chapters.is_empty()).unwrap_or_default();
        }
        story
    }
}

fn story_of_movie(moov: &Mp4Box<'_>) -> Story {
    let udta = moov.child(UDTA);
    let mut story = udta.as_ref().map(story_of).unwrap_or_default();
    // cameras put the list of keys into the movie, ffmpeg puts it into the user data
    let lists = [moov.child(META), udta.and_then(|udta| udta.child(META))];
    for meta in lists.iter().flatten() {
        keyed::add_to(&mut story, meta);
    }
    story
}

fn story_of(udta: &Mp4Box<'_>) -> Story {
    let chapters = chapters::read(udta).into_iter().map(|entry| Chapter {
        start: entry.start,
        end: None,
        title: String::from_utf8_lossy(&entry.title).into_owned(),
    });
    let items = items(udta).unwrap_or_default();
    Story {
        title: text_of(udta, &items, TITLE).unwrap_or_default(),
        notes: notes_of(udta, &items),
        chapters: chapters.collect(),
    }
}

/// The name of a track where players look for it.
pub(super) fn write_name(out: &mut Vec<u8>, label: &Label) {
    if !label.name.is_empty() {
        write_box(out, UDTA, |out| {
            write_box(out, NAME, |out| out.extend_from_slice(label.name.as_bytes()));
        });
    }
}

pub(super) fn write_story(out: &mut Vec<u8>, story: &Story) {
    const IS_UTF8: u32 = 1;
    let kind_of = |note: &Note| Some(TOPICS.iter().find(|(topic, _)| *topic == note.topic)?.1);
    let title = (!story.title.is_empty()).then_some((TITLE, &story.title));
    let notes = story.notes.iter().filter_map(|note| Some((kind_of(note)?, &note.text)));
    let texts: Vec<(FourCc, &String)> = title.into_iter().chain(notes).collect();
    if texts.is_empty() && story.chapters.is_empty() {
        return;
    }
    write_box(out, UDTA, |out| {
        if !texts.is_empty() {
            write_full_box(out, META, 0, |out| {
                write_full_box(out, kind::HDLR, 0, |out| {
                    put(out, 0);
                    out.extend_from_slice(b"mdirappl");
                    out.extend([0; 9]);
                });
                write_box(out, ILST, |out| {
                    for (kind, text) in &texts {
                        write_box(out, *kind, |out| {
                            write_box(out, DATA, |out| {
                                put(out, IS_UTF8);
                                put(out, 0);
                                out.extend_from_slice(text.as_bytes());
                            });
                        });
                    }
                });
            });
        }
        if !story.chapters.is_empty() {
            let entries: Vec<_> = story
                .chapters
                .iter()
                .map(|chapter| chapters::Entry {
                    start: chapter.start,
                    title: chapter.title.clone().into_bytes(),
                })
                .collect();
            chapters::write(out, &entries);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opus_settings_change_their_byte_order() {
        let head = opus_head(&[0, 2, 1, 0x38, 0, 0, 0xBB, 0x80, 0, 1, 0]).unwrap();
        assert_eq!(head, b"OpusHead\x01\x02\x38\x01\x80\xBB\0\0\x01\0\0");
        assert_eq!(opus_head(&[0; 10]), None);
    }

    #[test]
    fn notes_come_back() {
        let note = |topic, text: &str| Note {
            topic,
            text: text.to_owned(),
        };
        let story = Story {
            title: "Ćma".to_owned(),
            notes: vec![note(Topic::Artist, "Jaźń"), note(Topic::Copyright, "2026")],
            chapters: Vec::new(),
        };
        let mut out = Vec::new();
        write_story(&mut out, &story);
        let udta = Boxes::new(&out, 0).next().unwrap().unwrap();
        let items = items(&udta).unwrap();
        assert_eq!(text_of(&udta, &items, TITLE).as_deref(), Some("Ćma"));
        assert_eq!(notes_of(&udta, &items), story.notes);
    }

    #[test]
    fn a_list_of_keys_may_lie_in_the_user_data() {
        let list = |out: &mut Vec<u8>| {
            write_box(out, META, |out| {
                out.extend_from_slice(&[0; 4]);
                write_box(out, *b"keys", |out| {
                    out.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 1]);
                    write_box(out, *b"mdta", |out| out.extend_from_slice(b"title"));
                });
                write_box(out, ILST, |out| {
                    write_box(out, [0, 0, 0, 1], |out| {
                        write_box(out, DATA, |out| out.extend_from_slice(b"\0\0\0\x01\0\0\0\0hi"));
                    });
                });
            });
        };
        let mut out = Vec::new();
        write_box(&mut out, *b"moov", |out| write_box(out, UDTA, list));
        let moov = Boxes::new(&out, 0).next().unwrap().unwrap();
        assert_eq!(story_of_movie(&moov).title, "hi");
    }

    #[test]
    fn texts_of_quicktime_lie_in_the_user_data() {
        let mut out = Vec::new();
        write_box(&mut out, UDTA, |out| {
            write_box(out, *b"\xA9cmt", |out| out.extend_from_slice(b"\0\x02\0\0hi"));
            write_box(out, *b"cprt", |out| out.extend_from_slice(b"\0\0\0\0\x55\xC4no"));
        });
        let udta = Boxes::new(&out, 0).next().unwrap().unwrap();
        let expected = Note {
            topic: Topic::Comment,
            text: "hi".to_owned(),
        };
        assert_eq!(notes_of(&udta, &[]), [expected]);
    }

    #[test]
    fn names_tell_uncompressed_sound() {
        let pcm = |bits, is_big, value| Pcm::new(bits, is_big, value);
        assert_eq!(
            quicktime_pcm(*b"sowt", 16, None, false),
            pcm(16, false, PcmValue::Signed)
        );
        assert_eq!(
            quicktime_pcm(*b"in24", 16, None, true),
            pcm(24, false, PcmValue::Signed)
        );
        assert_eq!(
            quicktime_pcm(*b"lpcm", 32, Some(9), false),
            pcm(32, false, PcmValue::Float)
        );
        assert_eq!(quicktime_pcm(*b"ima4", 16, None, false), None);
        assert_eq!(
            standard_pcm(&[0, 0, 0, 0, 1, 24], false),
            pcm(24, false, PcmValue::Signed)
        );
    }
}
