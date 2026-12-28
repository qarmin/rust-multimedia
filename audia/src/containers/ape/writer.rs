//! Writes frames of Monkey's Audio one after the other into a new file.

use alloc::{vec, vec::Vec};

use md5::{Digest, Md5};

use super::{
    Header, WORD_BYTES,
    header::{HeaderFields, OFFSET_BYTES},
    turn_words,
};
use crate::{
    error::{Error, Result},
    input::Input,
    output::Output,
};

pub(crate) struct ApeWriter<'w> {
    pub(crate) out: Output<'w>,
    header: Header,
    /// Where the file starts, behind tags.
    start: u64,
    /// Offsets of all frames, for which there is room at the start.
    table: Vec<u8>,
    room: usize,
    /// Whether the start and the end of the original file still fit the sound.
    keeps_original: bool,
    sound_start: u64,
    /// Bytes of the frames so far.
    written: u64,
    /// The start of a word, in the order of reading.
    rest: Vec<u8>,
    md5: Md5,
    last_samples: u32,
}

impl<'w> ApeWriter<'w> {
    /// `frames` is the largest number of them. The start and the end of the original file are copied when `keeps_original` is set.
    pub(crate) fn new(
        mut out: Output<'w>,
        input: &mut Input<'_>,
        header: Header,
        frames: usize,
        keeps_original: bool,
    ) -> Result<Self> {
        let start = out.position()?;
        let room = frames * OFFSET_BYTES;
        let mut writer = Self {
            out,
            start,
            table: Vec::new(),
            room,
            keeps_original,
            sound_start: 0,
            written: 0,
            rest: Vec::new(),
            md5: Md5::new(),
            last_samples: 0,
            header,
        };
        let fields = writer.fields();
        writer.out.write(&writer.header.write(&fields))?;
        if writer.header.is_newer() {
            writer.out.write(&vec![0; room])?;
            writer.copy_original_start(input)?;
        } else {
            writer.copy_original_start(input)?;
            writer.out.write(&vec![0; room])?;
        }
        writer.sound_start = writer.out.position()?;
        Ok(writer)
    }

    fn copy_original_start(&mut self, input: &mut Input<'_>) -> Result<()> {
        if self.keeps_original {
            let place = self.header.original_start.clone();
            let data = input.take(place.start, (place.end - place.start) as usize, "the original header")?;
            self.md5.update(&data);
            self.out.write(&data)?;
        }
        Ok(())
    }

    fn fields(&self) -> HeaderFields {
        HeaderFields {
            frames: (self.table.len() / OFFSET_BYTES) as u32,
            last_frame_samples: self.last_samples,
            room: self.room as u32,
            sound_bytes: self.written,
            keeps_original: self.keeps_original,
            md5: [0; 16],
        }
    }

    /// `data` is in the order of reading. Only the last frame may be shorter than the others.
    pub(crate) fn write_frame(&mut self, data: &[u8], samples: u32) -> Result<()> {
        if self.table.len() >= self.room || (!self.table.is_empty() && self.last_samples != self.header.frame_samples) {
            return Err(Error::unsupported("Monkey's Audio with a short frame in the middle"));
        }
        let place = self.sound_start - self.start + self.written + self.rest.len() as u64;
        self.table.extend_from_slice(&(place as u32).to_le_bytes());
        self.last_samples = samples;
        let mut words = core::mem::take(&mut self.rest);
        words.extend_from_slice(data);
        let whole = words.len() - words.len() % WORD_BYTES as usize;
        self.rest = words.split_off(whole);
        self.write_words(words)
    }

    fn write_words(&mut self, mut words: Vec<u8>) -> Result<()> {
        turn_words(&mut words);
        self.md5.update(&words);
        self.written += words.len() as u64;
        self.out.write(&words)
    }

    /// Writes the end of the original file from `original_end`, if it is kept, and what is known only now into the header.
    pub(crate) fn finish(&mut self, original_end: &[u8]) -> Result<()> {
        let mut last = core::mem::take(&mut self.rest);
        last.resize(last.len().next_multiple_of(WORD_BYTES as usize), 0);
        self.write_words(last)?;
        if self.keeps_original {
            self.md5.update(original_end);
            self.out.write(original_end)?;
        }
        let mut fields = self.fields();
        self.table.resize(self.room, 0);
        self.md5.update(self.header.digested(&fields));
        self.md5.update(&self.table);
        fields.md5 = core::mem::take(&mut self.md5).finalize().into();
        let header = self.header.write(&fields);
        self.out.overwrite(self.start, &header)?;
        let table_start = if self.header.is_newer() {
            self.start + header.len() as u64
        } else {
            self.sound_start - self.room as u64
        };
        self.out.overwrite(table_start, &self.table)
    }
}
