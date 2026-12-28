//! Vorbis Comment, in Ogg and in FLAC, and the description of pictures that FLAC has.

use super::{
    Chapter, Field, Picture, TagFormat, TagKey, chapters,
    cue_sheet::{self, Fate},
    data::{MAX_ITEMS, MAX_TEXT, Parts, Shared, retain},
    store::{TagStore, push_field},
    text::{from_base64, from_utf8_or_latin1, to_base64},
};
use crate::{
    bytes::ByteReader,
    control::Cancel,
    error::{Error, Result},
    media::Endian,
};

const PICTURE_NAME: &str = "METADATA_BLOCK_PICTURE";
/// An older form, without a description.
const COVER_NAME: &str = "COVERART";
const VENDOR: &str = concat!("audia ", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Clone)]
pub(super) struct VorbisComment {
    vendor: Shared,
    comments: Vec<Shared>,
    /// Blocks of FLAC for pictures; elsewhere they are comments.
    pub(super) blocks: Option<Vec<Parts>>,
    /// Of a block of FLAC beside this one, for files whose comments tell none.
    pub(super) songs: Vec<Chapter>,
}

impl VorbisComment {
    pub(super) fn new(has_blocks: bool) -> Self {
        Self {
            vendor: VENDOR.as_bytes().to_vec().into(),
            comments: Vec::new(),
            blocks: has_blocks.then(Vec::new),
            songs: Vec::new(),
        }
    }

    /// `data` begins with the length of the vendor.
    pub(super) fn parse(whole: &Shared, offset: u64, has_blocks: bool) -> Result<Self> {
        let mut reader = ByteReader::new(whole.bytes(), offset, Endian::Little, "the list of comments");
        let vendor = whole.part(string(&mut reader)?);
        let count = reader.u32()?;
        let mut comments = Vec::new();
        if count as usize > MAX_ITEMS {
            return Err(Error::limit("the number of comments", MAX_ITEMS).at_offset(offset));
        }
        for _ in 0..count {
            comments.push(whole.part(string(&mut reader)?));
        }
        Ok(Self {
            vendor,
            comments,
            blocks: has_blocks.then(Vec::new),
            songs: Vec::new(),
        })
    }

    pub(super) fn render(&self) -> Parts {
        let mut data = Parts::default();
        let mut string = |text: &Shared| {
            data.push(&(text.bytes().len() as u32).to_le_bytes());
            data.push_shared(text);
        };
        string(&self.vendor);
        data.push(&(self.comments.len() as u32).to_le_bytes());
        for comment in &self.comments {
            data.push(&(comment.bytes().len() as u32).to_le_bytes());
            data.push_shared(comment);
        }
        data
    }

    fn pairs(&self) -> impl Iterator<Item = (String, &[u8])> {
        self.comments.iter().filter_map(|comment| split(comment.bytes()))
    }

    fn retain(&mut self, cancel: &Cancel, is_kept: impl Fn(&str) -> bool) -> Result<()> {
        retain(&mut self.comments, cancel, |comment| {
            Ok(split(comment.bytes()).is_none_or(|(name, _)| is_kept(&name)))
        })
    }

    /// Cue sheets with songs of this file follow its chapters, because some players only look there. All others stay.
    fn update_sheets(&mut self, chapters: &[Chapter], cancel: &Cancel) -> Result<()> {
        let mut comments = Vec::with_capacity(self.comments.len());
        for comment in core::mem::take(&mut self.comments) {
            let sheet = split(comment.bytes())
                .filter(|(name, value)| name.eq_ignore_ascii_case(cue_sheet::FIELD) && value.len() <= MAX_TEXT)
                .map(|(name, value)| (name, from_utf8_or_latin1(value)));
            let Some((name, sheet)) = sheet else {
                comments.push(comment);
                continue;
            };
            match cue_sheet::fate_of(&sheet, chapters, cancel)? {
                Fate::Kept => comments.push(comment),
                Fate::Removed => {}
                Fate::Replaced(new) => comments.push(format!("{name}={new}").into_bytes().into()),
            }
        }
        self.comments = comments;
        Ok(())
    }
}

/// The name of a comment and its value.
fn split(comment: &[u8]) -> Option<(String, &[u8])> {
    let start = comment.get(..MAX_TEXT).unwrap_or(comment);
    let (name, value) = comment.split_at_checked(start.iter().position(|&byte| byte == b'=')?)?;
    Some((from_utf8_or_latin1(name), value.get(1..)?))
}

fn string<'a>(reader: &mut ByteReader<'a>) -> Result<&'a [u8]> {
    let len = reader.u32()?;
    reader.bytes(len as usize)
}

fn is_picture(name: &str) -> bool {
    [PICTURE_NAME, COVER_NAME]
        .iter()
        .any(|picture| name.eq_ignore_ascii_case(picture))
}

impl TagStore for VorbisComment {
    fn format(&self) -> TagFormat {
        TagFormat::VorbisComment
    }

    fn fields(&self, cancel: &Cancel) -> Result<Vec<Field>> {
        let mut fields = Vec::new();
        for (name, value) in self.pairs() {
            cancel.check()?;
            if !is_picture(&name) && value.len() <= MAX_TEXT {
                push_field(&mut fields, TagKey::of_name(&name), &name, from_utf8_or_latin1(value));
            }
        }
        Ok(fields)
    }

    fn pictures(&self, cancel: &Cancel) -> Result<Vec<Picture>> {
        let mut pictures = Vec::new();
        for block in self.blocks.iter().flatten() {
            pictures.extend(parse_picture(block.joined(cancel)?.bytes(), cancel)?);
        }
        for (name, value) in self.pairs().filter(|(name, _)| is_picture(name)) {
            let Some(data) = from_base64(value, cancel)? else {
                continue;
            };
            if name.eq_ignore_ascii_case(COVER_NAME) {
                pictures.push(Picture::front(data));
            } else {
                pictures.extend(parse_picture(&data, cancel)?);
            }
        }
        Ok(pictures)
    }

    fn chapters(&self, cancel: &Cancel) -> Result<Vec<Chapter>> {
        let pairs = || self.pairs().filter(|(_, value)| value.len() <= MAX_TEXT);
        let found = chapters::of_comments(pairs(), cancel)?;
        let sheet = pairs().find(|(name, _)| name.eq_ignore_ascii_case(cue_sheet::FIELD));
        if !found.is_empty() {
            return Ok(found);
        }
        match sheet {
            Some((_, sheet)) => cue_sheet::chapters(&from_utf8_or_latin1(sheet), cancel),
            None => Ok(self.songs.clone()),
        }
    }

    fn remove(&mut self, key: &TagKey, cancel: &Cancel) -> Result<()> {
        self.retain(cancel, |name| !TagKey::of_name(name).is_same(key))
    }

    fn add(&mut self, key: &TagKey, values: &[String]) {
        let name = key.free().map_or_else(|| key.to_string(), |free| free.name.to_owned());
        // The only characters that a name may have.
        if name.is_empty() || !name.bytes().all(|byte| matches!(byte, b' '..=b'}') && byte != b'=') {
            return;
        }
        self.comments
            .extend(values.iter().map(|value| format!("{name}={value}").into_bytes().into()));
    }

    fn set_pictures(&mut self, pictures: &[Picture], cancel: &Cancel) -> Result<()> {
        self.retain(cancel, |name| !is_picture(name))?;
        let mut rendered = Vec::new();
        for picture in pictures {
            rendered.push(render_picture(picture, cancel)?);
        }
        if let Some(blocks) = &mut self.blocks {
            *blocks = rendered.into_iter().map(Parts::from).collect();
            return Ok(());
        }
        for data in rendered {
            let mut comment = format!("{PICTURE_NAME}=").into_bytes();
            to_base64(&data, &mut comment, cancel)?;
            self.comments.push(comment.into());
        }
        Ok(())
    }

    fn set_chapters(&mut self, chapters: &[Chapter], cancel: &Cancel) -> Result<()> {
        self.retain(cancel, |name| !chapters::is_of_chapter(name))?;
        let comments = chapters::to_comments(chapters)?;
        self.update_sheets(chapters, cancel)?;
        self.comments
            .extend(comments.into_iter().map(|comment| comment.into_bytes().into()));
        Ok(())
    }

    fn clear(&mut self) {
        self.comments.clear();
        if let Some(blocks) = &mut self.blocks {
            blocks.clear();
        }
    }

    fn joins_totals(&self, _number: &TagKey) -> bool {
        false
    }
}

/// `None` when it is broken.
fn parse_picture(data: &[u8], cancel: &Cancel) -> Result<Option<Picture>> {
    let Some((mut picture, content)) = split_picture(data) else {
        return Ok(None);
    };
    picture.data = cancel.copy_of(content)?;
    Ok(Some(picture))
}

/// A picture without its data, and these.
fn split_picture(data: &[u8]) -> Option<(Picture, &[u8])> {
    const SIZE_AND_COLORS_BYTES: usize = 16;
    let mut reader = ByteReader::new(data, 0, Endian::Big, "a picture");
    let kind = reader.u32().ok()?;
    let mut text = || {
        let len = reader.u32().ok()?;
        let text = reader.bytes(len as usize).ok()?;
        (text.len() <= MAX_TEXT).then(|| from_utf8_or_latin1(text))
    };
    let (mime, description) = (text()?, text()?);
    reader.bytes(SIZE_AND_COLORS_BYTES).ok()?;
    let len = reader.u32().ok()?;
    let picture = Picture {
        kind: u8::try_from(kind).unwrap_or(0),
        mime,
        description,
        data: Vec::new(),
    };
    Some((picture, reader.bytes(len as usize).ok()?))
}

fn render_picture(picture: &Picture, cancel: &Cancel) -> Result<Vec<u8>> {
    let mut data = u32::from(picture.kind).to_be_bytes().to_vec();
    for text in [&picture.mime, &picture.description] {
        data.extend((text.len() as u32).to_be_bytes());
        data.extend_from_slice(text.as_bytes());
    }
    // The size and the colors are not known, for which the format has zeros.
    data.extend([0; 16]);
    data.extend((picture.data.len() as u32).to_be_bytes());
    data.reserve_exact(picture.data.len());
    cancel.copy(&picture.data, &mut data)?;
    Ok(data)
}
