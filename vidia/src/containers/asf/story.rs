//! What people read about the file and its streams.

use crate::{
    containers::convert::{Label, Language, Story, Topic},
    error::Result,
    reader::ByteReader,
};

/// Names in the extended description. Those that begin with `WM/` are of Microsoft; ffmpeg writes tags it has no such name for as they are.
const NAMES: [(Topic, &str); 8] = [
    (Topic::Composer, "WM/Composer"),
    (Topic::Genre, "WM/Genre"),
    (Topic::Date, "WM/Year"),
    (Topic::Composer, "composer"),
    (Topic::Genre, "genre"),
    (Topic::Date, "date"),
    (Topic::Comment, "comment"),
    (Topic::Description, "Description"),
];
/// Kind of a value that is a text; the others are numbers and data.
const IS_TEXT: u16 = 0;

/// UTF-16 with a zero at the end.
fn text(bytes: &[u8]) -> String {
    let units = bytes.as_chunks::<2>().0.iter().map(|&unit| u16::from_le_bytes(unit));
    let units: Vec<_> = units.take_while(|&unit| unit != 0).collect();
    String::from_utf16_lossy(&units)
}

/// Section 3.10 of the specification of ASF: the lengths of all texts, then the texts.
pub(super) fn read_description(story: &mut Story, mut reader: ByteReader<'_>) -> Result<()> {
    const TOPICS: [Topic; 3] = [Topic::Artist, Topic::Copyright, Topic::Description];
    let title = reader.u16_le()?;
    let mut lengths = [0; TOPICS.len()];
    for length in &mut lengths {
        *length = reader.u16_le()?;
    }
    // that of the rating
    reader.u16_le()?;
    story.title = text(reader.bytes(title.into())?);
    for (topic, length) in TOPICS.into_iter().zip(lengths) {
        story.add_note(topic, text(reader.bytes(length.into())?));
    }
    Ok(())
}

/// Section 3.11: any number of names with their values.
pub(super) fn read_extended_description(story: &mut Story, mut reader: ByteReader<'_>) -> Result<()> {
    for _ in 0..reader.u16_le()? {
        let length = reader.u16_le()?;
        let name = text(reader.bytes(length.into())?);
        let kind = reader.u16_le()?;
        let length = reader.u16_le()?;
        let value = reader.bytes(length.into())?;
        let known = NAMES.iter().find(|(_, known)| name.eq_ignore_ascii_case(known));
        if let Some(&(topic, _)) = known.filter(|_| kind == IS_TEXT) {
            story.add_note(topic, text(value));
        }
    }
    Ok(())
}

/// Names and languages of the streams.
#[derive(Debug, Clone, Default)]
pub(super) struct Labels {
    names: Vec<(u32, String)>,
    languages: Vec<Language>,
    /// Places in the list of languages, which may come later.
    places: Vec<(u32, u16)>,
}

impl Labels {
    /// Section 4.6, the language list: names as in RFC 1766.
    pub(super) fn read_languages(&mut self, mut reader: ByteReader<'_>) -> Result<()> {
        self.languages.clear();
        for _ in 0..reader.u16_le()? {
            let length = reader.u8()?;
            let name = text(reader.bytes(length.into())?);
            self.languages.push(Language::of_tag(&name).unwrap_or_default());
        }
        Ok(())
    }

    pub(super) fn add_language(&mut self, stream: u32, place: u16) {
        if self.places.iter().all(|&(known, _)| known != stream) {
            self.places.push((stream, place));
        }
    }

    /// The first one of a stream counts, the others are the same in other languages.
    pub(super) fn add_name(&mut self, stream: u32, name: &[u8]) {
        if self.names.iter().all(|&(known, _)| known != stream) {
            self.names.push((stream, text(name)));
        }
    }

    pub(super) fn of(&self, stream: u32) -> Label {
        let name = self.names.iter().find(|&&(known, _)| known == stream);
        let place = self.places.iter().find(|&&(known, _)| known == stream);
        let language = place.and_then(|&(_, place)| self.languages.get(usize::from(place)));
        Label {
            language: language.copied().unwrap_or_default(),
            name: name.map(|(_, name)| name.clone()).unwrap_or_default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16(text: &str) -> Vec<u8> {
        text.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    fn reader(body: &[u8]) -> ByteReader<'_> {
        ByteReader::new(body, 0, "ASF object")
    }

    fn put(body: &mut Vec<u8>, bytes: &[u8]) {
        body.extend((bytes.len() as u16).to_le_bytes());
        body.extend(bytes);
    }

    #[test]
    fn description_becomes_the_story() {
        let texts = ["Ćma\0", "a\0", "", "b\0", ""].map(utf16);
        let mut body = Vec::new();
        for text in &texts {
            body.extend((text.len() as u16).to_le_bytes());
        }
        body.extend(texts.iter().flatten());
        let mut story = Story::default();
        read_description(&mut story, reader(&body)).unwrap();
        assert_eq!(story.title, "Ćma");
        let mut expected = Story::default();
        expected.add_note(Topic::Artist, "a".to_owned());
        expected.add_note(Topic::Description, "b".to_owned());
        assert_eq!(story.notes, expected.notes);
    }

    #[test]
    fn streams_have_names_and_languages() {
        let mut body = 2_u16.to_le_bytes().to_vec();
        for name in ["en-us\0", "PL\0"].map(utf16) {
            body.push(name.len() as u8);
            body.extend(name);
        }
        let mut labels = Labels::default();
        labels.add_language(1, 1);
        labels.add_language(2, 0);
        labels.add_language(3, 9);
        labels.add_name(1, &utf16("a\0"));
        labels.add_name(1, &utf16("b\0"));
        labels.read_languages(reader(&body)).unwrap();
        let label = |language: Option<&[u8]>, name: &str| Label {
            language: language.and_then(Language::new).unwrap_or_default(),
            name: name.to_owned(),
        };
        assert_eq!(labels.of(1), label(Some(b"pol"), "a"));
        assert_eq!(labels.of(2), label(Some(b"eng"), ""));
        assert_eq!(labels.of(3), label(None, ""));
        assert_eq!(labels.of(4), Label::default());
    }

    #[test]
    fn only_known_names_with_texts_are_taken() {
        const NUMBER: u16 = 3;
        let lines = [
            ("WM/Year\0", IS_TEXT, utf16("1999\0")),
            ("WM/Genre\0", NUMBER, vec![1, 0, 0, 0]),
            ("WM/Other\0", IS_TEXT, utf16("x\0")),
            ("Comment\0", IS_TEXT, utf16("c\0")),
            ("Description\0", IS_TEXT, utf16("d\0")),
        ];
        let mut body = (lines.len() as u16 + 1).to_le_bytes().to_vec();
        for (name, kind, value) in &lines {
            put(&mut body, &utf16(name));
            body.extend(kind.to_le_bytes());
            put(&mut body, value);
        }
        let mut story = Story::default();
        // one more was promised
        read_extended_description(&mut story, reader(&body)).unwrap_err();
        let mut expected = Story::default();
        expected.add_note(Topic::Date, "1999".to_owned());
        expected.add_note(Topic::Comment, "c".to_owned());
        expected.add_note(Topic::Description, "d".to_owned());
        assert_eq!(story, expected);
    }
}
