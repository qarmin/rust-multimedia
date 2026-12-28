//! Names and texts, each list with what it applies to.

use crate::{
    containers::matroska::{
        ebml::Element,
        encode::element,
        ids::{
            CHECKSUM, VOID,
            tag::{LANGUAGE, NAME, SIMPLE_TAG, TARGET_LEVEL, TARGET_PARTS, TARGET_TRACK, TARGETS, TEXT},
        },
    },
    control::Cancel,
    error::{Error, Result},
    tags::{
        TagKey,
        data::{MAX_ITEMS, MAX_TEXT, Shared, retain},
        text::{from_utf8_or_latin1, until_zero, without_gstreamer_escapes},
    },
};

/// Levels from this one on stand for more than one track.
const ALBUM_LEVEL: u64 = 50;
pub(super) const TRACK_LEVEL: u64 = 30;

/// Names in lists for a whole album that mean something else there.
pub(super) static ALBUM_NAMES: [(TagKey, &str); 5] = [
    (TagKey::Album, "TITLE"),
    (TagKey::AlbumArtist, "ARTIST"),
    (TagKey::DiscNumber, PART_NUMBER),
    (TagKey::TrackTotal, "TOTAL_PARTS"),
    (TagKey::AlbumSort, "TITLESORT"),
];
pub(super) static TRACK_NAMES: [(TagKey, &str); 5] = [
    (TagKey::TrackNumber, PART_NUMBER),
    (TagKey::DiscNumber, "DISC"),
    (TagKey::AlbumArtist, "ALBUM_ARTIST"),
    (TagKey::EncodedBy, "ENCODED_BY"),
    (TagKey::Date, "DATE"),
];
const DATE_RELEASED: &str = "DATE_RELEASED";
/// The level of the list tells whether these are of the track or of the album, for which other tags have names of their own.
const LEVELLED_NAMES: [(&str, [&str; 2]); 2] = [
    ("REPLAYGAIN_GAIN", ["REPLAYGAIN_TRACK_GAIN", "REPLAYGAIN_ALBUM_GAIN"]),
    ("REPLAYGAIN_PEAK", ["REPLAYGAIN_TRACK_PEAK", "REPLAYGAIN_ALBUM_PEAK"]),
];

/// Inside of the tag of a name.
pub(super) const SORT_WITH: &str = "SORT_WITH";
pub(super) const PART_NUMBER: &str = "PART_NUMBER";
/// What has to be added to the number.
pub(super) const PART_OFFSET: &str = "PART_OFFSET";
static SORT_KEYS: [(TagKey, TagKey); 5] = [
    (TagKey::Title, TagKey::TitleSort),
    (TagKey::Artist, TagKey::ArtistSort),
    (TagKey::Album, TagKey::AlbumSort),
    (TagKey::AlbumArtist, TagKey::AlbumArtistSort),
    (TagKey::Composer, TagKey::ComposerSort),
];

/// What the name inside of a tag with this meaning is.
pub(super) fn sort_key_of(key: &TagKey) -> Option<&'static TagKey> {
    SORT_KEYS.iter().find(|(name, _)| name == key).map(|(_, sort)| sort)
}

/// Whether a field in a list for the only track tells about the song. Programs write there how the track was coded as well.
pub(super) const fn is_of_song(key: &TagKey) -> bool {
    !matches!(
        key,
        TagKey::Custom(_) | TagKey::Encoder | TagKey::EncodedBy | TagKey::Language
    )
}

/// An element inside of another one that is in memory.
pub(in crate::tags) struct Piece {
    pub(in crate::tags) id: u32,
    /// With its header.
    pub(in crate::tags) whole: Shared,
    pub(in crate::tags) body: Shared,
}

/// All elements in a body. `offset` is only for messages.
pub(in crate::tags) fn pieces(part: &Shared, offset: u64, cancel: &Cancel) -> Result<Vec<Piece>> {
    let mut rest = part.bytes();
    let mut found = Vec::new();
    while !rest.is_empty() {
        cancel.check()?;
        if found.len() == MAX_ITEMS {
            return Err(Error::limit("the number of elements of a tag", MAX_ITEMS).at_offset(offset));
        }
        let split = Element::parse(rest, 0).and_then(|element| {
            let (whole, behind) = rest.split_at_checked(usize::try_from(element.end()?).ok()?)?;
            Some((element.id, whole, whole.get(element.body as usize..)?, behind))
        });
        let (id, whole, body, behind) =
            split.ok_or_else(|| Error::damaged("an element of the tags is broken", offset))?;
        found.push(Piece {
            id,
            whole: part.part(whole),
            body: part.part(body),
        });
        rest = behind;
    }
    Ok(found)
}

pub(super) fn text_of(piece: &Piece) -> String {
    from_utf8_or_latin1(until_zero(piece.body.bytes()))
}

pub(super) fn number_of(piece: &Piece) -> u64 {
    let bytes = piece.body.bytes();
    bytes.iter().fold(0, |value, &byte| value << 8 | u64::from(byte))
}

#[derive(Debug, Clone)]
pub(super) struct Simple {
    pub(super) name: String,
    /// `None` for one with bytes and one that is too long.
    text: Option<Shared>,
    /// How the name in the text is sorted, a tag inside of this one.
    sort: Option<Shared>,
    pub(super) whole: Shared,
}

impl Simple {
    pub(super) fn new(name: &str, value: &str) -> Self {
        let text = value.replace('\0', "");
        let fields = [
            element(NAME, name.as_bytes()),
            element(LANGUAGE, b"und"),
            element(TEXT, text.as_bytes()),
        ];
        Self {
            name: name.to_owned(),
            text: Some(text.into_bytes().into()),
            sort: None,
            whole: element(SIMPLE_TAG, &fields.concat()).into(),
        }
    }

    fn parse(piece: Piece, offset: u64, cancel: &Cancel) -> Result<Self> {
        let fields = pieces(&piece.body, offset, cancel)?;
        let mut sort = None;
        for field in &fields {
            if sort.is_none() && field.id == SIMPLE_TAG {
                let inner = pieces(&field.body, offset, cancel)?;
                sort = is_sort_name(&inner).then(|| short_text(&inner)).flatten();
            }
        }
        Ok(Self {
            name: find(&fields, NAME).map(text_of).unwrap_or_default(),
            text: short_text(&fields),
            sort,
            whole: piece.whole,
        })
    }

    pub(super) fn text(&self) -> Option<String> {
        self.text.as_ref().map(decode)
    }

    pub(super) fn sort_name(&self) -> Option<String> {
        self.sort.as_ref().map(decode)
    }

    pub(super) fn remove_sort_name(&mut self, cancel: &Cancel) -> Result<()> {
        let mut body = Vec::new();
        for piece in pieces(&self.whole, 0, cancel)? {
            for field in pieces(&piece.body, 0, cancel)? {
                if field.id != SIMPLE_TAG || !is_sort_name(&pieces(&field.body, 0, cancel)?) {
                    body.extend(field.whole.bytes());
                }
            }
        }
        self.whole = element(SIMPLE_TAG, &body).into();
        self.sort = None;
        // The old text would keep all of the tags in memory.
        self.text = self.text.take().map(|text| text.bytes().to_vec().into());
        Ok(())
    }
}

fn find(fields: &[Piece], id: u32) -> Option<&Piece> {
    fields.iter().find(|field| field.id == id)
}

fn is_sort_name(fields: &[Piece]) -> bool {
    find(fields, NAME).is_some_and(|name| text_of(name).eq_ignore_ascii_case(SORT_WITH))
}

fn short_text(fields: &[Piece]) -> Option<Shared> {
    find(fields, TEXT)
        .filter(|text| text.body.bytes().len() <= MAX_TEXT)
        .map(|text| text.body.clone())
}

fn decode(text: &Shared) -> String {
    let text = from_utf8_or_latin1(until_zero(text.bytes()));
    without_gstreamer_escapes(&text).unwrap_or(text)
}

#[derive(Debug, Clone, Default)]
pub(super) struct List {
    /// `None` when the file does not tell, as ffmpeg does for all tags, also those of a track.
    pub(super) level: Option<u64>,
    /// Whether it applies to a part of the file only.
    pub(super) is_partial: bool,
    /// The track it applies to, when it names nothing smaller.
    pub(super) track: Option<u64>,
    /// Everything that is no tag.
    pub(super) others: Vec<Shared>,
    pub(super) tags: Vec<Simple>,
}

impl List {
    pub(super) fn parse(body: &Shared, offset: u64, cancel: &Cancel) -> Result<Self> {
        let mut list = Self::default();
        let mut is_for_less = false;
        for piece in pieces(body, offset, cancel)? {
            match piece.id {
                SIMPLE_TAG => {
                    list.tags.push(Simple::parse(piece, offset, cancel)?);
                    continue;
                }
                CHECKSUM | VOID => continue,
                TARGETS => {
                    for target in pieces(&piece.body, offset, cancel)? {
                        match target.id {
                            TARGET_LEVEL => list.level = Some(number_of(&target)),
                            id if TARGET_PARTS.contains(&id) => {
                                let number = number_of(&target);
                                list.is_partial |= number != 0;
                                match id {
                                    _ if number == 0 => {}
                                    TARGET_TRACK => list.track = Some(number),
                                    _ => is_for_less = true,
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
            list.others.push(piece.whole);
        }
        if is_for_less {
            list.track = None;
        }
        Ok(list)
    }

    pub(super) fn is_album(&self) -> bool {
        self.level.is_some_and(|level| level >= ALBUM_LEVEL)
    }

    pub(super) fn key_of(&self, name: &str) -> TagKey {
        let names = if self.is_album() { &ALBUM_NAMES } else { &TRACK_NAMES };
        let known = names.iter().find(|(_, own)| own.eq_ignore_ascii_case(name));
        match known {
            Some((key, _)) => key.clone(),
            None if name.eq_ignore_ascii_case(DATE_RELEASED) => TagKey::Date,
            None => {
                let mut levelled = LEVELLED_NAMES.iter();
                let levelled = levelled.find(|(own, _)| own.eq_ignore_ascii_case(name));
                match levelled {
                    Some((_, [_, album])) if self.is_album() => TagKey::Custom((*album).to_owned()),
                    Some((_, [track, _])) => TagKey::Custom((*track).to_owned()),
                    None => TagKey::of_name(name),
                }
            }
        }
    }

    /// Whether it applies to nothing but this track, and to the whole file with it.
    pub(super) fn is_for(&self, only_track: Option<u64>) -> bool {
        self.is_partial && self.track.is_some() && self.track == only_track
    }

    /// The number of this track or disc among all of them, when the list counts from another one and tells where that begins.
    pub(super) fn whole_number(&self) -> Option<u64> {
        let number = |name: &str| {
            let mut tags = self.tags.iter().filter(|tag| tag.name.eq_ignore_ascii_case(name));
            tags.find_map(Simple::text)?.trim().parse::<u64>().ok()
        };
        number(PART_NUMBER)?.checked_add(number(PART_OFFSET)?)
    }

    /// Takes the tags with this meaning away, and what only makes sense beside them.
    pub(super) fn remove(&mut self, key: &TagKey, cancel: &Cancel) -> Result<()> {
        let mut tags = std::mem::take(&mut self.tags);
        let removed = retain(&mut tags, cancel, |tag| {
            let name = if tag.name.eq_ignore_ascii_case(PART_OFFSET) && !matches!(key, TagKey::Custom(_)) {
                PART_NUMBER
            } else {
                tag.name.as_str()
            };
            Ok(!self.key_of(name).is_same(key))
        });
        let sorted = removed.and_then(|()| {
            tags.iter_mut()
                .filter(|tag| tag.sort.is_some() && sort_key_of(&self.key_of(&tag.name)) == Some(key))
                .try_for_each(|tag| tag.remove_sort_name(cancel))
        });
        self.tags = tags;
        sorted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_level_gives_names_their_meaning() {
        let list = |level| List {
            level,
            ..List::default()
        };
        let custom = |name: &str| TagKey::Custom(name.to_owned());
        for (level, name, key) in [
            (None, "TITLE", TagKey::Title),
            (Some(TRACK_LEVEL), "PART_NUMBER", TagKey::TrackNumber),
            (Some(ALBUM_LEVEL), "TITLE", TagKey::Album),
            (Some(ALBUM_LEVEL), "TOTAL_PARTS", TagKey::TrackTotal),
            (Some(ALBUM_LEVEL), "DATE_RELEASED", TagKey::Date),
            (Some(TRACK_LEVEL), "replaygain_gain", custom("REPLAYGAIN_TRACK_GAIN")),
            (Some(ALBUM_LEVEL), "REPLAYGAIN_PEAK", custom("REPLAYGAIN_ALBUM_PEAK")),
            (None, "MIXED_BY", custom("MIXED_BY")),
        ] {
            assert_eq!(list(level).key_of(name), key, "{level:?} {name}");
        }
    }
    #[test]
    fn sort_names_and_offsets_belong_to_other_tags() {
        let cancel = Cancel::default();
        let text = |name: &str, text: &str| [element(NAME, name.as_bytes()), element(TEXT, text.as_bytes())].concat();
        let sort = element(SIMPLE_TAG, &text("sort_with", "Beatles, The"));
        let other = element(SIMPLE_TAG, &text("URL", "somewhere"));
        let body = [
            element(
                SIMPLE_TAG,
                &[text("ARTIST", "The Beatles"), sort, other.clone()].concat(),
            ),
            element(SIMPLE_TAG, &text("PART_NUMBER", "3")),
            element(SIMPLE_TAG, &text("PART_OFFSET", "10")),
        ]
        .concat();
        let mut list = List::parse(&body.into(), 0, &cancel).unwrap();
        assert_eq!(list.tags[0].sort_name().as_deref(), Some("Beatles, The"));
        assert_eq!(list.whole_number(), Some(13));
        list.remove(&TagKey::ArtistSort, &cancel).unwrap();
        assert_eq!(list.tags[0].sort_name(), None);
        let expected = element(SIMPLE_TAG, &[text("ARTIST", "The Beatles"), other].concat());
        assert_eq!(list.tags[0].whole.bytes(), expected);
        list.remove(&TagKey::TrackNumber, &cancel).unwrap();
        assert_eq!(list.tags.len(), 1);
    }
}
