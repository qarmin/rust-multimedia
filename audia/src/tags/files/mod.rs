//! Where the tags of each container are, and how they get there.

#[cfg(feature = "asf")]
mod asf;
#[cfg(feature = "avi")]
mod avi;
mod boxes;
#[cfg(feature = "caf")]
mod caf;
mod chunks;
#[cfg(feature = "dsd")]
mod dsd;
mod flac;
#[cfg(feature = "flv")]
mod flv;
mod fragments;
#[cfg(feature = "matroska")]
mod matroska;
mod new_text_track;
#[cfg(feature = "ogg")]
mod ogg;
mod outer;
#[cfg(feature = "matroska")]
mod segment;
mod song_track;
mod text_track;
mod user_data;
mod wave64;

use self::{
    boxes::Mp4File,
    chunks::ChunkFile,
    flac::FlacFile,
    outer::{NewTag, OuterTags},
    wave64::Wave64File,
};
use super::{TagEdit, data::Shared, plan::Splice, store::TagStore};
use crate::{
    containers::{ContainerFormat, DETECT_BYTES},
    error::{Error, ErrorKind, Result},
    input::Input,
    problem::{Problem, ProblemKind, Problems},
};

/// Longest tag that is read.
const MAX_TAG_BYTES: u64 = 1 << 28;

/// What a file is opened for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Purpose {
    /// What the tables of the file do not lead to may be missing.
    Read,
    /// Everything has to be found, and damage of the container is an error.
    Whole,
}

/// Tags that belong to the container.
enum Inner {
    /// The container has none of its own.
    None(ContainerFormat),
    Flac(FlacFile),
    Mp4(Mp4File),
    Chunks(ChunkFile),
    Wave64(Wave64File),
    #[cfg(feature = "ogg")]
    Ogg(Box<ogg::OggFile>),
    #[cfg(feature = "asf")]
    Asf(Box<asf::AsfFile>),
    #[cfg(feature = "caf")]
    Caf(caf::CafFile),
    #[cfg(feature = "flv")]
    Flv(flv::FlvFile),
    #[cfg(feature = "avi")]
    Avi(avi::AviFile),
    #[cfg(feature = "dsd")]
    Dsd(dsd::DsdFile),
    #[cfg(feature = "matroska")]
    Matroska(Box<matroska::MatroskaFile>),
}

impl Inner {
    #[cfg_attr(
        not(feature = "matroska"),
        expect(unused_variables, reason = "only Matroska has more than one way")
    )]
    fn open(
        input: &mut Input<'_>,
        format: ContainerFormat,
        start: u64,
        purpose: Purpose,
        problems: &mut Problems,
    ) -> Result<Self> {
        Ok(match format {
            ContainerFormat::Flac => Self::Flac(FlacFile::open(input, start, problems)?),
            ContainerFormat::Mp4 => Self::Mp4(Mp4File::open(input, start, problems)?),
            ContainerFormat::Wav | ContainerFormat::Aiff => Self::Chunks(ChunkFile::open(input, start, problems)?),
            ContainerFormat::Wave64 => Self::Wave64(Wave64File::open(input, start, problems)?),
            #[cfg(feature = "ogg")]
            ContainerFormat::Ogg => Self::Ogg(Box::new(ogg::OggFile::open(input, start, problems)?)),
            #[cfg(feature = "asf")]
            ContainerFormat::Asf => Self::Asf(Box::new(asf::AsfFile::open(input, start, problems)?)),
            #[cfg(feature = "caf")]
            ContainerFormat::Caf => Self::Caf(caf::CafFile::open(input, start, problems)?),
            #[cfg(feature = "flv")]
            ContainerFormat::Flv => Self::Flv(flv::FlvFile::open(input, start)?),
            #[cfg(feature = "avi")]
            ContainerFormat::Avi => Self::Avi(avi::AviFile::open(input, start, problems)?),
            #[cfg(feature = "dsd")]
            ContainerFormat::Dsf => Self::Dsd(dsd::DsdFile::open_dsf(input, start, problems)?),
            #[cfg(feature = "dsd")]
            ContainerFormat::Dsdiff => Self::Dsd(dsd::DsdFile::open_dff(input, start, problems)?),
            #[cfg(feature = "matroska")]
            ContainerFormat::Matroska => {
                Self::Matroska(Box::new(matroska::MatroskaFile::open(input, start, purpose, problems)?))
            }
            _ => Self::None(format),
        })
    }
}

/// A file with all of its tags.
pub(super) struct Tagged {
    outer: OuterTags,
    inner: Inner,
}

impl Tagged {
    pub(super) fn open(input: &mut Input<'_>, purpose: Purpose, problems: &mut Problems) -> Result<Self> {
        let start = OuterTags::start(input)?;
        let format = ContainerFormat::detect(input.up_to(start, DETECT_BYTES)?)
            .ok_or_else(|| Error::new(ErrorKind::UnknownFormat, "the file format was not recognized"))?;
        let has_ending = matches!(
            format,
            ContainerFormat::Mpeg
                | ContainerFormat::Adts
                | ContainerFormat::Ac3
                | ContainerFormat::Eac3
                | ContainerFormat::Flac
                | ContainerFormat::WavPack
                | ContainerFormat::Tta
                | ContainerFormat::Dts
                | ContainerFormat::Ape
                | ContainerFormat::Musepack
        );
        let outer = OuterTags::read(input, has_ending, problems)?;
        let inner = match Inner::open(input, format, start, purpose, problems) {
            Err(error) if purpose == Purpose::Read && error.is_damage() => {
                problems.push(Problem::new(ProblemKind::Tag, &error));
                Inner::None(format)
            }
            inner => inner?,
        };
        Ok(Self { outer, inner })
    }

    /// Damage that does not keep the tags from being changed.
    pub(super) fn report_harmless_damage(&self, problems: &mut Problems) {
        self.outer.report_wrong_sizes(problems);
    }

    pub(super) fn stores(&self) -> Vec<&dyn TagStore> {
        let mut stores: Vec<&dyn TagStore> = match &self.inner {
            Inner::None(_) => Vec::new(),
            Inner::Flac(file) => file.tag.iter().map(|tag| tag as _).collect(),
            Inner::Mp4(file) => file.items.iter().map(|items| items as _).collect(),
            Inner::Chunks(file) => file.stores(),
            Inner::Wave64(file) => file.stores(),
            #[cfg(feature = "ogg")]
            Inner::Ogg(file) => vec![&file.tag],
            #[cfg(feature = "asf")]
            Inner::Asf(file) => vec![&file.tag],
            #[cfg(feature = "caf")]
            Inner::Caf(file) => file.tag.iter().map(|tag| tag as _).collect(),
            #[cfg(feature = "flv")]
            Inner::Flv(file) => file.notes.iter().map(|notes| notes as _).collect(),
            #[cfg(feature = "avi")]
            Inner::Avi(file) => file.list.iter().map(|list| list as _).collect(),
            #[cfg(feature = "dsd")]
            Inner::Dsd(file) => file.stores(),
            #[cfg(feature = "matroska")]
            Inner::Matroska(file) => vec![&file.tag],
        };
        stores.extend(self.outer.stores());
        stores
    }

    pub(super) fn edit(self, input: &mut Input<'_>, edit: &TagEdit) -> Result<Vec<Splice>> {
        let cancel = &input.control().cancel.clone();
        #[cfg(feature = "musepack")]
        let is_musepack = matches!(self.inner, Inner::None(ContainerFormat::Musepack));
        let (mut splices, new) = match self.inner {
            Inner::None(
                ContainerFormat::Mpeg | ContainerFormat::Adts | ContainerFormat::Ac3 | ContainerFormat::Eac3,
            ) => (Vec::new(), Some(NewTag::Id3v2)),
            Inner::None(
                ContainerFormat::WavPack
                | ContainerFormat::Tta
                | ContainerFormat::Dts
                | ContainerFormat::Ape
                | ContainerFormat::Musepack,
            ) => (Vec::new(), Some(NewTag::Ape)),
            Inner::None(format) => return Err(Error::unsupported(format!("writing tags into {format}"))),
            #[cfg(feature = "avi")]
            Inner::Avi(file) => (file.edit(edit, cancel)?, None),
            Inner::Flac(file) => (vec![file.edit(edit, cancel)?], None),
            Inner::Mp4(file) => (file.edit(input, edit)?, None),
            Inner::Chunks(file) => (file.edit(edit, cancel)?, None),
            Inner::Wave64(file) => (file.edit(edit, cancel)?, None),
            #[cfg(feature = "ogg")]
            Inner::Ogg(file) => (file.edit(input, edit)?, None),
            #[cfg(feature = "asf")]
            Inner::Asf(file) => (vec![file.edit(input, edit)?], None),
            #[cfg(feature = "caf")]
            Inner::Caf(file) => (vec![file.edit(edit, cancel)?], None),
            #[cfg(feature = "flv")]
            Inner::Flv(file) => (file.edit(edit, cancel)?, None),
            #[cfg(feature = "dsd")]
            Inner::Dsd(file) => (file.edit(edit, cancel)?, None),
            #[cfg(feature = "matroska")]
            Inner::Matroska(file) => (file.edit(input, edit)?, None),
        };
        #[cfg(feature = "musepack")]
        if is_musepack {
            splices.extend(super::musepack::edit(input, edit)?);
        }
        splices.extend(self.outer.edit(edit, new, input.size(), cancel)?);
        Ok(splices)
    }
}

/// A tag as a whole.
fn read_tag(input: &mut Input<'_>, place: &std::ops::Range<u64>, what: &'static str) -> Result<Shared> {
    let len = place.end.saturating_sub(place.start);
    if len > MAX_TAG_BYTES {
        return Err(Error::limit("the size of a tag", MAX_TAG_BYTES as usize).at_offset(place.start));
    }
    input.take(place.start, len as usize, what).map(Shared::from)
}
