//! Tags of Matroska: names and texts, each list with what it applies to. Pictures are attached files.

mod chapters;
mod list;

pub(super) use self::list::{Piece, pieces};
use self::{
    chapters::{MAX_CHAPTER_DEPTH, add_chapters_of, render_edition},
    list::{
        ALBUM_NAMES, List, PART_NUMBER, PART_OFFSET, SORT_WITH, Simple, TRACK_LEVEL, TRACK_NAMES, is_of_song,
        number_of, sort_key_of, text_of,
    },
};
use super::{
    Chapter, Field, Picture, TagFormat, TagKey,
    data::{Parts, Shared},
    store::{TagStore, push_field},
};
use crate::{
    containers::matroska::{
        encode::{element, header, uint},
        ids::{
            TRACK,
            tag::{
                ATTACHED_FILE, EDITION, FILE_DATA, FILE_DESCRIPTION, FILE_ID, FILE_NAME, FILE_TYPE, TAG, TARGET_LEVEL,
                TARGETS, TRACK_ID,
            },
        },
    },
    control::Cancel,
    error::Result,
};

const IMAGE: &str = "image/";
const BACK: &str = "back";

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
    /// Number of the track of a file that has nothing but this one.
    only_track: Option<u64>,
    files: Vec<File>,
    chapters: Vec<Chapter>,
    /// `WebM` knows no attached files.
    pub(super) is_webm: bool,
    pub(super) are_files_changed: bool,
    pub(super) are_chapters_changed: bool,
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

    /// Whether the tracks have to be known to understand the tags.
    pub(super) fn names_tracks(&self) -> bool {
        self.lists.iter().any(|list| list.track.is_some())
    }

    pub(super) fn add_tracks(&mut self, body: &Shared, offset: u64, cancel: &Cancel) -> Result<()> {
        let tracks = pieces(body, offset, cancel)?;
        let mut tracks = tracks.iter().filter(|piece| piece.id == TRACK);
        if let (Some(track), None) = (tracks.next(), tracks.next()) {
            let fields = pieces(&track.body, offset, cancel)?;
            self.only_track = fields.iter().find(|field| field.id == TRACK_ID).map(number_of);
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

    /// Those of the first edition that has some; others arrange the same sound anew.
    pub(super) fn add_chapters(&mut self, body: &Shared, offset: u64, cancel: &Cancel) -> Result<()> {
        for edition in pieces(body, offset, cancel)? {
            if edition.id != EDITION || !self.chapters.is_empty() {
                continue;
            }
            add_chapters_of(&edition.body, offset, MAX_CHAPTER_DEPTH, &mut self.chapters, cancel)?;
        }
        self.chapters.sort_by_key(|chapter| chapter.start);
        Ok(())
    }

    fn add_fields_of(&self, list: &List, fields: &mut Vec<Field>, cancel: &Cancel) -> Result<()> {
        let whole_number = list.whole_number();
        for tag in &list.tags {
            cancel.check()?;
            let is = |name: &str| tag.name.eq_ignore_ascii_case(name);
            let text = match whole_number {
                Some(_) if is(PART_OFFSET) => continue,
                Some(number) if is(PART_NUMBER) => Some(number.to_string()),
                _ => tag.text(),
            };
            let key = list.key_of(&tag.name);
            let sort_key = sort_key_of(&key).cloned();
            if let Some(text) = text
                && (key != TagKey::Title || self.title.as_ref() != Some(&text))
            {
                push_field(fields, key, &tag.name, text);
            }
            if let (Some(key), Some(name)) = (sort_key, tag.sort_name()) {
                push_field(fields, key, SORT_WITH, name);
            }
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

    /// Body of the element with one edition of all chapters.
    pub(super) fn render_chapters(&self) -> Parts {
        if self.chapters.is_empty() {
            Parts::default()
        } else {
            render_edition(&self.chapters).into()
        }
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
            self.add_fields_of(list, &mut fields, cancel)?;
        }
        let mut of_track = Vec::new();
        for list in self.lists.iter().filter(|list| list.is_for(self.only_track)) {
            self.add_fields_of(list, &mut of_track, cancel)?;
        }
        of_track.retain(|own| is_of_song(&own.key) && fields.iter().all(|field| field.key != own.key));
        fields.append(&mut of_track);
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

    fn chapters(&self, _cancel: &Cancel) -> Result<Vec<Chapter>> {
        Ok(self.chapters.clone())
    }

    fn remove(&mut self, key: &TagKey, cancel: &Cancel) -> Result<()> {
        if *key == TagKey::Title {
            self.title = None;
        }
        let (only_track, is_of_song) = (self.only_track, is_of_song(key));
        let is_shown = |list: &List| !list.is_partial || is_of_song && list.is_for(only_track);
        for list in self.lists.iter_mut().filter(|list| is_shown(list)) {
            list.remove(key, cancel)?;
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

    fn set_chapters(&mut self, chapters: &[Chapter], _cancel: &Cancel) -> Result<()> {
        self.chapters = chapters.to_vec();
        self.are_chapters_changed = true;
        Ok(())
    }

    /// What lists for a single track tell of how it was coded stays.
    fn clear(&mut self) {
        self.title = None;
        self.lists.retain(|list| list.is_partial);
        for list in self.lists.iter_mut().filter(|list| list.is_for(self.only_track)) {
            let tags = std::mem::take(&mut list.tags).into_iter();
            list.tags = tags.filter(|tag| !is_of_song(&list.key_of(&tag.name))).collect();
        }
        if self.files.iter().any(|file| file.picture.is_some()) {
            self.files.retain(|file| file.picture.is_none());
            self.are_files_changed = true;
        }
    }

    /// Other programs read the total of the movements only under a name of its own.
    fn joins_totals(&self, number: &TagKey) -> bool {
        *number != TagKey::MovementNumber
    }
}
