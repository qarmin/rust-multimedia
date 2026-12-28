//! Lists of ID3v2 that say who did what, and the number of a recording at `MusicBrainz`.

use super::{
    TagKey,
    data::MAX_ITEMS,
    free_names::{ARRANGER, DJ_MIXER, ENGINEER, FreeName, MIXER, PERFORMER, PRODUCER, RECORDING_ID},
    id3_text::{Encoding, decode, encode},
    text::{from_latin1, until_zero},
};
use crate::{control::Cancel, error::Result};

/// Everybody but musicians.
pub(super) const INVOLVED: [u8; 4] = *b"TIPL";
/// Musicians with their instruments.
pub(super) const MUSICIANS: [u8; 4] = *b"TMCL";
/// Both in one list, before version 2.4.
pub(super) const ALL_PEOPLE: [u8; 4] = *b"IPLS";
pub(super) const FILE_ID: [u8; 4] = *b"UFID";
const MUSICBRAINZ: &[u8] = b"http://musicbrainz.org";

/// The parts that have a field of their own; whoever has another one plays an instrument.
const PARTS: [(&str, &str); 5] = [
    (ARRANGER, "arranger"),
    (ENGINEER, "engineer"),
    (DJ_MIXER, "DJ-mix"),
    (MIXER, "mix"),
    (PRODUCER, "producer"),
];
/// For musicians whose instrument is not known.
const SOME_INSTRUMENT: &str = "performer";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Person {
    part: String,
    name: String,
}

impl Person {
    /// The name of the field and its value.
    pub(super) fn field(&self) -> (&'static str, String) {
        let known = PARTS.iter().find(|(_, part)| part.eq_ignore_ascii_case(&self.part));
        match known {
            Some((field, _)) => (*field, self.name.clone()),
            None if self.part.is_empty() || self.part.eq_ignore_ascii_case(SOME_INSTRUMENT) => {
                (PERFORMER, self.name.clone())
            }
            None => (PERFORMER, format!("{} ({})", self.name, self.part)),
        }
    }

    /// `None` when the field does not name people.
    pub(super) fn of_field(field: &FreeName, value: &str) -> Option<Self> {
        if field.name == PERFORMER {
            let split = value.strip_suffix(')').and_then(|value| value.rsplit_once(" ("));
            let (name, part) = split.unwrap_or((value, SOME_INSTRUMENT));
            return Some(Self {
                part: part.to_owned(),
                name: name.to_owned(),
            });
        }
        let (_, part) = PARTS.iter().find(|(name, _)| *name == field.name)?;
        Some(Self {
            part: (*part).to_owned(),
            name: value.to_owned(),
        })
    }

    /// Not a musician.
    pub(super) fn is_involved(&self) -> bool {
        self.field().0 != PERFORMER
    }

    pub(super) fn is_of(&self, key: &TagKey) -> bool {
        key.free().is_some_and(|free| free.name == self.field().0)
    }
}

pub(super) const fn is_people(id: [u8; 4]) -> bool {
    matches!(id, INVOLVED | MUSICIANS | ALL_PEOPLE)
}

/// The people in the content of a frame.
pub(super) fn people_of(content: &[u8], cancel: &Cancel) -> Result<Vec<Person>> {
    let Some((&encoding, rest)) = content.split_first() else {
        return Ok(Vec::new());
    };
    let texts = decode(Encoding::of_byte(encoding), rest, cancel)?;
    let person = |pair: &[String]| {
        let [part, name] = pair else { return None };
        Some(Person {
            part: part.clone(),
            name: name.clone(),
        })
    };
    Ok(texts.chunks(2).take(MAX_ITEMS).filter_map(person).collect())
}

pub(super) fn render_people(people: &[Person], has_utf8: bool) -> Vec<u8> {
    let texts: Vec<_> = people
        .iter()
        .flat_map(|person| [person.part.as_str(), person.name.as_str()])
        .collect();
    encode(Encoding::for_text(&texts.concat(), has_utf8), &texts, true)
}

/// The number of the recording when the frame is from `MusicBrainz`.
pub(super) fn recording_id(body: &[u8]) -> Option<(TagKey, Vec<String>)> {
    let owner = until_zero(body);
    let id = body.get(owner.len() + 1..).filter(|_| owner == MUSICBRAINZ)?;
    Some((
        TagKey::Custom(RECORDING_ID.to_owned()),
        vec![from_latin1(until_zero(id))],
    ))
}

/// The frame allows 64 bytes, of which the real ones have 36.
pub(super) fn recording_id_body(id: &str) -> Option<Vec<u8>> {
    const MAX_ID_BYTES: usize = 64;
    let fits = id.is_ascii() && id.len() <= MAX_ID_BYTES;
    fits.then(|| [MUSICBRAINZ, &[0], id.as_bytes()].concat())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn people_go_there_and_back() {
        let cancel = Cancel::default();
        let body = b"\x03producer\0One\0violin\0Two\0DJ-MIX\0Three\0performer\0Four\0left over";
        let people = people_of(body, &cancel).unwrap();
        let fields: Vec<_> = people.iter().map(Person::field).collect();
        let expected = [
            (PRODUCER, "One"),
            (PERFORMER, "Two (violin)"),
            (DJ_MIXER, "Three"),
            (PERFORMER, "Four"),
        ];
        assert_eq!(fields, expected.map(|(field, value)| (field, value.to_owned())));
        let again: Vec<_> = fields
            .iter()
            .map(|(field, value)| Person::of_field(FreeName::of(field).unwrap(), value).unwrap())
            .collect();
        assert_eq!(again.iter().map(Person::field).collect::<Vec<_>>(), fields);
        for has_utf8 in [false, true] {
            assert_eq!(people_of(&render_people(&people, has_utf8), &cancel).unwrap(), people);
        }
    }

    #[test]
    fn only_numbers_of_musicbrainz_are_read() {
        let id = "b1a9c0e9-d987-4042-ae91-78d6a3267d69";
        let body = recording_id_body(id).unwrap();
        let (key, values) = recording_id(&body).unwrap();
        assert_eq!(
            (key.to_string().as_str(), values.as_slice()),
            (RECORDING_ID, &[id.to_owned()][..])
        );
        assert_eq!(recording_id(b"http://example.com\0abc"), None);
        assert_eq!(recording_id(MUSICBRAINZ), None);
        assert_eq!(recording_id_body(&"x".repeat(65)), None);
    }
}
