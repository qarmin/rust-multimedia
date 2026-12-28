//! Fields that all kinds of tags can hold under a free name and ID3v2 in a frame of its own.

use super::{Id3v2, YEAR_RELEASED, new_id};
use crate::{
    control::Cancel,
    error::Result,
    tags::{
        TagKey,
        data::MAX_TEXT,
        free_names::FreeName,
        id3_frame::Version,
        id3_people::{
            ALL_PEOPLE, FILE_ID, INVOLVED, MUSICIANS, Person, is_people, people_of, recording_id_body, render_people,
        },
        id3_text::{Encoding, encode},
    },
};

/// Date of the first release.
const RELEASED: [u8; 4] = *b"TDOR";
const YEAR_DIGITS: usize = 4;
/// Frames of version 2.4 that the older ones do not have.
const NEW_IDS: [[u8; 4]; 4] = [RELEASED, *b"TDRL", *b"TMOO", *b"TSST"];

/// Frames with nothing but an address on the web.
const fn is_link(id: [u8; 4]) -> bool {
    matches!(id, [b'W', ..])
}

impl Id3v2 {
    /// Adds a field that has a frame, or people, or the number of the recording; false when nothing of that can hold it.
    pub(super) fn add_free(&mut self, free: &FreeName, values: &[String]) -> bool {
        let people: Option<Vec<_>> = values.iter().map(|value| Person::of_field(free, value)).collect();
        if let Some(people) = people {
            self.add_people(people);
            return true;
        }
        if free.is_recording_id() {
            let bodies: Option<Vec<_>> = values.iter().map(|value| recording_id_body(value)).collect();
            // Only one number of the same owner is allowed.
            let Some([body]) = bodies.as_deref() else { return false };
            self.push(FILE_ID, body.clone());
            return true;
        }
        let is_new = self.version == Version::V4;
        let id = match free.id3 {
            Some(RELEASED) if !is_new && values.iter().all(|value| value.len() == YEAR_DIGITS) => YEAR_RELEASED,
            Some(id) if is_new || !NEW_IDS.contains(&id) => id,
            _ => return false,
        };
        if !self.has_id(id) {
            return false;
        }
        if is_link(id) {
            if !values.iter().all(|value| value.is_ascii()) {
                return false;
            }
            for value in values {
                self.push(id, value.clone().into_bytes());
            }
            return true;
        }
        if is_new {
            let texts: Vec<_> = values.iter().map(String::as_str).collect();
            self.push(id, encode(Encoding::Utf8, &texts, true));
        } else {
            let joined = values.join("/");
            self.push(id, encode(self.encoding(&joined), &[&joined], true));
        }
        true
    }

    /// Each kind of list may only be there once, so new people join the ones that are left.
    fn add_people(&mut self, people: Vec<Person>) {
        let is_new = self.version == Version::V4;
        let (involved, musicians): (Vec<_>, Vec<_>) = if is_new {
            people.into_iter().partition(Person::is_involved)
        } else {
            (people, Vec::new())
        };
        let id = if is_new { INVOLVED } else { ALL_PEOPLE };
        for (id, new) in [(id, involved), (MUSICIANS, musicians)] {
            if new.is_empty() {
                continue;
            }
            let old = self
                .frames
                .iter_mut()
                .find(|frame| new_id(frame.id) == id && frame.flags == 0);
            let Some(frame) = old else {
                self.push(id, render_people(&new, is_new));
                continue;
            };
            let mut all = people_of(frame.body.bytes(), &Cancel::default()).unwrap_or_default();
            all.extend(new);
            frame.body = render_people(&all, is_new).into();
        }
    }

    pub(super) fn remove_people(&mut self, key: &TagKey, cancel: &Cancel) -> Result<()> {
        let is_new = self.version == Version::V4;
        let mut has_empty = false;
        for frame in self.frames.iter_mut().filter(|frame| is_people(new_id(frame.id))) {
            let mut people = match frame.content(self.version, cancel)? {
                Some(content) if content.len() <= MAX_TEXT => people_of(&content, cancel)?,
                _ => continue,
            };
            let count = people.len();
            people.retain(|person| !person.is_of(key));
            if people.len() < count {
                has_empty |= people.is_empty();
                frame.flags = 0;
                frame.body = render_people(&people, is_new).into();
            }
        }
        if has_empty {
            // Nothing but the byte of the encoding is left.
            self.frames
                .retain(|frame| !is_people(new_id(frame.id)) || frame.body.bytes().len() > 1);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        problem::Problems,
        tags::{Field, data::Shared, store::TagStore},
    };

    fn value(fields: &[Field], name: &str) -> Vec<String> {
        let key = TagKey::Custom(name.to_owned());
        let same = fields.iter().filter(|field| field.key.is_same(&key));
        same.map(|field| field.value.clone()).collect()
    }

    #[test]
    fn frames_of_all_versions_hold_what_others_name_freely() {
        const ID: &str = "b1a9c0e9-d987-4042-ae91-78d6a3267d69";
        const EDITED: [(&str, &str, [&[u8]; 3]); 9] = [
            ("LYRICIST", "poet", [b"TXT", b"TEXT", b"TEXT"]),
            ("MOOD", "calm", [b"TXX", b"TXXX", b"TMOO"]),
            ("ORIGINALDATE", "1999", [b"TOR", b"TORY", b"TDOR"]),
            ("WEBSITE", "http://example.com", [b"WAR", b"WOAR", b"WOAR"]),
            ("PRODUCER", "One", [b"IPL", b"IPLS", b"TIPL"]),
            ("PERFORMER", "Two (violin)", [b"IPL", b"IPLS", b"TMCL"]),
            ("MUSICBRAINZ_TRACKID", ID, [b"UFI", b"UFID", b"UFID"]),
            ("MUSICBRAINZ_ALBUMID", ID, [b"TXX", b"TXXX", b"TXXX"]),
            ("RELEASETYPE", "live", [b"TXX", b"TXXX", b"TXXX"]),
        ];
        let cancel = Cancel::default();
        for (index, version) in [Version::V2, Version::V3, Version::V4].into_iter().enumerate() {
            let mut tag = Id3v2 {
                version,
                ..Id3v2::default()
            };
            for (name, text, frames) in EDITED {
                tag.add(&TagKey::of_name(name), &[text.to_owned()]);
                let written = tag.frames.iter().any(|frame| frame.id.starts_with(frames[index]));
                assert!(written, "{name} in {version:?}");
            }
            let whole: Shared = tag.render(0).unwrap().joined(&cancel).unwrap();
            let mut problems = Problems::default();
            let mut tag = Id3v2::parse(&whole, 0, &mut problems, &cancel).unwrap();
            assert!(problems.is_empty(), "{version:?}: {problems:?}");
            let fields = tag.fields(&cancel).unwrap();
            for (name, text, _) in EDITED {
                assert_eq!(value(&fields, name), [text], "{name} in {version:?}");
            }

            tag.remove(&TagKey::Custom("PRODUCER".to_owned()), &cancel).unwrap();
            tag.remove(&TagKey::Custom("MUSICBRAINZ_TRACKID".to_owned()), &cancel)
                .unwrap();
            let fields = tag.fields(&cancel).unwrap();
            assert!(value(&fields, "PRODUCER").is_empty(), "{version:?}");
            assert!(value(&fields, "MUSICBRAINZ_TRACKID").is_empty(), "{version:?}");
            assert_eq!(value(&fields, "PERFORMER"), ["Two (violin)"], "{version:?}");
            assert_eq!(value(&fields, "MUSICBRAINZ_ALBUMID"), [ID], "{version:?}");
        }
    }

    #[test]
    fn a_whole_date_does_not_lose_its_day_in_old_versions() {
        let cancel = Cancel::default();
        let mut tag = Id3v2 {
            version: Version::V3,
            ..Id3v2::default()
        };
        tag.add(&TagKey::of_name("ORIGINALDATE"), &["1999-12-31".to_owned()]);
        assert_eq!(value(&tag.fields(&cancel).unwrap(), "ORIGINALDATE"), ["1999-12-31"]);
    }
}
