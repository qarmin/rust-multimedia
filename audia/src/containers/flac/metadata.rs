use alloc::vec::Vec;

use crate::{
    codecs::flac::StreamInfo,
    error::{Error, Result},
    input::Input,
    problem::{Problem, ProblemKind, Problems},
    samples::Channels,
};

pub(super) const MARKER: [u8; 4] = *b"fLaC";
pub(super) const BLOCK_HEADER_BYTES: usize = 4;
pub(super) const LAST_BLOCK: u8 = 0x80;
pub(super) const STREAM_INFO: u8 = 0;
pub(super) const SEEK_TABLE: u8 = 3;
const VORBIS_COMMENT: u8 = 4;
#[cfg(feature = "cut")]
const CUE_SHEET: u8 = 5;
/// Never a block, because it would look like the start of a frame.
const FORBIDDEN: u8 = 127;
const CHANNEL_MASK_FIELD: &[u8] = b"WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0x";

/// A metadata block in the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Block {
    pub(super) kind: u8,
    /// Offset of the body.
    pub(super) start: u64,
    pub(super) size: u32,
}

impl Block {
    /// Highest kind that has a meaning.
    const LAST_KIND: u8 = 6;

    /// Whether it lists places in the sound that a part of it does not have.
    #[cfg(feature = "cut")]
    pub(crate) const fn is_cue_sheet(self) -> bool {
        self.kind == CUE_SHEET
    }

    pub(super) const fn end(self) -> u64 {
        self.start + self.size as u64
    }
}

/// What the metadata blocks tell about the sound.
#[derive(Debug, Default)]
pub(super) struct Metadata {
    pub(super) stream: Option<StreamInfo>,
    channel_mask: Option<u32>,
    /// Where the frames should start.
    pub(super) end: u64,
    /// End of the description of the stream, behind which the frames are searched when they do not start at [`Self::end`].
    pub(super) search_start: u64,
    pub(super) blocks: Vec<Block>,
}

impl Metadata {
    /// For frames that begin at `offset` without any metadata.
    pub(super) fn none(offset: u64) -> Self {
        Self {
            end: offset,
            search_start: offset,
            ..Self::default()
        }
    }

    /// Walks over the blocks that begin at `offset`, up to the last one or the first that cannot be one.
    pub(super) fn read(input: &mut Input<'_>, offset: u64, problems: &mut Problems) -> Result<Self> {
        let mut found = Self::none(offset);
        loop {
            let header = input.up_to(found.end, BLOCK_HEADER_BYTES)?;
            let &[first, size2, size1, size0] = header else {
                return Ok(found);
            };
            let kind = first & !LAST_BLOCK;
            let start = found.end + BLOCK_HEADER_BYTES as u64;
            let size = u32::from_be_bytes([0, size2, size1, size0]);
            let end = start + u64::from(size);
            if kind == FORBIDDEN || end > input.size() {
                return Ok(found);
            }
            match kind {
                STREAM_INFO if found.stream.is_none() => {
                    match StreamInfo::parse(input.up_to(start, (size as usize).min(StreamInfo::BYTES))?, start) {
                        Ok(info) => {
                            found.stream = Some(info);
                            found.search_start = end;
                        }
                        Err(error) => problems.push(Problem::of_container(&error)),
                    }
                }
                VORBIS_COMMENT => {
                    if let Some(mask) = channel_mask(input.up_to(start, size as usize)?) {
                        found.channel_mask = mask;
                    } else {
                        let error = Error::damaged("the comments are longer than their block", start);
                        problems.push(Problem::new(ProblemKind::Tag, &error));
                    }
                }
                _ => {}
            }
            found.blocks.push(Block { kind, start, size });
            found.end = end;
            if first & LAST_BLOCK != 0 {
                return Ok(found);
            }
        }
    }

    /// The blocks that can be trusted when the frames start at `frames`. When this is not right behind the last block, at least one length is wrong, and it is that of the last block that makes sense.
    #[cfg(feature = "repair")]
    pub(super) fn trusted_blocks(&self, frames: u64) -> &[Block] {
        if self.end == frames {
            return &self.blocks;
        }
        let is_sensible = |block: &Block| block.kind <= Block::LAST_KIND && block.end() <= frames;
        let count = self.blocks.iter().take_while(|block| is_sensible(block)).count();
        self.blocks.get(..count.saturating_sub(1)).unwrap_or_default()
    }

    /// A mask that is given for the wrong number of channels is ignored, and so is 0, which stands for unknown places.
    pub(super) fn channels(&self, default: Channels) -> Channels {
        let given = self.channel_mask.map(|mask| Channels::with_mask(default.count(), mask));
        given.filter(|given| given.speakers().is_some()).unwrap_or(default)
    }
}

/// Looks for the channel mask in a Vorbis comment; the outer `None` is a comment that breaks its own lengths.
fn channel_mask(block: &[u8]) -> Option<Option<u32>> {
    let mut rest = block;
    take_text(&mut rest)?;
    let count = take_length(&mut rest)?;
    let mut mask = None;
    for _ in 0..count {
        let text = take_text(&mut rest)?;
        if let Some((name, value)) = text.split_at_checked(CHANNEL_MASK_FIELD.len())
            && name.eq_ignore_ascii_case(CHANNEL_MASK_FIELD)
        {
            mask = core::str::from_utf8(value)
                .ok()
                .and_then(|value| u32::from_str_radix(value, 16).ok());
        }
    }
    Some(mask)
}

fn take_length(rest: &mut &[u8]) -> Option<u32> {
    let (&bytes, after) = rest.split_first_chunk()?;
    *rest = after;
    Some(u32::from_le_bytes(bytes))
}

fn take_text<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
    let len = take_length(rest)? as usize;
    let (text, after) = rest.split_at_checked(len)?;
    *rest = after;
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comments(texts: &[&str]) -> Vec<u8> {
        let mut block = vec![1, 0, 0, 0, b'x'];
        block.extend((texts.len() as u32).to_le_bytes());
        for text in texts {
            block.extend((text.len() as u32).to_le_bytes());
            block.extend(text.as_bytes());
        }
        block
    }

    #[test]
    fn finds_the_channel_mask_among_comments() {
        let block = comments(&["title=x", "waveformatextensible_channel_mask=0x0033"]);
        assert_eq!(channel_mask(&block), Some(Some(0x33)));
        assert_eq!(channel_mask(&block[..block.len() - 1]), None);
        assert_eq!(channel_mask(&comments(&["title=x"])), Some(None));
        let found = Metadata {
            channel_mask: Some(0x33),
            ..Metadata::default()
        };
        assert_eq!(found.channels(Channels::new(4)), Channels::with_mask(4, 0x33));
        assert_eq!(found.channels(Channels::STEREO), Channels::STEREO);
    }
}
