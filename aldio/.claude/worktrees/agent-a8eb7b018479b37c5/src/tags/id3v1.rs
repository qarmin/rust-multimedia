//! ID3v1 and 1.1, 128 bytes at the end of a file.

use std::ops::Range;

use super::{
    Field, Picture, TagFormat, TagKey,
    genres::{genre_name, genre_number},
    store::{TagStore, push_field, split_pair},
    text::{from_latin1, until_zero},
};
use crate::{control::Cancel, error::Result};

pub(crate) const BYTES: usize = 128;
const COMMENT: Range<usize> = 97..127;
/// In version 1.1 the comment ends with a zero and the number of the track.
const TRACK_MARK: usize = 125;
const TRACK: usize = 126;
const GENRE: usize = 127;
const NO_GENRE: u8 = 255;

/// The tag as it is in the file, so that what is cut off stays as it was.
#[derive(Debug, Clone)]
pub(super) struct Id3v1(pub(super) [u8; BYTES]);

const TEXTS: [(TagKey, Range<usize>, &str); 4] = [
    (TagKey::Title, 3..33, "title"),
    (TagKey::Artist, 33..63, "artist"),
    (TagKey::Album, 63..93, "album"),
    (TagKey::Date, 93..97, "year"),
];

impl Id3v1 {
    fn track(&self) -> Option<u8> {
        let byte = |index: usize| self.0.get(index).copied().unwrap_or(0);
        Some(byte(TRACK)).filter(|&track| track != 0 && byte(TRACK_MARK) == 0)
    }

    fn comment(&self) -> Range<usize> {
        if self.track().is_some() {
            COMMENT.start..TRACK_MARK
        } else {
            COMMENT
        }
    }

    fn put(&mut self, place: Range<usize>, value: &str) {
        let mut letters = value.chars().map(|letter| u8::try_from(letter).unwrap_or(b'?'));
        for byte in self.0.get_mut(place).into_iter().flatten() {
            *byte = letters.next().unwrap_or(0);
        }
    }
}

impl TagStore for Id3v1 {
    fn format(&self) -> TagFormat {
        TagFormat::Id3v1
    }

    fn fields(&self, _cancel: &Cancel) -> Result<Vec<Field>> {
        let mut fields = Vec::new();
        for (key, place, name) in TEXTS.into_iter().chain([(TagKey::Comment, self.comment(), "comment")]) {
            let value = from_latin1(until_zero(self.0.get(place).unwrap_or_default()));
            if !value.trim_end().is_empty() {
                push_field(&mut fields, key, name, value.trim_end().to_owned());
            }
        }
        if let Some(track) = self.track() {
            push_field(&mut fields, TagKey::TrackNumber, "track", track.to_string());
        }
        if let Some(genre) = self.0.get(GENRE).and_then(|&number| genre_name(usize::from(number))) {
            push_field(&mut fields, TagKey::Genre, "genre", genre.to_owned());
        }
        Ok(fields)
    }

    fn pictures(&self, _cancel: &Cancel) -> Result<Vec<Picture>> {
        Ok(Vec::new())
    }

    fn remove(&mut self, key: &TagKey, _cancel: &Cancel) -> Result<()> {
        self.add(key, &[]);
        Ok(())
    }

    fn add(&mut self, key: &TagKey, values: &[String]) {
        let value = values.first().map_or("", String::as_str);
        if let Some((_, place, _)) = TEXTS.into_iter().find(|(text, ..)| text == key) {
            self.put(place, value);
            return;
        }
        match key {
            TagKey::Comment => self.put(self.comment(), value),
            TagKey::TrackNumber => {
                let track = u8::try_from(split_pair(value).0).unwrap_or(0);
                if track != 0 || self.track().is_some() {
                    self.0[TRACK_MARK] = 0;
                    self.0[TRACK] = track;
                }
            }
            TagKey::Genre => self.0[GENRE] = genre_number(value).unwrap_or(NO_GENRE),
            _ => {}
        }
    }

    fn set_pictures(&mut self, _pictures: &[Picture], _cancel: &Cancel) -> Result<()> {
        Ok(())
    }

    fn clear(&mut self) {
        self.put(3..GENRE, "");
        self.0[GENRE] = NO_GENRE;
    }
}
