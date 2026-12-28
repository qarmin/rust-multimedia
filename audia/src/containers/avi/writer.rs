//! Writes AVI of one part with its index.

use alloc::vec::Vec;
use core::ops::Range;

use super::{
    layout::{HEADER_BYTES, MovieChunk, UNITS},
    walk::{DESCRIPTIONS, FILE, INDEX, LIST, MOVIE, SOUND, STREAM, STREAM_FORMAT, STREAM_HEADER},
};
use crate::{
    containers::riff::ChunkId,
    error::{Error, Result},
    input::Input,
    output::Output,
};

const KIND: ChunkId = *b"AVI ";
/// The first stream, which holds sound.
const SOUND_CHUNK: ChunkId = *b"00wb";

/// How the length of a stream of sound is told.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Units {
    /// Samples of one channel in each.
    pub(crate) samples: u32,
    pub(crate) sample_rate: u32,
    /// 0 when every chunk is one.
    pub(crate) bytes: u32,
}

pub(crate) struct AviWriter<'w> {
    out: Output<'w>,
    start: u64,
    /// Behind everything that is written.
    offset: u64,
    /// Place of the name of the list with sound and pictures.
    movie: u64,
    index: Vec<u8>,
    /// Where the number of units has to be written, for a file with nothing but sound.
    units: Option<u64>,
}

fn too_long() -> Error {
    Error::unsupported("AVI of more than 4 GiB")
}

fn size_field(size: u64) -> Result<[u8; 4]> {
    u32::try_from(size).map(u32::to_le_bytes).map_err(|_| too_long())
}

fn chunk(id: ChunkId, body: &[u8]) -> Vec<u8> {
    let mut data = id.to_vec();
    data.extend((body.len() as u32).to_le_bytes());
    data.extend(body);
    if !body.len().is_multiple_of(2) {
        data.push(0);
    }
    data
}

impl<'w> AviWriter<'w> {
    /// `descriptions` is the whole list with them.
    pub(crate) fn new(mut out: Output<'w>, descriptions: &[u8]) -> Result<Self> {
        let start = out.position()?;
        let mut writer = Self {
            out,
            start,
            offset: start,
            movie: 0,
            index: Vec::new(),
            units: None,
        };
        writer.write(&FILE)?;
        writer.write(&[0; 4])?;
        writer.write(&KIND)?;
        writer.add_whole(descriptions)?;
        Ok(writer)
    }

    /// A file with one stream of sound; `format` is as in WAV.
    pub(crate) fn with_sound(out: Output<'w>, format: &[u8], units: Units) -> Result<Self> {
        /// Of a picture, which is never shown, but players divide by it.
        const MICROSECONDS: u32 = 40_000;
        const HAS_INDEX: u32 = 0x10;
        const MAIN_WORDS: usize = 14;
        const STREAM_BYTES: usize = 56;
        let mut main = [0_u32; MAIN_WORDS];
        // The time of a picture, the flags and the number of streams.
        (main[0], main[3], main[6]) = (MICROSECONDS, HAS_INDEX, 1);
        let main: Vec<_> = main.into_iter().flat_map(u32::to_le_bytes).collect();
        let mut header = Vec::with_capacity(STREAM_BYTES);
        header.extend(SOUND);
        header.extend([0; 16]);
        header.extend(units.samples.to_le_bytes());
        header.extend(units.sample_rate.to_le_bytes());
        // Its start, its length, the size of a buffer, and the usual quality.
        header.extend([0; 12]);
        header.extend(u32::MAX.to_le_bytes());
        header.extend(units.bytes.to_le_bytes());
        header.resize(STREAM_BYTES, 0);
        let front = [DESCRIPTIONS.to_vec(), chunk(*b"avih", &main)].concat();
        let stream = [
            STREAM.to_vec(),
            chunk(STREAM_HEADER, &header),
            chunk(STREAM_FORMAT, format),
        ]
        .concat();
        // The list of the stream follows, with its name and the header of its first chunk.
        let place = HEADER_BYTES + front.len() + HEADER_BYTES + STREAM.len() + HEADER_BYTES + UNITS;
        let descriptions = chunk(LIST, &[front, chunk(LIST, &stream)].concat());
        let mut writer = Self::new(out, &descriptions)?;
        writer.units = Some(writer.offset - descriptions.len() as u64 + place as u64);
        Ok(writer)
    }

    fn write(&mut self, data: &[u8]) -> Result<()> {
        self.offset += data.len() as u64;
        self.out.write(data)
    }

    fn pad(&mut self, size: u64) -> Result<()> {
        if size.is_multiple_of(2) {
            Ok(())
        } else {
            self.write(&[0])
        }
    }

    /// A chunk that has its header already.
    pub(crate) fn add_whole(&mut self, chunk: &[u8]) -> Result<()> {
        self.write(chunk)?;
        self.pad(chunk.len() as u64)
    }

    /// Whole chunks of another file.
    pub(crate) fn copy_all(&mut self, input: &mut Input<'_>, chunks: &[Range<u64>]) -> Result<()> {
        for range in chunks {
            let len = range.end - range.start;
            self.out.copy(input, range.clone())?;
            self.offset += len;
            self.pad(len)?;
        }
        Ok(())
    }

    pub(crate) fn begin_movie(&mut self) -> Result<()> {
        self.write(&LIST)?;
        self.write(&[0; 4])?;
        self.movie = self.offset;
        self.write(&MOVIE)
    }

    fn begin_chunk(&mut self, id: ChunkId, is_key: bool, size: u64) -> Result<()> {
        const IS_KEY: u32 = 0x10;
        let place = size_field(self.offset - self.movie)?;
        self.index.extend(id);
        self.index.extend((if is_key { IS_KEY } else { 0 }).to_le_bytes());
        self.index.extend(place);
        self.index.extend(size_field(size)?);
        self.write(&id)?;
        self.write(&size_field(size)?)
    }

    pub(crate) fn copy_chunk(&mut self, input: &mut Input<'_>, chunk: MovieChunk) -> Result<()> {
        self.begin_chunk(chunk.id, chunk.is_key, chunk.size)?;
        self.copy_all(input, core::slice::from_ref(&(chunk.start..chunk.start + chunk.size)))
    }

    pub(crate) fn add_sound(&mut self, data: &[u8]) -> Result<()> {
        self.add_chunk(SOUND_CHUNK, data)
    }

    /// Writes other bytes in the place of a chunk.
    pub(crate) fn replace_chunk(&mut self, chunk: MovieChunk, data: &[u8]) -> Result<()> {
        self.add_chunk(chunk.id, data)
    }

    fn add_chunk(&mut self, id: ChunkId, data: &[u8]) -> Result<()> {
        self.begin_chunk(id, true, data.len() as u64)?;
        self.write(data)?;
        self.pad(data.len() as u64)
    }

    pub(crate) fn end_movie(&mut self) -> Result<()> {
        let size = size_field(self.offset - self.movie)?;
        self.out.overwrite(self.movie - 4, &size)?;
        let index = core::mem::take(&mut self.index);
        self.write(&INDEX)?;
        self.write(&size_field(index.len() as u64)?)?;
        self.write(&index)
    }

    /// `units` is the length of a file that was begun with [`Self::with_sound`].
    pub(crate) fn finish(mut self, units: u64) -> Result<Output<'w>> {
        let size = size_field(self.offset - self.start - HEADER_BYTES as u64)?;
        self.out.overwrite(self.start + 4, &size)?;
        if let Some(place) = self.units {
            self.out.overwrite(place, &size_field(units)?)?;
        }
        Ok(self.out)
    }
}
