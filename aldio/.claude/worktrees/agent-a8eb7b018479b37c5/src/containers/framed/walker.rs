use std::fmt::Debug;

use crate::{containers::foreign_tags, error::Result, input::Input, media::Track};

/// How the frames of a format look.
pub(crate) trait Syntax: Send + Debug {
    type Header: Copy + Debug + Send;

    const HEADER_BYTES: usize;
    /// Enough to tell the length, which may depend on more headers behind the first one.
    const LOOK_BYTES: usize = Self::HEADER_BYTES;
    /// First byte of every header.
    const SYNC: u8;
    /// Longer than any frame.
    const MAX_FRAME_BYTES: usize;

    fn parse(&self, data: &[u8]) -> Option<Self::Header>;

    /// Length of the whole frame.
    fn bytes(&self, header: &Self::Header) -> usize;

    /// Samples of one channel.
    fn samples(&self, header: &Self::Header) -> u32;

    fn sample_rate(&self, header: &Self::Header) -> u32;

    /// Whether both can follow each other without any change of the decoder.
    fn is_same_stream(&self, first: &Self::Header, second: &Self::Header) -> bool;

    /// Codec and format of the sound; its times are set by the demuxer.
    fn track(&self, header: &Self::Header) -> Track;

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
    /// Tags, or zeros at the end.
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

    /// Tells what is at `offset`.
    pub(super) fn step(&mut self, input: &mut Input<'_>, offset: u64) -> Result<Step<S::Header>> {
        let left = self.end.saturating_sub(offset);
        if left == 0 {
            return Ok(Step::End);
        }
        let wanted = (S::MAX_FRAME_BYTES + S::HEADER_BYTES).min(usize::try_from(left).unwrap_or(usize::MAX));
        let data = input.up_to(offset, wanted)?;
        if let Some(header) = self.syntax.parse(data) {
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
        if next.is_some_and(|next| next < end) {
            return self.gap(input, offset);
        }
        if end > self.end {
            // Some encoders do not fill up the last frame, so only the decoder can tell whether something is missing.
            bytes = (self.end - offset) as usize;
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
            let bytes = self.end - offset;
            return Ok(if input.is_zeros(offset..self.end)? {
                Step::Foreign { bytes }
            } else {
                Step::Rest { bytes }
            });
        };
        let bytes = next - offset;
        let usual = self.syntax.bytes(&self.last).max(1) as u64;
        let frames = ((bytes + usual / 2) / usual).max(1);
        Ok(Step::Damage { bytes, frames })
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
        while from < self.end {
            let left = usize::try_from(self.end - from).unwrap_or(usize::MAX);
            let data = input.up_to(from, left.min(SEARCH_BYTES + S::MAX_FRAME_BYTES + S::HEADER_BYTES))?;
            let is_all = data.len() == left;
            let starts = if is_all { data.len() } else { SEARCH_BYTES };
            let mut position = 0;
            while let Some(distance) = memchr::memchr(S::SYNC, data.get(position..starts).unwrap_or_default()) {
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
