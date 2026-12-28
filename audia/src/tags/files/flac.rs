//! Metadata blocks of FLAC.

use std::ops::Range;

use super::{super::plan::Splice, outer::keep, read_tag};
use crate::{
    control::Cancel,
    error::{Error, Result},
    input::Input,
    problem::Problems,
    tags::{TagEdit, cue_sheet, data::Parts, store::apply, vorbis_comment::VorbisComment},
};

const MARKER_BYTES: u64 = 4;
const HEADER_BYTES: usize = 4;
const IS_LAST: u8 = 0x80;
const STREAM_INFO: u8 = 0;
const PADDING: u8 = 1;
const COMMENTS: u8 = 4;
const CUE_SHEET: u8 = 5;
const PICTURE: u8 = 6;
const MAX_BLOCK: usize = (1 << 24) - 1;
/// Room for later changes in a file that is written anew.
const NEW_PADDING: usize = 4096;

struct Block {
    kind: u8,
    body: Parts,
}

pub(super) struct FlacFile {
    /// From the first block to the first frame.
    place: Range<u64>,
    /// All but padding and what `tag` holds.
    others: Vec<Block>,
    pub(super) tag: Option<VorbisComment>,
}

impl FlacFile {
    pub(super) fn open(input: &mut Input<'_>, start: u64, problems: &mut Problems) -> Result<Self> {
        if input.up_to(start, MARKER_BYTES as usize)? != b"fLaC" {
            return Err(Error::unsupported("tags of a FLAC stream without its start"));
        }
        let first = start + MARKER_BYTES;
        let mut offset = first;
        let mut tag = None;
        let mut pictures = Vec::new();
        let mut others = Vec::new();
        let mut sample_rate = 0;
        let mut songs = Vec::new();
        loop {
            let header = input.exactly(offset, HEADER_BYTES, "the metadata of FLAC")?;
            let &[kind, s2, s1, s0] = header else {
                return Err(Error::damaged("the metadata of FLAC is broken", offset));
            };
            let body = offset + HEADER_BYTES as u64;
            let end = body + u64::from(u32::from_be_bytes([0, s2, s1, s0]));
            offset = end;
            let is_last = kind & IS_LAST != 0;
            match kind & !IS_LAST {
                PADDING => {}
                kind => {
                    let data = read_tag(input, &(body..end), "the metadata of FLAC")?;
                    if kind == STREAM_INFO {
                        sample_rate = sample_rate_of(data.bytes()).unwrap_or(0);
                    } else if kind == CUE_SHEET && sample_rate > 0 {
                        songs = cue_sheet::of_block(data.bytes(), sample_rate);
                    }
                    match kind {
                        COMMENTS if tag.is_none() => tag = keep(VorbisComment::parse(&data, body, true), problems)?,
                        PICTURE => pictures.push(data.into()),
                        _ => others.push(Block {
                            kind,
                            body: data.into(),
                        }),
                    }
                }
            }
            if is_last {
                break;
            }
        }
        if !pictures.is_empty() {
            tag.get_or_insert_with(|| VorbisComment::new(true)).blocks = Some(pictures);
        }
        if !songs.is_empty() {
            tag.get_or_insert_with(|| VorbisComment::new(true)).songs = songs;
        }
        Ok(Self {
            place: first..offset,
            others,
            tag,
        })
    }

    pub(super) fn edit(mut self, edit: &TagEdit, cancel: &Cancel) -> Result<Splice> {
        let mut tag = self.tag.unwrap_or_else(|| VorbisComment::new(true));
        apply(&mut tag, edit, cancel)?;
        if edit.chapters.as_ref().is_some_and(Vec::is_empty) {
            // Its songs would be read as chapters again.
            self.others.retain(|block| block.kind != CUE_SHEET);
        }
        // Behind the description of the stream, and in front of further comments, which no program reads.
        let comments = Block {
            kind: COMMENTS,
            body: tag.render(),
        };
        self.others.insert(self.others.len().min(1), comments);
        let pictures = tag.blocks.unwrap_or_default().into_iter();
        self.others.extend(pictures.map(|body| Block { kind: PICTURE, body }));
        // The size of a block has 24 bits.
        self.others.retain(|block| block.body.len() <= MAX_BLOCK);

        let used = self.others.iter().map(|block| HEADER_BYTES + block.body.len()).sum();
        let room = usize::try_from(self.place.end - self.place.start).unwrap_or(0);
        let left = room.checked_sub(used).filter(|&left| left == 0 || left >= HEADER_BYTES);
        let mut data = Parts::default();
        let count = self.others.len();
        for (Block { kind, body }, number) in self.others.iter().zip(1..) {
            let last = if left == Some(0) && number == count { IS_LAST } else { 0 };
            push_header(&mut data, kind | last, body.len());
            data.append(body);
        }
        if left != Some(0) {
            let mut padding = left.map_or(NEW_PADDING, |left| left - HEADER_BYTES);
            loop {
                let len = padding.min(MAX_BLOCK);
                padding -= len;
                // A rest that is too short for a header stays in this block.
                let next = padding.checked_sub(HEADER_BYTES);
                push_header(&mut data, if next.is_none() { PADDING | IS_LAST } else { PADDING }, len);
                data.push_zeros(len);
                let Some(next) = next else {
                    // Only possible with 16 MiB of padding, whose last bytes are given up.
                    break;
                };
                padding = next;
            }
        }
        Ok(Splice::new(self.place, data))
    }
}

/// The first 20 bits behind the sizes of blocks and frames.
fn sample_rate_of(info: &[u8]) -> Option<u32> {
    const PLACE: usize = 10;
    let &[r2, r1, r0] = info.get(PLACE..)?.first_chunk()?;
    Some(u32::from_be_bytes([0, r2, r1, r0]) >> 4)
}

fn push_header(data: &mut Parts, kind: u8, len: usize) {
    let [_, sizes @ ..] = (len as u32).to_be_bytes();
    data.push(&[kind]);
    data.push(&sizes);
}
