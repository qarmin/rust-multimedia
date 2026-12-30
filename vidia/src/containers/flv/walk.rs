//! From one tag to the next, over damaged ones.

use std::borrow::Cow;

use super::{
    FlvDemuxer, SIGNATURE,
    mend::{self, Mended, Seen},
    tag::{TAG_HEADER, TAIL, Tag},
};
use crate::{
    error::{Error, Result},
    search::first_place,
};

impl<'a> FlvDemuxer<'a> {
    /// The next tag that lies in the file as a whole. After an error the search goes on where tags follow again.
    pub(super) fn next_tag(&mut self) -> Result<Option<Tag>> {
        if let Some(tag) = self.mended.take() {
            return Ok(Some(self.passed(tag)));
        }
        if let Some(first_tag) = self.next_file(self.position) {
            self.position = first_tag;
            self.clock.start_file();
            self.seen = Seen::default();
        }
        let start = self.position;
        if start >= self.data.len() || Tag::is_foreign_end(self.data, start) {
            return Ok(None);
        }
        let Some(tag) = Tag::parse(self.data, start).filter(|&tag| self.leads_on(tag)) else {
            return Err(self.skip_damage(start));
        };
        if let Some(mended) = mend::inside(self.data, tag, &self.seen) {
            return Err(self.announce(mended));
        }
        let was_confirmed = std::mem::replace(&mut self.is_confirmed, tag.is_confirmed(self.data));
        if was_confirmed && !self.is_confirmed && self.is_only_tail_wrong(tag) {
            return Err(self.announce(Mended {
                tag,
                what: "size behind an FLV tag",
            }));
        }
        Ok(Some(self.passed(tag)))
    }

    /// Goes on behind the tag.
    fn passed(&mut self, tag: Tag) -> Tag {
        self.position = tag.end() + TAIL;
        self.seen.add(self.data, tag);
        Tag {
            time: self.clock.time(tag.time),
            ..tag
        }
    }

    /// The error of a tag that comes next.
    fn announce(&mut self, mended: Mended) -> Error {
        self.mended = Some(mended.tag);
        Error::Malformed {
            what: mended.what,
            offset: mended.tag.start as u64,
        }
    }

    /// Some programs leave the size behind the tag empty, so it only counts when nothing sensible follows.
    fn leads_on(&self, tag: Tag) -> bool {
        let next = tag.end() + TAIL;
        tag.end() <= self.data.len()
            && (tag.is_confirmed(self.data)
                || next >= self.data.len()
                || Tag::parse(self.data, next).is_some()
                || Tag::is_foreign_end(self.data, next)
                || self.next_file(next).is_some())
    }

    /// The sizes in front of this one and behind it are right.
    fn is_only_tail_wrong(&self, tag: Tag) -> bool {
        let next = Tag::parse(self.data, tag.end() + TAIL);
        next.is_some_and(|next| next.is_confirmed(self.data))
    }

    /// Goes to the next place where a tag can be read, which is this one when the rest of the file tells what is wrong with it.
    fn skip_damage(&mut self, start: usize) -> Error {
        let offset = start as u64;
        let is_cut = Tag::parse(self.data, start)
            .map_or(self.data.len() - start < TAG_HEADER, |tag| tag.end() > self.data.len());
        let next = self.find_tag(start + 1);
        if let Some(mended) = next.and_then(|next| mend::before(self.data, start, next, &self.seen)) {
            return self.announce(mended);
        }
        self.position = next.unwrap_or(self.data.len());
        self.is_confirmed = false;
        if is_cut && next.is_none() {
            Error::Truncated {
                what: "FLV tag",
                offset,
            }
        } else {
            Error::Malformed {
                what: "FLV tag",
                offset,
            }
        }
    }

    /// What is in a tag, with its header as it should be.
    pub(super) fn body(&self, tag: Tag) -> Cow<'a, [u8]> {
        mend::with_mark(tag, self.data.get(tag.body()..tag.end()).unwrap_or_default())
    }

    pub(super) fn forget_tags(&mut self) {
        self.seen = Seen::default();
        self.is_confirmed = false;
        self.mended = None;
    }

    /// The first tag behind the header of another file at this place. The format does not know such joined files, but
    /// players go on.
    fn next_file(&self, start: usize) -> Option<usize> {
        let header = self.data.get(start..)?.strip_prefix(SIGNATURE)?;
        let size = header
            .get(1..)?
            .first_chunk()
            .map(|&size| u32::from_be_bytes(size) as usize)?;
        let first_tag = start.checked_add(size)?.checked_add(TAIL)?;
        Tag::parse(self.data, first_tag).map(|_| first_tag)
    }

    fn find_tag(&self, from: usize) -> Option<usize> {
        let is_tag = |start| Tag::parse(self.data, start).is_some_and(|tag| tag.is_confirmed(self.data));
        first_place(from..self.data.len(), &self.cancel, is_tag)
    }
}
