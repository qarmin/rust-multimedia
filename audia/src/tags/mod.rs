//! Tags: ID3v1, ID3v2, APEv2, Vorbis Comment, and those of MP4, RIFF, ASF, CAF, FLV and Matroska. The sound is never touched.
//!
//! ```no_run
//! # fn main() -> audia::Result<()> {
//! use audia::{Control, FileSource, tags::{self, TagEdit, TagKey, TagOptions}};
//!
//! let found = tags::read(FileSource::open("song.mp3")?, &TagOptions::default())?;
//! println!("{:?} by {:?}", found.get(&TagKey::Title), found.get(&TagKey::Artist));
//!
//! let edit = TagEdit::default().set(TagKey::Album, "Another name").remove(TagKey::Comment);
//! tags::write_file("song.mp3", &edit, &Control::default())?;
//! # Ok(())
//! # }
//! ```

mod aiff;
mod ape;
#[cfg(feature = "asf")]
mod asf;
mod broadcast;
#[cfg(feature = "caf")]
mod caf;
mod chapters;
mod cue_sheet;
mod data;
#[cfg(feature = "dsd")]
mod diin;
mod files;
#[cfg(feature = "flv")]
mod flv;
mod free_names;
mod genres;
mod id3_frame;
mod id3_people;
mod id3_text;
mod id3_timed;
mod id3v1;
mod id3v2;
mod info;
mod ixml;
mod keys;
#[cfg(feature = "matroska")]
mod matroska;
mod mp4;
#[cfg(feature = "musepack")]
mod musepack;
mod plan;
mod store;
mod text;
mod vorbis_comment;

use std::{fmt, time::Duration};

pub use self::{
    cue_sheet::{Performer, read_cue_performers, read_cue_sheet, write_cue_sheet},
    keys::TagKey,
    plan::{TagPlan, plan, write_file},
};
use self::{
    files::{Purpose, Tagged},
    store::TagStore,
};
use crate::{control::Control, error::Result, input::Input, problem::Problems, source::Source};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum TagFormat {
    Id3v1,
    Id3v2,
    /// APEv1 and APEv2
    Ape,
    /// In Ogg and FLAC
    VorbisComment,
    /// The list that iTunes writes into MP4
    Mp4,
    /// The list INFO of WAV and AVI, and the summary list of Wave64, which has the same fields
    RiffInfo,
    /// The chunks `bext` and `iXML` of recorders in WAV and Wave64. Only a change of a [`TagKey::Custom`] with the name of one of their fields, such as `ORIGINATOR` or `SCENE`, changes them. New ones are only made with [`TagEdit::adds_recorder_notes`]
    Broadcast,
    /// The chunks of AIFF with texts
    Aiff,
    /// The chunk `DIIN` of DSDIFF, which only has an artist and a title
    Dsdiff,
    /// Descriptions and attributes of WMA
    Asf,
    /// The chunk `info` of the Core Audio Format
    Caf,
    /// The texts in the notes `onMetaData` of FLV
    Flv,
    /// Also pictures, which are attached files there
    Matroska,
    /// The gains in the header of Musepack, which follow the fields `REPLAYGAIN_*` of a change; version 8 only has them when its encoder left a place
    Musepack,
}

impl fmt::Display for TagFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Id3v1 => "ID3v1",
            Self::Id3v2 => "ID3v2",
            Self::Ape => "APE",
            Self::VorbisComment => "Vorbis Comment",
            Self::Mp4 => "MP4",
            Self::RiffInfo => "RIFF INFO",
            Self::Broadcast => "Broadcast Wave",
            Self::Aiff => "AIFF",
            Self::Dsdiff => "DSDIFF",
            Self::Asf => "ASF",
            Self::Caf => "CAF",
            Self::Flv => "FLV",
            Self::Matroska => "Matroska",
            Self::Musepack => "Musepack",
        })
    }
}

/// One value. A field with several values is listed several times.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Field {
    pub key: TagKey,
    /// What the tag itself calls it, such as `TIT2`.
    pub name: String,
    pub value: String,
}

#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Picture {
    /// Its meaning in the numbers of ID3v2, which FLAC uses too: 3 is the front cover, 4 the back.
    pub kind: u8,
    /// For example `image/jpeg`.
    pub mime: String,
    pub description: String,
    pub data: Vec<u8>,
}

impl fmt::Debug for Picture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Picture")
            .field("kind", &self.kind)
            .field("mime", &self.mime)
            .field("description", &self.description)
            .field("bytes", &self.data.len())
            .finish()
    }
}

impl Picture {
    pub const FRONT_COVER: u8 = 3;
    pub const BACK_COVER: u8 = 4;

    /// A front cover; the content tells its type.
    pub fn front(data: Vec<u8>) -> Self {
        let mime = match data.as_slice() {
            [0x89, b'P', b'N', b'G', ..] => "image/png",
            [b'G', b'I', b'F', ..] => "image/gif",
            [b'B', b'M', ..] => "image/bmp",
            [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
            _ => "image/jpeg",
        };
        Self {
            kind: Self::FRONT_COVER,
            mime: mime.to_owned(),
            description: String::new(),
            data,
        }
    }

    /// Usual ending of the name of a file with this picture.
    pub fn extension(&self) -> &str {
        match self.mime.rsplit('/').next() {
            Some("jpeg") | None => "jpg",
            Some(name) => name,
        }
    }
}

/// A part of the sound with a name, such as a piece of a podcast.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Chapter {
    pub start: Duration,
    /// `None` when the tag does not tell.
    pub end: Option<Duration>,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Tag {
    pub format: TagFormat,
    pub fields: Vec<Field>,
    /// Empty unless [`TagOptions::pictures`] is set.
    pub pictures: Vec<Picture>,
    /// In the order of their times.
    pub chapters: Vec<Chapter>,
}

/// All tags of a file, those that hold the most first. Texts of more than 4 MiB are left out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Tags {
    pub list: Vec<Tag>,
    /// Damage, because of which something may be missing.
    pub problems: Problems,
}

impl Tags {
    /// The first value of a field that is not empty, in the first tag that has one.
    pub fn get(&self, key: &TagKey) -> Option<&str> {
        self.values(key).find(|value| !value.trim().is_empty())
    }

    /// The four digits of the year out of the first date that has them, whatever form it is written in.
    pub fn year(&self) -> Option<&str> {
        self.values(&TagKey::Date).find_map(year_of)
    }

    fn values(&self, key: &TagKey) -> impl Iterator<Item = &str> {
        let fields = self.list.iter().flat_map(|tag| &tag.fields);
        fields
            .filter(|field| field.key.is_same(key))
            .map(|field| field.value.as_str())
    }

    /// All values of a field in the first tag that has it.
    pub fn all(&self, key: &TagKey) -> impl Iterator<Item = &str> {
        let of_tag = |tag: &'_ Tag| tag.fields.iter().any(|field| field.key.is_same(key));
        let tag = self.list.iter().find(|tag| of_tag(tag));
        let fields = tag.into_iter().flat_map(|tag| &tag.fields);
        fields
            .filter(|field| field.key.is_same(key))
            .map(|field| field.value.as_str())
    }

    pub fn pictures(&self) -> impl Iterator<Item = &Picture> {
        self.list.iter().flat_map(|tag| &tag.pictures)
    }

    /// The chapters of the first tag that has some, in the order of their times.
    pub fn chapters(&self) -> &[Chapter] {
        let mut lists = self.list.iter().map(|tag| tag.chapters.as_slice());
        lists.find(|chapters| !chapters.is_empty()).unwrap_or_default()
    }
}

fn year_of(date: &str) -> Option<&str> {
    const DIGITS: usize = 4;
    date.split(|letter: char| !letter.is_ascii_digit())
        .find_map(|number| number.get(..DIGITS))
}

#[derive(Debug, Clone, Default)]
pub struct TagOptions {
    pub control: Control,
    /// Pictures can be larger than the sound, so they are only read when asked for.
    pub pictures: bool,
}

/// What to change; everything else stays as it is, understood or not.
#[derive(Debug, Clone, Default)]
pub struct TagEdit {
    /// New values of fields, none to remove one.
    pub fields: Vec<(TagKey, Vec<String>)>,
    /// Replaces all pictures.
    pub pictures: Option<Vec<Picture>>,
    /// Replaces all chapters. ID3v2 from version 2.3 on, Vorbis Comment, MP4, Matroska and WMA can hold them. APE tags get them as a cue sheet with at most 99 songs and times rounded to a 75th of a second, but one next to ID3v2 only when it had such a sheet before. Other tags leave them out. The cue sheet of Vorbis Comment and the block of FLAC are something of their own and stay.
    pub chapters: Option<Vec<Chapter>>,
    /// Removes everything else. Chapters of MP4, Matroska and WMA lie outside of the tags and stay.
    pub is_clear: bool,
    /// Adds the chunk `bext` or `iXML` to a WAV without it when one of the fields belongs there, see [`TagFormat::Broadcast`]. Off unless it is asked for, because `DESCRIPTION` or `NOTE` may be meant for a usual tag.
    pub adds_recorder_notes: bool,
}

impl TagEdit {
    #[must_use]
    pub fn set(self, key: TagKey, value: impl Into<String>) -> Self {
        self.set_all(key, vec![value.into()])
    }

    #[must_use]
    pub fn set_all(mut self, key: TagKey, values: Vec<String>) -> Self {
        self.fields.retain(|(old, _)| !old.is_same(&key));
        self.fields.push((key, values));
        self
    }

    #[must_use]
    pub fn remove(self, key: TagKey) -> Self {
        self.set_all(key, Vec::new())
    }
}

/// Damage of the tags alone; what else is wrong is not told.
#[cfg(feature = "check")]
pub(crate) fn damage_of(source: impl Source, control: &Control) -> Result<Problems> {
    use crate::error::ErrorKind::{Cancelled, Io};
    let mut input = Input::new(Box::new(source), control.clone());
    let mut problems = Problems::default();
    match Tagged::open(&mut input, Purpose::Whole, &mut problems) {
        Err(error) if matches!(error.kind(), Cancelled | Io) => Err(error),
        file => {
            if let Ok(file) = file {
                file.report_harmless_damage(&mut problems);
            }
            Ok(problems)
        }
    }
}

/// Reads all tags of a file. One without any gives an empty list.
pub fn read(source: impl Source, options: &TagOptions) -> Result<Tags> {
    let mut input = Input::new(Box::new(source), options.control.clone());
    let mut problems = Problems::default();
    let file = Tagged::open(&mut input, Purpose::Read, &mut problems)?;
    file.report_harmless_damage(&mut problems);
    let cancel = &options.control.cancel;
    let describe = |store: &dyn TagStore| -> Result<Tag> {
        Ok(Tag {
            format: store.format(),
            fields: store.fields(cancel)?,
            pictures: if options.pictures {
                store.pictures(cancel)?
            } else {
                Vec::new()
            },
            chapters: store.chapters(cancel)?,
        })
    };
    let list = file.stores().into_iter().map(describe);
    #[cfg(feature = "musepack")]
    let list = list.chain(musepack::read(&mut input)?.map(Ok));
    let list = list.collect::<Result<_>>()?;
    Ok(Tags { list, problems })
}
