//! Tags of Matroska: names and texts, each list with what it applies to. Pictures are attached files.

use super::{
    Field, Picture, TagFormat, TagKey,
    data::{MAX_ITEMS, MAX_TEXT, Parts, Shared, retain},
    store::{TagStore, push_field},
    text::{from_utf8_or_latin1, until_zero},
};
use crate::{
    containers::matroska::{
        ebml::Element,
        encode::{element, header, uint},
        ids::{
            CHECKSUM, VOID,
            tag::{
                ATTACHED_FILE, FILE_DATA, FILE_DESCRIPTION, FILE_ID, FILE_NAME, FILE_TYPE, LANGUAGE, NAME, SIMPLE_TAG,
                TAG, TARGET_LEVEL, TARGET_PARTS, TARGETS, TEXT,
            },
        },
    },
    control::Cancel,
    error::{Error, Result},
};

/// Levels from this one on stand for more than one track.
const ALBUM_LEVEL: u64 = 50;
const TRACK_LEVEL: u64 = 30;
const IMAGE: &str = "image/";
const BACK: &str = "back";

/// Names in lists for a whole album that mean something else there.
static ALBUM_NAMES: [(TagKey, &str); 5] = [
    (TagKey::Album, "TITLE"),
    (TagKey::AlbumArtist, "ARTIST"),
    (TagKey::DiscNumber, "PART_NUMBER"),
    (TagKey::TrackTotal, "TOTAL_PARTS"),
    (TagKey::AlbumSort, "TITLESORT"),
];
static TRACK_NAMES: [(TagKey, &str); 5] = [
    (TagKey::TrackNumber, "PART_NUMBER"),
    (TagKey::DiscNumber, "DISC"),
    (TagKey::AlbumArtist, "ALBUM_ARTIST"),
    (TagKey::EncodedBy, "ENCODED_BY"),
    (TagKey::Date, "DATE"),
];
const DATE_RELEASED: &str = "DATE_RELEASED";

/// An element inside of another one that is in memory.
pub(super) struct Piece {
    pub(super) id: u32,
    /// With its header.
    pub(super) whole: Shared,
    pub(super) body: Shared,
}

/// All elements in a body. `offset` is only for messages.
pub(super) fn pieces(part: &Shared, offset: u64, cancel: &Cancel) -> Result<Vec<Piece>> {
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

fn text_of(piece: &Piece) -> String {
    from_utf8_or_latin1(until_zero(piece.body.bytes()))
}

fn number_of(piece: &Piece) -> u64 {
    let bytes = piece.body.bytes();
    bytes.iter().fold(0, |value, &byte| value << 8 | u64::from(byte))
}

#[derive(Debug, Clone)]
struct Simple {
    name: String,
    /// `None` for one with bytes and one that is too long.
    text: Option<Shared>,
    whole: Shared,
}

impl Simple {
    fn new(name: &str, value: &str) -> Self {
        let text = value.replace('\0', "");
        let fields = [
            element(NAME, name.as_bytes()),
            element(LANGUAGE, b"und"),
            element(TEXT, text.as_bytes()),
        ];
        Self {
            name: name.to_owned(),
            text: Some(text.into_bytes().into()),
            whole: element(SIMPLE_TAG, &fields.concat()).into(),
        }
    }
}

#[derive(Debug, Clone, Default)]
struct List {
    /// `None` when the file does not tell, as ffmpeg does for all tags, also those of a track.
    level: Option<u64>,
    /// Whether it applies to a part of the file only.
    is_partial: bool,
    /// Everything that is no tag.
    others: Vec<Shared>,
    tags: Vec<Simple>,
}

impl List {
    fn parse(body: &Shared, offset: u64, cancel: &Cancel) -> Result<Self> {
        let mut list = Self::default();
        for piece in pieces(body, offset, cancel)? {
            match piece.id {
                SIMPLE_TAG => {
                    let fields = pieces(&piece.body, offset, cancel)?;
                    let field = |id| fields.iter().find(|field| field.id == id);
                    list.tags.push(Simple {
                        name: field(NAME).map(text_of).unwrap_or_default(),
                        text: field(TEXT)
                            .filter(|text| text.body.bytes().len() <= MAX_TEXT)
                            .map(|text| text.body.clone()),
                        whole: piece.whole,
                    });
                    continue;
                }
                CHECKSUM | VOID => continue,
                TARGETS => {
                    for target in pieces(&piece.body, offset, cancel)? {
                        match target.id {
                            TARGET_LEVEL => list.level = Some(number_of(&target)),
                            id if TARGET_PARTS.contains(&id) => list.is_partial |= number_of(&target) != 0,
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
            list.others.push(piece.whole);
        }
        Ok(list)
    }

    fn is_album(&self) -> bool {
        self.level.is_some_and(|level| level >= ALBUM_LEVEL)
    }

    fn key_of(&self, name: &str) -> TagKey {
        let names = if self.is_album() { &ALBUM_NAMES } else { &TRACK_NAMES };
        let known = names.iter().find(|(_, own)| own.eq_ignore_ascii_case(name));
        match known {
            Some((key, _)) => key.clone(),
            None if name.eq_ignore_ascii_case(DATE_RELEASED) => TagKey::Date,
            None => TagKey::of_name(name),
        }
    }
}

#[derive(Debug, Clone)]
struct File {
    /// Name, type and description; `None` when it is no picture.
    picture: Option<[String; 3]>,
    data: Shared,
    whole: Parts,
}

#[derive(Debug, Clone, Default)]
pub(super) struct MatroskaTag {
    /// In the description of the segment and not among the tags.
    pub(super) title: Option<String>,
    lists: Vec<List>,
    files: Vec<File>,
    /// `WebM` knows no attached files.
    pub(super) is_webm: bool,
    pub(super) are_files_changed: bool,
}

impl MatroskaTag {
    pub(super) fn add_tags(&mut self, body: &Shared, offset: u64, cancel: &Cancel) -> Result<()> {
        for piece in pieces(body, offset, cancel)? {
            if piece.id == TAG {
                self.lists.push(List::parse(&piece.body, offset, cancel)?);
            }
        }
        Ok(())
    }

    pub(super) fn add_files(&mut self, body: &Shared, offset: u64, cancel: &Cancel) -> Result<()> {
        for piece in pieces(body, offset, cancel)? {
            if piece.id != ATTACHED_FILE {
                continue;
            }
            let fields = pieces(&piece.body, offset, cancel)?;
            let field = |id| fields.iter().find(|field| field.id == id);
            let text = |id| field(id).map(text_of).unwrap_or_default();
            let mime = text(FILE_TYPE);
            self.files.push(File {
                picture: mime
                    .starts_with(IMAGE)
                    .then(|| [text(FILE_NAME), mime, text(FILE_DESCRIPTION)]),
                data: field(FILE_DATA).map(|data| data.body.clone()).unwrap_or_default(),
                whole: piece.whole.into(),
            });
        }
        Ok(())
    }

    /// Body of the element with all tags.
    pub(super) fn render_tags(&self) -> Parts {
        let mut data = Parts::default();
        for List { others, tags, .. } in self.lists.iter().filter(|list| !list.tags.is_empty()) {
            let len = others.iter().chain(tags.iter().map(|tag| &tag.whole));
            let len = len.map(|part| part.bytes().len() as u64).sum();
            data.push(&header(TAG, len));
            for part in others.iter().chain(tags.iter().map(|tag| &tag.whole)) {
                data.push_shared(part);
            }
        }
        data
    }

    /// Body of the element with all attached files.
    pub(super) fn render_files(&self) -> Parts {
        let mut data = Parts::default();
        for file in &self.files {
            data.append(&file.whole);
        }
        data
    }
}

/// Unlike that of any other file, as far as the content tells.
fn file_id(data: &[u8], index: usize, cancel: &Cancel) -> Result<u64> {
    let mut checksum = crc32fast::Hasher::new();
    for piece in data.chunks(1 << 16) {
        cancel.check()?;
        checksum.update(piece);
    }
    Ok((index as u64 + 1) << 32 | u64::from(checksum.finalize()))
}

impl TagStore for MatroskaTag {
    fn format(&self) -> TagFormat {
        TagFormat::Matroska
    }

    fn fields(&self, cancel: &Cancel) -> Result<Vec<Field>> {
        let mut fields = Vec::new();
        if let Some(title) = &self.title {
            push_field(&mut fields, TagKey::Title, "Title", title.clone());
        }
        for list in self.lists.iter().filter(|list| !list.is_partial) {
            for tag in &list.tags {
                cancel.check()?;
                let Some(text) = &tag.text else { continue };
                let text = from_utf8_or_latin1(until_zero(text.bytes()));
                let key = list.key_of(&tag.name);
                if key != TagKey::Title || self.title.as_ref() != Some(&text) {
                    push_field(&mut fields, key, &tag.name, text);
                }
            }
        }
        Ok(fields)
    }

    fn pictures(&self, cancel: &Cancel) -> Result<Vec<Picture>> {
        let mut pictures = Vec::new();
        for file in &self.files {
            let Some([name, mime, description]) = &file.picture else {
                continue;
            };
            let is_back = name.to_ascii_lowercase().contains(BACK);
            pictures.push(Picture {
                kind: if is_back {
                    Picture::BACK_COVER
                } else {
                    Picture::FRONT_COVER
                },
                mime: mime.clone(),
                description: description.clone(),
                data: cancel.copy_of(file.data.bytes())?,
            });
        }
        Ok(pictures)
    }

    fn remove(&mut self, key: &TagKey, cancel: &Cancel) -> Result<()> {
        if *key == TagKey::Title {
            self.title = None;
        }
        for list in self.lists.iter_mut().filter(|list| !list.is_partial) {
            let mut tags = std::mem::take(&mut list.tags);
            let result = retain(&mut tags, cancel, |tag| Ok(!list.key_of(&tag.name).is_same(key)));
            list.tags = tags;
            result?;
        }
        Ok(())
    }

    fn add(&mut self, key: &TagKey, values: &[String]) {
        let has_album = self.lists.iter().any(|list| !list.is_partial && list.is_album());
        let find = |names: &'static [(TagKey, &'static str)]| {
            let name = names.iter().find(|(known, _)| known == key);
            name.map(|(_, name)| (*name).to_owned())
        };
        let album_name = find(&ALBUM_NAMES).filter(|_| has_album);
        let is_for_album = album_name.is_some();
        let name = album_name
            .or_else(|| find(&TRACK_NAMES))
            .unwrap_or_else(|| key.to_string());
        if name.is_empty() || name.contains('\0') {
            return;
        }
        let place = self
            .lists
            .iter()
            .position(|list| !list.is_partial && list.is_album() == is_for_album);
        let place = place.unwrap_or_else(|| {
            // Without a level beside those of an album it would stand for the album too.
            let level = has_album.then_some(TRACK_LEVEL);
            let body = level.map(|level| uint(TARGET_LEVEL, level)).unwrap_or_default();
            self.lists.push(List {
                level,
                others: vec![element(TARGETS, &body).into()],
                ..List::default()
            });
            self.lists.len() - 1
        });
        if let Some(list) = self.lists.get_mut(place) {
            list.tags.extend(values.iter().map(|value| Simple::new(&name, value)));
        }
    }

    fn set_pictures(&mut self, pictures: &[Picture], cancel: &Cancel) -> Result<()> {
        self.files.retain(|file| file.picture.is_none());
        self.are_files_changed = true;
        if self.is_webm {
            return Ok(());
        }
        for (index, picture) in pictures.iter().enumerate() {
            let place = if picture.kind == Picture::BACK_COVER {
                BACK
            } else {
                "cover"
            };
            let number = if index == 0 { String::new() } else { format!("_{index}") };
            let name = format!("{place}{number}.{}", picture.extension());
            let data = Shared::from(cancel.copy_of(&picture.data)?);
            let mut start = Vec::new();
            if !picture.description.is_empty() {
                start.extend(element(FILE_DESCRIPTION, picture.description.as_bytes()));
            }
            start.extend(element(FILE_NAME, name.as_bytes()));
            start.extend(element(FILE_TYPE, picture.mime.as_bytes()));
            start.extend(uint(FILE_ID, file_id(data.bytes(), index, cancel)?));
            start.extend(header(FILE_DATA, data.bytes().len() as u64));
            let mut whole = Parts::default();
            whole.push(&header(ATTACHED_FILE, (start.len() + data.bytes().len()) as u64));
            whole.push(&start);
            whole.push_shared(&data);
            self.files.push(File {
                picture: Some([name, picture.mime.clone(), picture.description.clone()]),
                data,
                whole,
            });
        }
        Ok(())
    }

    /// Lists for a single track tell how it was coded and stay.
    fn clear(&mut self) {
        self.title = None;
        self.lists.retain(|list| list.is_partial);
        if self.files.iter().any(|file| file.picture.is_some()) {
            self.files.retain(|file| file.picture.is_none());
            self.are_files_changed = true;
        }
    }
}
