use core::fmt::Debug;

use super::start::mend;
use crate::{containers::foreign_tags, error::Result, input::Input, media::Track};

/// How the frames of a format look.
pub(crate) trait Syntax: Send + Debug {
    type Header: Copy + Debug + Send;

    const HEADER_BYTES: usize;
    /// Enough to tell the length, which may depend on more headers behind the first one.
    const LOOK_BYTES: usize = Self::HEADER_BYTES;
    /// First byte of every header.
    const SYNC: u8;
    /// Where it stands in the frame, for formats whose headers begin with their length.
    const SYNC_PLACE: usize = 0;
    /// Longer than any frame.
    const MAX_FRAME_BYTES: usize;
    /// What is read to look at a frame and the header behind it. More is read when that does not hold a longer one.
    const USUAL_BYTES: usize = Self::MAX_FRAME_BYTES + Self::HEADER_BYTES;
    /// The library has no decoder that would notice a last frame that is cut off.
    const IS_NEVER_DECODED: bool = false;

    /// First byte of every header of this file, when a format has several of them.
    fn sync(&self) -> u8 {
        Self::SYNC
    }

    fn parse(&self, data: &[u8]) -> Option<Self::Header>;

    /// Whether one wrong byte in the header could be why there is no frame. All values of all its bytes are tried, which costs much where a whole header is long to read.
    fn may_have_wrong_byte(&self, _data: &[u8]) -> bool {
        true
    }

    /// Length of the whole frame.
    fn bytes(&self, header: &Self::Header) -> usize;

    /// Samples of one channel.
    fn samples(&self, header: &Self::Header) -> u32;

    fn sample_rate(&self, header: &Self::Header) -> u32;

    /// Whether both can follow each other without any change of the decoder.
    fn is_same_stream(&self, first: &Self::Header, second: &Self::Header) -> bool;

    /// Codec and format of the sound; its times are set by the demuxer.
    fn track(&self, header: &Self::Header) -> Track;

    /// Frames that are missing between two good ones, when their headers tell more than `guess`, which comes from the number of bytes.
    fn missing(&self, _before: &Self::Header, _after: &Self::Header, guess: u64) -> u64 {
        guess
    }

    /// Corrects the description of another stream by what its first frame tells behind the header. `_before` is the first stream of the file.
    fn correct(&self, _track: &mut Track, _frame: &[u8], _before: &Track) {}
}

/// Frames that have to follow each other before a change of the stream is believed.
const FRAMES_OF_OTHER_STREAM: usize = 4;
const SEARCH_BYTES: usize = 1 << 14;

#[derive(Debug, Clone, Copy)]
pub(in crate::containers) struct Frame<H> {
    pub(in crate::containers) header: H,
    pub(in crate::containers) bytes: usize,
    /// The frame starts sound of another rate or kind.
    pub(in crate::containers) is_other_stream: bool,
}

/// What is at a place of the file.
#[derive(Debug, Clone, Copy)]
pub(in crate::containers) enum Step<H> {
    Frame(Frame<H>),
    /// Tags, zeros at the end, or the start of a frame there when the file may end anywhere.
    Foreign {
        bytes: u64,
    },
    /// No frame, in place of about so many of them.
    Damage {
        bytes: u64,
        frames: u64,
    },
    /// No frame up to the end of the file.
    Rest {
        bytes: u64,
    },
    End,
}

/// Finds frame after frame, and the next one behind damage.
#[derive(Debug)]
pub(in crate::containers) struct Walker<S: Syntax> {
    syntax: S,
    /// Header of the last frame.
    last: S::Header,
    end: u64,
    /// The last search: where it began and what it found. Without it, a file full of lonely headers would be searched to its end for each of them.
    search: Option<(u64, Option<u64>)>,
}

impl<S: Syntax> Walker<S> {
    /// `end` is where the frames end, in front of the tags.
    pub(in crate::containers) const fn new(syntax: S, first: S::Header, end: u64) -> Self {
        Self {
            syntax,
            last: first,
            end,
            search: None,
        }
    }

    pub(in crate::containers) const fn syntax(&self) -> &S {
        &self.syntax
    }

    pub(in crate::containers) const fn end(&self) -> u64 {
        self.end
    }

    pub(super) const fn last(&self) -> S::Header {
        self.last
    }

    /// Goes on at another place, where the stream is that of `header`.
    pub(super) fn restart(&mut self, header: S::Header) {
        self.last = header;
        self.search = None;
    }

    fn learn_end(&mut self, input: &Input<'_>) {
        self.end = self.end.min(input.size());
    }

    /// Tells what is at `offset`.
    pub(super) fn step(&mut self, input: &mut Input<'_>, offset: u64) -> Result<Step<S::Header>> {
        if self.end == u64::MAX {
            // Nothing but reading tells where a stream ends.
            input.up_to(offset, S::MAX_FRAME_BYTES + S::HEADER_BYTES)?;
            self.learn_end(input);
        }
        let left = self.end.saturating_sub(offset);
        if left == 0 {
            return Ok(Step::End);
        }
        let up_to_end = |bytes: usize| bytes.min(usize::try_from(left).unwrap_or(usize::MAX));
        let most = up_to_end(S::MAX_FRAME_BYTES + S::HEADER_BYTES);
        let mut data = input.up_to(offset, up_to_end(S::USUAL_BYTES))?;
        let mut parsed = self.syntax.parse(data);
        let is_longer = |header: &S::Header| self.syntax.bytes(header) + S::HEADER_BYTES > data.len();
        if data.len() < most && parsed.as_ref().is_some_and(is_longer) {
            data = input.up_to(offset, most)?;
            parsed = self.syntax.parse(data);
        }
        if let Some(header) = parsed {
            let bytes = self.syntax.bytes(&header);
            let is_other_stream = !self.syntax.is_same_stream(&self.last, &header);
            let is_followed = self.is_followed(data, &header, bytes, bytes as u64 == left);
            let is_frame = if is_other_stream {
                is_followed && self.count_frames(input, offset, &header)? >= FRAMES_OF_OTHER_STREAM
            } else {
                is_followed
            };
            if is_frame {
                if is_other_stream {
                    self.search = None;
                }
                self.last = header;
                return Ok(Step::Frame(Frame {
                    header,
                    bytes,
                    is_other_stream,
                }));
            }
            if !is_other_stream {
                return self.step_in_doubt(input, offset, header, bytes);
            }
        }
        if let Some(bytes) = foreign_tags::length_at(input, offset)? {
            return Ok(Step::Foreign { bytes: bytes.min(left) });
        }
        self.gap(input, offset)
    }

    /// A header that no other one follows: the frame may be the last one, stand in front of damage or tags, or its header is damaged itself.
    fn step_in_doubt(
        &mut self,
        input: &mut Input<'_>,
        offset: u64,
        header: S::Header,
        mut bytes: usize,
    ) -> Result<Step<S::Header>> {
        let end = offset + bytes as u64;
        let next = self.find_next(input, offset + 1)?;
        self.learn_end(input);
        if let Some(next) = next.filter(|&next| next < end) {
            return Ok(Step::Damage {
                bytes: next - offset,
                frames: 1,
            });
        }
        if end > self.end && input.ends_anywhere {
            let bytes = self.end.saturating_sub(offset);
            return Ok(Step::Foreign { bytes });
        }
        if end > self.end {
            // Some encoders do not fill up the last frame, so only the decoder can tell whether something is missing.
            bytes = self.end.saturating_sub(offset) as usize;
        }
        self.last = header;
        Ok(Step::Frame(Frame {
            header,
            bytes,
            is_other_stream: false,
        }))
    }

    fn gap(&mut self, input: &mut Input<'_>, offset: u64) -> Result<Step<S::Header>> {
        let Some(next) = self.find_next(input, offset + 1)? else {
            self.learn_end(input);
            let bytes = self.end.saturating_sub(offset);
            // Too short for a header, or a part of a frame that others belong to.
            let is_part = input.ends_anywhere && bytes < self.syntax.bytes(&self.last) as u64;
            return Ok(if is_part || input.is_zeros(offset..self.end)? {
                Step::Foreign { bytes }
            } else {
                Step::Rest { bytes }
            });
        };
        let bytes = next - offset;
        let frames = if self.is_frame_with_wrong_header(input, offset, bytes)? {
            1
        } else {
            let usual = self.usual_bytes(input, next)?;
            let guess = ((bytes + usual / 2) / usual).max(1);
            let after = self.syntax.parse(input.up_to(next, S::LOOK_BYTES)?);
            after.map_or(guess, |after| self.syntax.missing(&self.last, &after, guess))
        };
        Ok(Step::Damage { bytes, frames })
    }

    fn is_frame_with_wrong_header(&self, input: &mut Input<'_>, offset: u64, bytes: u64) -> Result<bool> {
        if bytes > S::MAX_FRAME_BYTES as u64 {
            return Ok(false);
        }
        let bytes = bytes as usize;
        let data = input.up_to(offset, bytes)?;
        Ok(mend(&self.syntax, &self.last, data, bytes, &[]).is_some())
    }

    /// Mean length of the frames around damage: the last one in front of it and some from `next` on. It only depends on the place, so that times are the same after a seek.
    fn usual_bytes(&self, input: &mut Input<'_>, next: u64) -> Result<u64> {
        const FRAMES_BEHIND: u64 = 2;
        let mut sum = self.syntax.bytes(&self.last) as u64;
        let (mut count, mut offset) = (1, next);
        while count <= FRAMES_BEHIND {
            let header = self.syntax.parse(input.up_to(offset, S::LOOK_BYTES)?);
            let Some(header) = header.filter(|header| self.syntax.is_same_stream(&self.last, header)) else {
                break;
            };
            let bytes = self.syntax.bytes(&header) as u64;
            sum += bytes;
            offset += bytes;
            count += 1;
        }
        Ok((sum / count).max(1))
    }

    /// Whether another frame of the stream comes behind the one at the start of `data`, or the end of the file.
    fn is_followed(&self, data: &[u8], header: &S::Header, bytes: usize, is_last: bool) -> bool {
        let next = data.get(bytes..).and_then(|data| self.syntax.parse(data));
        is_last || next.is_some_and(|next| self.syntax.is_same_stream(header, &next))
    }

    fn find_next(&mut self, input: &mut Input<'_>, from: u64) -> Result<Option<u64>> {
        if let Some((start, found)) = self.search
            && from >= start
            && found.is_none_or(|found| from <= found)
        {
            return Ok(found);
        }
        let found = self.find(input, from)?;
        self.search = Some((from, found));
        Ok(found)
    }

    /// Looks for the next frame that is followed by another one or by the end.
    pub(in crate::containers) fn find(&self, input: &mut Input<'_>, mut from: u64) -> Result<Option<u64>> {
        let step = SEARCH_BYTES.max(S::MAX_FRAME_BYTES);
        while from < self.end.min(input.size()) {
            let left = usize::try_from(self.end - from).unwrap_or(usize::MAX);
            let wanted = left.min(step + S::MAX_FRAME_BYTES + S::HEADER_BYTES);
            let data = input.up_to(from, wanted)?;
            // Fewer bytes than wanted come at the end of a stream that did not tell its length.
            let is_all = data.len() == left || data.len() < wanted;
            let starts = if is_all { data.len() } else { step };
            let mut position = 0;
            let ends = (starts + S::SYNC_PLACE).min(data.len());
            while let Some(distance) = memchr::memchr(
                self.syntax.sync(),
                data.get(position + S::SYNC_PLACE..ends).unwrap_or_default(),
            ) {
                position += distance;
                let rest = data.get(position..).unwrap_or_default();
                if let Some(header) = self
                    .syntax
                    .parse(rest)
                    .filter(|header| self.syntax.is_same_stream(&self.last, header))
                {
                    let bytes = self.syntax.bytes(&header);
                    if self.is_followed(rest, &header, bytes, is_all && bytes == rest.len()) {
                        return Ok(Some(from + position as u64));
                    }
                }
                position += 1;
            }
            from += starts as u64;
        }
        Ok(None)
    }

    /// Counts frames of one stream that follow each other, up to `FRAMES_OF_OTHER_STREAM`. A frame at the end of the file counts for all that could follow it.
    fn count_frames(&self, input: &mut Input<'_>, mut offset: u64, first: &S::Header) -> Result<usize> {
        for count in 0..FRAMES_OF_OTHER_STREAM {
            if offset == self.end {
                return Ok(FRAMES_OF_OTHER_STREAM);
            }
            let header = self.syntax.parse(input.up_to(offset, S::LOOK_BYTES)?);
            let Some(header) = header.filter(|header| self.syntax.is_same_stream(first, header)) else {
                return Ok(count);
            };
            offset += self.syntax.bytes(&header) as u64;
            if offset > self.end {
                return Ok(count);
            }
        }
        Ok(FRAMES_OF_OTHER_STREAM)
    }
}
