//! Where the tags of each container are, and how they get there.

#[cfg(feature = "asf")]
mod asf;
mod boxes;
#[cfg(feature = "caf")]
mod caf;
mod chunks;
mod flac;
#[cfg(feature = "matroska")]
mod matroska;
#[cfg(feature = "ogg")]
mod ogg;
mod outer;

use self::{
    boxes::Mp4File,
    chunks::ChunkFile,
    flac::FlacFile,
    outer::{NewTag, OuterTags},
};
use super::{TagEdit, data::Shared, plan::Splice, store::TagStore};
use crate::{
    containers::{ContainerFormat, DETECT_BYTES},
    error::{Error, ErrorKind, Result},
    input::Input,
    problem::Problems,
};

/// Longest tag that is read.
const MAX_TAG_BYTES: u64 = 1 << 28;

/// Tags that belong to the container.
enum Inner {
    /// The container has none of its own.
    None(ContainerFormat),
    Flac(FlacFile),
    Mp4(Mp4File),
    Chunks(ChunkFile),
    #[cfg(feature = "ogg")]
    Ogg(Box<ogg::OggFile>),
    #[cfg(feature = "asf")]
    Asf(Box<asf::AsfFile>),
    #[cfg(feature = "caf")]
    Caf(caf::CafFile),
    #[cfg(feature = "matroska")]
    Matroska(Box<matroska::MatroskaFile>),
}

/// A file with all of its tags.
pub(super) struct Tagged {
    outer: OuterTags,
    inner: Inner,
}

impl Tagged {
    pub(super) fn open(input: &mut Input<'_>, problems: &mut Problems) -> Result<Self> {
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
                | ContainerFormat::Ape
                | ContainerFormat::Musepack
        );
        let outer = OuterTags::read(input, has_ending, problems)?;
        let inner = match format {
            ContainerFormat::Flac => Inner::Flac(FlacFile::open(input, start, problems)?),
            ContainerFormat::Mp4 => Inner::Mp4(Mp4File::open(input, start, problems)?),
            ContainerFormat::Wav | ContainerFormat::Aiff => Inner::Chunks(ChunkFile::open(input, start, problems)?),
            #[cfg(feature = "ogg")]
            ContainerFormat::Ogg => Inner::Ogg(Box::new(ogg::OggFile::open(input, start, problems)?)),
            #[cfg(feature = "asf")]
            ContainerFormat::Asf => Inner::Asf(Box::new(asf::AsfFile::open(input, start, problems)?)),
            #[cfg(feature = "caf")]
            ContainerFormat::Caf => Inner::Caf(caf::CafFile::open(input, start, problems)?),
            #[cfg(feature = "matroska")]
            ContainerFormat::Matroska => {
                Inner::Matroska(Box::new(matroska::MatroskaFile::open(input, start, problems)?))
            }
            _ => Inner::None(format),
        };
        Ok(Self { outer, inner })
    }

    pub(super) fn stores(&self) -> Vec<&dyn TagStore> {
        let mut stores: Vec<&dyn TagStore> = match &self.inner {
            Inner::None(_) => Vec::new(),
            Inner::Flac(file) => file.tag.iter().map(|tag| tag as _).collect(),
            Inner::Mp4(file) => file.items.iter().map(|items| items as _).collect(),
            Inner::Chunks(file) => file.stores(),
            #[cfg(feature = "ogg")]
            Inner::Ogg(file) => vec![&file.tag],
            #[cfg(feature = "asf")]
            Inner::Asf(file) => vec![&file.tag],
            #[cfg(feature = "caf")]
            Inner::Caf(file) => file.tag.iter().map(|tag| tag as _).collect(),
            #[cfg(feature = "matroska")]
            Inner::Matroska(file) => vec![&file.tag],
        };
        stores.extend(self.outer.stores());
        stores
    }

    #[cfg_attr(
        not(any(feature = "asf", feature = "matroska", feature = "ogg")),
        expect(
            clippy::needless_pass_by_ref_mut,
            reason = "only ASF, Matroska and Ogg read more of the file"
        )
    )]
    pub(super) fn edit(self, input: &mut Input<'_>, edit: &TagEdit) -> Result<Vec<Splice>> {
        let cancel = &input.control().cancel.clone();
        let (mut splices, new) = match self.inner {
            Inner::None(
                ContainerFormat::Mpeg | ContainerFormat::Adts | ContainerFormat::Ac3 | ContainerFormat::Eac3,
            ) => (Vec::new(), Some(NewTag::Id3v2)),
            Inner::None(
                ContainerFormat::WavPack | ContainerFormat::Tta | ContainerFormat::Ape | ContainerFormat::Musepack,
            ) => (Vec::new(), Some(NewTag::Ape)),
            Inner::None(format) => return Err(Error::unsupported(format!("writing tags into {format}"))),
            Inner::Flac(file) => (vec![file.edit(edit, cancel)?], None),
            Inner::Mp4(file) => (vec![file.edit(input, edit)?], None),
            Inner::Chunks(file) => (file.edit(edit, cancel)?, None),
            #[cfg(feature = "ogg")]
            Inner::Ogg(file) => (file.edit(input, edit)?, None),
            #[cfg(feature = "asf")]
            Inner::Asf(file) => (vec![file.edit(input, edit)?], None),
            #[cfg(feature = "caf")]
            Inner::Caf(file) => (vec![file.edit(edit, cancel)?], None),
            #[cfg(feature = "matroska")]
            Inner::Matroska(file) => (file.edit(input, edit)?, None),
        };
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
