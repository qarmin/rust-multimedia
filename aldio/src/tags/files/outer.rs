//! Tags in front of and behind the sound.

use std::ops::Range;

use super::read_tag;
#[cfg(feature = "mp3")]
use crate::codecs::mpeg::header::FrameHeader;
use crate::{
    containers::{
        foreign_tags,
        leading_tags::{LeadingTag, LeadingTags},
    },
    control::Cancel,
    error::{Error, Result},
    input::Input,
    problem::{Problem, ProblemKind, Problems},
    tags::{
        TagEdit,
        ape::ApeTag,
        data::Parts,
        id3_timed::FrameLength,
        id3v1::{self, Id3v1},
        id3v2::Id3v2,
        plan::Splice,
        store::{TagStore, apply},
    },
};

struct Placed<T> {
    place: Range<u64>,
    tag: T,
}

/// The tag that a file gets when it has none that holds everything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NewTag {
    Id3v2,
    Ape,
}

/// Of the frame of MPEG audio at a place, `None` for all other sound.
#[cfg(feature = "mp3")]
fn frame_length(input: &mut Input<'_>, place: u64) -> Result<Option<FrameLength>> {
    let header = FrameHeader::parse(input.up_to(place, FrameHeader::BYTES)?);
    Ok(header.map(|header| FrameLength {
        samples: header.samples(),
        sample_rate: header.sample_rate(),
    }))
}

#[cfg(not(feature = "mp3"))]
#[expect(clippy::unnecessary_wraps, reason = "as with the decoder")]
const fn frame_length(_input: &mut Input<'_>, _place: u64) -> Result<Option<FrameLength>> {
    Ok(None)
}

#[derive(Default)]
pub(super) struct OuterTags {
    id3v2: Vec<Placed<Id3v2>>,
    ape: Option<Placed<ApeTag>>,
    id3v1: Option<Placed<Id3v1>>,
    /// Places of tags whose header tells a wrong size. Nothing of them is lost, so they can be changed.
    wrong_sizes: Vec<u64>,
}

impl OuterTags {
    pub(super) fn start(input: &mut Input<'_>) -> Result<u64> {
        foreign_tags::skip_leading(input)
    }

    /// Reads all tags in front of the sound and, for some formats, behind it. A broken one is a problem.
    pub(super) fn read(input: &mut Input<'_>, has_ending: bool, problems: &mut Problems) -> Result<Self> {
        let mut found = Self::default();
        let leading = LeadingTags::read(input)?;
        let frame_length = frame_length(input, leading.end)?;
        for LeadingTag {
            place, has_wrong_size, ..
        } in leading.tags
        {
            if has_wrong_size {
                found.wrong_sizes.push(place.start);
            }
            let read = read_tag(input, &place, "an ID3v2 tag")
                .and_then(|data| Id3v2::parse(&data, place.start, problems, &input.control().cancel));
            if let Some(mut tag) = keep(read, problems)? {
                tag.frame_length = frame_length;
                found.id3v2.push(Placed { place, tag });
            }
        }
        if !has_ending {
            return Ok(found);
        }
        let size = input.size();
        let end = if let Some(start) = size.checked_sub(id3v1::BYTES as u64)
            && foreign_tags::is_id3v1(input, start)?
            && let Some(data) = input.up_to(start, id3v1::BYTES)?.first_chunk()
        {
            found.id3v1 = Some(Placed {
                place: start..size,
                tag: Id3v1(*data),
            });
            start
        } else {
            size
        };
        let mut end = end;
        if let Some(tag) = found.read_behind(input, leading.end..end, problems)? {
            end = tag;
        }
        if let Some(bytes) = foreign_tags::ape_bytes_before(input, end)?
            && let Some(start) = end.checked_sub(bytes).filter(|&start| start >= leading.end)
        {
            let place = start..end;
            let read = read_tag(input, &place, "an APE tag")
                .and_then(|data| ApeTag::parse(&data, start, &input.control().cancel));
            if let Some(tag) = keep(read, problems)? {
                found.ape = Some(Placed { place, tag });
            }
            found.read_behind(input, leading.end..start, problems)?;
        }
        Ok(found)
    }

    /// Reads the ID3v2 tag at the end of a part of the file and returns where it starts.
    fn read_behind(&mut self, input: &mut Input<'_>, part: Range<u64>, problems: &mut Problems) -> Result<Option<u64>> {
        let bytes = foreign_tags::id3v2_bytes_before(input, part.end)?;
        let start = bytes.and_then(|bytes| part.end.checked_sub(bytes));
        let Some(start) = start.filter(|&start| start >= part.start) else {
            return Ok(None);
        };
        let place = start..part.end;
        let read = read_tag(input, &place, "an ID3v2 tag")
            .and_then(|data| Id3v2::parse(&data, start, problems, &input.control().cancel));
        if let Some(mut tag) = keep(read, problems)? {
            tag.is_behind = true;
            self.id3v2.push(Placed { place, tag });
        }
        Ok(Some(start))
    }

    pub(super) fn report_wrong_sizes(&self, problems: &mut Problems) {
        for &place in &self.wrong_sizes {
            let error = Error::damaged("the size of an ID3v2 tag is wrong", place);
            problems.push(Problem::new(ProblemKind::Tag, &error));
        }
    }

    pub(super) fn stores(&self) -> impl Iterator<Item = &dyn TagStore> {
        let id3v2 = self.id3v2.iter().map(|placed| &placed.tag as &dyn TagStore);
        let ape = self.ape.iter().map(|placed| &placed.tag as &dyn TagStore);
        let id3v1 = self.id3v1.iter().map(|placed| &placed.tag as &dyn TagStore);
        id3v2.chain(ape).chain(id3v1)
    }

    /// Changes all tags that are there. `new` is for a file that has no other place for them.
    pub(super) fn edit(
        mut self,
        edit: &TagEdit,
        new: Option<NewTag>,
        size: u64,
        cancel: &Cancel,
    ) -> Result<Vec<Splice>> {
        let mut splices = Vec::new();
        if self.id3v2.is_empty() && self.ape.is_none() {
            match new {
                Some(NewTag::Id3v2) => self.id3v2.push(Placed {
                    place: 0..0,
                    tag: Id3v2::default(),
                }),
                Some(NewTag::Ape) => {
                    let end = self.id3v1.as_ref().map_or(size, |placed| placed.place.start);
                    self.ape = Some(Placed {
                        place: end..end,
                        tag: ApeTag::default(),
                    });
                }
                None => {}
            }
        }
        let is_ape_alone = self.id3v2.is_empty();
        for Placed { place, mut tag } in self.id3v2 {
            apply(&mut tag, edit, cancel)?;
            let room = usize::try_from(place.end - place.start).unwrap_or(0);
            let data = tag.render(room)?;
            splices.push(Splice::new(place, data));
        }
        if let Some(Placed { place, mut tag }) = self.ape {
            tag.is_alone = is_ape_alone;
            apply(&mut tag, edit, cancel)?;
            let data = tag.render();
            splices.push(Splice::new(place, data));
        }
        if let Some(Placed { place, mut tag }) = self.id3v1 {
            apply(&mut tag, edit, cancel)?;
            let data = if tag.fields(cancel)?.is_empty() {
                Parts::default()
            } else {
                tag.0.to_vec().into()
            };
            splices.push(Splice::new(place, data));
        }
        Ok(splices)
    }
}

/// Damage of a tag does not stop reading the others.
pub(super) fn keep<T>(read: Result<T>, problems: &mut Problems) -> Result<Option<T>> {
    match read {
        Ok(tag) => Ok(Some(tag)),
        Err(error) if is_of_tag(&error) => {
            problems.push(Problem::new(ProblemKind::Tag, &error));
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn is_of_tag(error: &Error) -> bool {
    use crate::error::ErrorKind::{LimitExceeded, Unsupported};
    error.is_damage() || matches!(error.kind(), Unsupported | LimitExceeded)
}
