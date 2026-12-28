//! Writes frames that exist already into a new file with a description that fits them.

use alloc::vec::Vec;

use super::metadata::{BLOCK_HEADER_BYTES, Block, LAST_BLOCK, MARKER, SEEK_TABLE, STREAM_INFO};
use crate::{
    codecs::flac::{StreamFormat, StreamInfo},
    error::Result,
    input::Input,
    output::Output,
};

const SEEK_POINT_BYTES: usize = 18;
/// Marks a point of the seek table that is not used.
const NO_SAMPLE: u64 = u64::MAX;
/// Place of the sizes of the shortest and longest frame inside of the description of the stream.
const FRAME_SIZES: usize = 4;
const MAX_FRAME_BYTES: u32 = (1 << 24) - 1;

pub(crate) struct FlacWriter<'w> {
    out: Output<'w>,
    /// Offset of the marker.
    start: u64,
    seek_table: Option<SeekTable>,
    frames_start: u64,
    samples: u64,
    last_block: Option<u16>,
    /// Of all frames but the last one, as RFC 9639 demands for the shortest block.
    min_block: u16,
    max_block: u16,
    min_frame: u32,
    max_frame: u32,
}

struct SeekTable {
    offset: u64,
    /// Samples to which the old table led, in order.
    targets: Vec<u64>,
    points: Vec<u8>,
    found: usize,
}

impl<'w> FlacWriter<'w> {
    /// Writes the metadata: a description of the stream, then the other `blocks` of the file `from`. Its seek table gets new places for the same times.
    pub(crate) fn new(mut out: Output<'w>, from: &mut Input<'_>, blocks: &[Block]) -> Result<Self> {
        let start = out.position()?;
        let others: Vec<_> = blocks.iter().filter(|block| block.kind != STREAM_INFO).collect();
        out.write(&MARKER)?;
        write_block_header(&mut out, STREAM_INFO, StreamInfo::BYTES as u32, others.is_empty())?;
        out.write(&[0; StreamInfo::BYTES])?;
        let mut seek_table = None;
        for (index, block) in others.iter().enumerate() {
            write_block_header(&mut out, block.kind, block.size, index + 1 == others.len())?;
            if block.kind == SEEK_TABLE && seek_table.is_none() {
                seek_table = Some(SeekTable {
                    offset: out.position()?,
                    targets: seek_targets(from.exactly(block.start, block.size as usize, "the seek table")?),
                    points: Vec::new(),
                    found: 0,
                });
            }
            out.copy(from, block.start..block.end())?;
        }
        Ok(Self {
            start,
            seek_table,
            frames_start: out.position()?,
            out,
            samples: 0,
            last_block: None,
            min_block: u16::MAX,
            max_block: 0,
            min_frame: MAX_FRAME_BYTES,
            max_frame: 0,
        })
    }

    /// Samples written so far, which is the number of the first sample of the next frame.
    pub(crate) const fn samples(&self) -> u64 {
        self.samples
    }

    /// Appends a frame, whose number has to be right.
    pub(crate) fn write_frame(&mut self, frame: &[u8], block: u16) -> Result<()> {
        if let Some(table) = &mut self.seek_table {
            table.arrive(self.samples, block, self.out.position()? - self.frames_start);
        }
        self.out.write(frame)?;
        self.samples += u64::from(block);
        if let Some(last) = self.last_block.replace(block) {
            self.min_block = self.min_block.min(last);
        }
        self.max_block = self.max_block.max(block);
        let bytes = u32::try_from(frame.len()).unwrap_or(MAX_FRAME_BYTES);
        self.min_frame = self.min_frame.min(bytes);
        self.max_frame = self.max_frame.max(bytes);
        Ok(())
    }

    /// Completes the description of the stream and returns the output, which stands behind the last frame.
    pub(crate) fn finish(mut self, format: StreamFormat, md5: Option<[u8; 16]>) -> Result<Output<'w>> {
        /// The format knows no shorter ones but at the end.
        const LEAST_BLOCK: u16 = 16;
        let max_block = self.max_block.max(LEAST_BLOCK);
        let info = StreamInfo {
            // A single frame is the last one and tells the length of the blocks as well.
            min_block: self.min_block.min(max_block),
            max_block,
            format,
            samples: Some(self.samples).filter(|&samples| samples <= StreamInfo::MAX_SAMPLES),
            md5,
        };
        let mut info = info.to_bytes();
        let sizes = [self.min_frame.min(self.max_frame), self.max_frame];
        let sizes = sizes.iter().flat_map(|size| size.to_be_bytes().into_iter().skip(1));
        info.iter_mut()
            .skip(FRAME_SIZES)
            .zip(sizes)
            .for_each(|(to, from)| *to = from);
        let info_offset = self.start + (MARKER.len() + BLOCK_HEADER_BYTES) as u64;
        self.out.overwrite(info_offset, &info)?;
        if let Some(table) = self.seek_table {
            self.out.overwrite(table.offset, &table.into_bytes())?;
        }
        Ok(self.out)
    }
}

fn write_block_header(out: &mut Output<'_>, kind: u8, size: u32, is_last: bool) -> Result<()> {
    let [_, size2, size1, size0] = size.to_be_bytes();
    let last = if is_last { LAST_BLOCK } else { 0 };
    out.write(&[kind | last, size2, size1, size0])
}

fn seek_targets(table: &[u8]) -> Vec<u64> {
    let points = table.as_chunks::<SEEK_POINT_BYTES>().0.iter();
    let mut targets: Vec<_> = points
        .filter_map(|point| Some(u64::from_be_bytes(*point.first_chunk()?)))
        .collect();
    targets.sort_unstable();
    targets
}

impl SeekTable {
    /// Notes a frame when it is the one that a point leads to.
    fn arrive(&mut self, sample: u64, block: u16, offset: u64) {
        let end = sample + u64::from(block);
        let targets = self.targets.get(self.found..).unwrap_or_default();
        let count = targets
            .iter()
            .take_while(|&&target| target < end && target != NO_SAMPLE)
            .count();
        if count > 0 {
            self.found += count;
            self.points.extend(sample.to_be_bytes());
            self.points.extend(offset.to_be_bytes());
            self.points.extend(block.to_be_bytes());
        }
    }

    fn into_bytes(mut self) -> Vec<u8> {
        let total = self.targets.len() * SEEK_POINT_BYTES;
        while self.points.len() < total {
            self.points.extend(NO_SAMPLE.to_be_bytes());
            self.points.extend([0; SEEK_POINT_BYTES - size_of::<u64>()]);
        }
        self.points
    }
}
