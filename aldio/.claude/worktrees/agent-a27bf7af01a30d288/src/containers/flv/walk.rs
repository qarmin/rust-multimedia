//! Goes over all tags of a file once and finds the way back behind damage.

use std::ops::Range;

use super::tag::{HEADER_BYTES, Kind, SIZE_BYTES, SOUND_HEADER_BYTES, Sound, TAG_HEADER_BYTES, Tag, is_start};
use crate::{
    control::Stage,
    error::{Error, Result},
    input::Input,
    problem::{Problem, Problems},
};

/// The frame header of MPEG audio follows the format.
const START_BYTES: usize = SOUND_HEADER_BYTES + 4;
const SEARCH_BYTES: usize = 1 << 16;
/// Places in a whole file that look like a tag behind damage but are none, before the search gives up.
const MAX_WRONG_PLACES: usize = 1000;
/// Tags with another codec that have to follow each other to be more than damage.
const SURE_CHANGE: usize = 3;
/// Tags that have to follow each other where a file without its start is recognized.
const SURE_TAGS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    /// A packet of the sound.
    Packet,
    Picture,
    /// The description of AAC.
    Config,
    Other,
}

/// A whole tag of the file.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TagPlace {
    pub(crate) offset: u64,
    pub(super) bytes: u32,
    /// In milliseconds, `None` when it does not fit between those of its neighbours.
    pub(crate) time: Option<i32>,
    pub(crate) role: Role,
}

impl TagPlace {
    /// Behind the last byte of what belongs to the tag, without the size that follows.
    pub(crate) const fn end(self) -> u64 {
        self.offset + TAG_HEADER_BYTES as u64 + self.bytes as u64
    }
}

/// What was found on the way through the file.
#[derive(Default)]
pub(super) struct Walk {
    pub(super) sound: Option<Sound>,
    /// Of AAC.
    pub(super) config: Vec<u8>,
    /// The start of the first packet.
    pub(super) start: Vec<u8>,
    pub(super) tags: Vec<TagPlace>,
    pub(super) problems: Problems,
    wrong_places: usize,
    /// Tags of another codec in a row.
    strangers: usize,
}

impl Walk {
    /// Begins with the first tag.
    pub(super) fn go(input: &mut Input<'_>, start: u64) -> Result<Self> {
        let mut walk = Self::default();
        let end = input.size();
        let mut offset = start;
        // Behind the last tag that is certainly whole.
        let mut sure_end = start;
        while offset < end {
            input.control().report_in(Stage::Opening, offset, end);
            let tag = Tag::parse(input.up_to(offset, TAG_HEADER_BYTES)?);
            if let Some(tag) = tag.filter(|tag| tag.len() <= end - offset) {
                let size = input.up_to(offset + tag.len(), SIZE_BYTES)?;
                let is_whole = size == (tag.len() as u32).to_be_bytes();
                walk.add(input, tag, offset)?;
                offset += tag.len() + SIZE_BYTES as u64;
                if is_whole {
                    sure_end = offset;
                }
                continue;
            }
            // The last tag may have led too far, when its size is wrong or bytes of it are missing.
            let doubtful = walk
                .tags
                .last()
                .map(|last| last.offset)
                .filter(|&last| last >= sure_end);
            let from = doubtful.unwrap_or(offset);
            let next = find_tag(input, from + 1..end, &mut walk.wrong_places)?;
            let error = match (next, tag) {
                (Some(_), _) => Error::damaged("no tag of FLV where one should be", offset),
                (None, Some(_)) => Error::truncated("the file ends in a tag", end),
                (None, None) => Error::truncated("the file ends in something that is no tag of FLV", offset),
            };
            walk.problems.push(Problem::of_container(&error));
            let Some(next) = next else {
                break;
            };
            let saved = whole_tag(input, from, next)?;
            if doubtful.is_some() && (next < offset || saved.is_some()) {
                walk.take_back();
            }
            if let Some(bytes) = saved {
                walk.save(input, from, bytes)?;
            }
            offset = next;
            sure_end = next;
        }
        walk.doubt_times();
        Ok(walk)
    }

    /// Forgets the last tag.
    fn take_back(&mut self) {
        if self.tags.pop().is_some_and(|tag| tag.role == Role::Config) {
            self.config.clear();
        }
    }

    /// Takes a tag whose size is right although its header is damaged.
    fn save(&mut self, input: &mut Input<'_>, offset: u64, bytes: u32) -> Result<()> {
        let header = input.up_to(offset, TAG_HEADER_BYTES + 1)?;
        let is_known = header.last().copied() == self.sound.map(|sound| sound.byte);
        let tag = match Tag::parse(header) {
            Some(tag) => Tag { bytes, ..tag },
            None if is_known => Tag {
                kind: Kind::Sound,
                is_encrypted: false,
                bytes,
                time: 0,
            },
            None => return Ok(()),
        };
        let count = self.tags.len();
        self.add(input, tag, offset)?;
        self.tags.iter_mut().skip(count).for_each(|tag| tag.time = None);
        Ok(())
    }

    fn add(&mut self, input: &mut Input<'_>, tag: Tag, offset: u64) -> Result<()> {
        let mut place = TagPlace {
            offset,
            bytes: tag.bytes,
            time: Some(tag.time),
            role: if tag.kind == Kind::Picture {
                Role::Picture
            } else {
                Role::Other
            },
        };
        if tag.kind == Kind::Sound {
            match self.add_sound(input, tag, offset + TAG_HEADER_BYTES as u64)? {
                Some(role) => place.role = role,
                None => return Ok(()),
            }
        }
        self.tags.push(place);
        Ok(())
    }

    /// `place` is where the sound of the tag begins. `None` when the tag does not belong to it.
    fn add_sound(&mut self, input: &mut Input<'_>, tag: Tag, place: u64) -> Result<Option<Role>> {
        let max_bytes = input.control().limits.max_packet_bytes;
        if tag.bytes as usize > max_bytes {
            return Err(Error::limit("the size of a packet", max_bytes));
        }
        let start = input.up_to(place, (tag.bytes as usize).min(START_BYTES))?;
        let Some((&first, rest)) = start.split_first() else {
            return Ok(Some(Role::Other));
        };
        let sound = Sound::new(first);
        let is_stranger = self.sound.is_some_and(|known| known.format != sound.format);
        if tag.is_encrypted || is_stranger {
            self.strangers += 1;
            if tag.is_encrypted && (self.sound.is_none() || self.strangers >= SURE_CHANGE) {
                return Err(Error::unsupported("encrypted FLV"));
            }
            if self.strangers >= SURE_CHANGE {
                return Err(Error::unsupported("FLV whose codec changes"));
            }
            let error = Error::damaged("a tag of FLV with another codec", place);
            self.problems.push(Problem::of_container(&error));
            return Ok(None);
        }
        self.strangers = 0;
        let header_bytes = sound.header_bytes();
        let Some(bytes) = tag.bytes.checked_sub(header_bytes as u32).filter(|&bytes| bytes > 0) else {
            return Ok(Some(Role::Other));
        };
        self.sound.get_or_insert(sound);
        if sound.format == Sound::AAC && rest.first() == Some(&0) {
            let config = input.exactly(place + header_bytes as u64, bytes as usize, "the description of AAC")?;
            if self.config.is_empty() {
                self.config = config.to_vec();
            } else if self.config != config {
                return Err(Error::unsupported("FLV whose description of AAC changes"));
            }
            return Ok(Some(Role::Config));
        }
        if self.start.is_empty() {
            self.start = start.get(header_bytes..).unwrap_or_default().to_vec();
        }
        Ok(Some(Role::Packet))
    }

    /// A single time that lies behind the next one, or in front of the last one, is wrong. In files that were joined, all times behind the first part are left out like that.
    fn doubt_times(&mut self) {
        let mut last = None;
        let mut packets = self.tags.iter_mut().filter(|tag| tag.role == Role::Packet).peekable();
        while let Some(tag) = packets.next() {
            let Some(time) = tag.time else {
                continue;
            };
            let next = packets.peek().and_then(|next| next.time);
            let is_early = last.is_some_and(|last| time < last);
            let is_late = next.is_some_and(|next| next < time && last.is_none_or(|last| next >= last));
            if is_early || is_late {
                tag.time = None;
            } else {
                last = Some(time);
            }
        }
    }
}

/// The next tag that is followed by its own size and whose header lies in a part of the file.
fn find_tag(input: &mut Input<'_>, part: Range<u64>, wrong_places: &mut usize) -> Result<Option<u64>> {
    let mut offset = part.start;
    loop {
        let len = part.end.saturating_sub(offset).min(SEARCH_BYTES as u64) as usize;
        let data = input.up_to(offset, len)?;
        if data.len() < TAG_HEADER_BYTES {
            return Ok(None);
        }
        let mut places = data.windows(TAG_HEADER_BYTES).enumerate();
        let place = places.find_map(|(place, data)| Some((place as u64, Tag::parse(data)?)));
        let searched = (data.len() - TAG_HEADER_BYTES + 1) as u64;
        let Some((place, tag)) = place else {
            offset += searched;
            continue;
        };
        offset += place;
        if is_whole(input, offset, tag)? {
            return Ok(Some(offset));
        }
        *wrong_places += 1;
        if *wrong_places > MAX_WRONG_PLACES {
            return Ok(None);
        }
        offset += 1;
    }
}

/// The bytes behind the header of a tag that ends in front of `next`, when the size there says so.
fn whole_tag(input: &mut Input<'_>, offset: u64, next: u64) -> Result<Option<u32>> {
    let least = offset + (TAG_HEADER_BYTES + SIZE_BYTES) as u64;
    let Some(bytes) = next.checked_sub(least).and_then(|bytes| u32::try_from(bytes).ok()) else {
        return Ok(None);
    };
    let is_right =
        input.up_to(next - SIZE_BYTES as u64, SIZE_BYTES)? == (bytes + TAG_HEADER_BYTES as u32).to_be_bytes();
    Ok(is_right.then_some(bytes))
}

fn is_whole(input: &mut Input<'_>, offset: u64, tag: Tag) -> Result<bool> {
    Ok(input.up_to(offset + tag.len(), SIZE_BYTES)? == (tag.len() as u32).to_be_bytes())
}

/// The first tag of a file whose header is damaged or missing. A whole file behind something else is none.
pub(in crate::containers) fn find_first_tag(input: &mut Input<'_>, start: u64) -> Result<Option<u64>> {
    const BEFORE: usize = HEADER_BYTES + SIZE_BYTES;
    let mut wrong_places = 0;
    let mut near = start..start + SEARCH_BYTES as u64;
    // The last bytes of a tag that is cut off may look like another one.
    while let Some(first) = find_tag(input, near.clone(), &mut wrong_places)? {
        let header = first.saturating_sub(BEFORE as u64).max(start);
        if is_start(input.up_to(header, HEADER_BYTES)?) {
            return Ok(None);
        }
        let mut next = first;
        let mut count = 0;
        while count < SURE_TAGS && next < input.size() {
            match Tag::parse(input.up_to(next, TAG_HEADER_BYTES)?) {
                Some(tag) if is_whole(input, next, tag)? => next += tag.len() + SIZE_BYTES as u64,
                _ => break,
            }
            count += 1;
        }
        if count == SURE_TAGS || count > 0 && next == input.size() {
            return Ok(Some(first));
        }
        near.start = first + 1;
    }
    Ok(None)
}
