//! Puts new sound into AVI whose sound is one stream of frames that goes on from chunk to chunk. Everything else is copied.

use alloc::{sync::Arc, vec::Vec};
use std::{
    io,
    io::{Seek, SeekFrom, Write},
};

use super::{
    layout::{Layout, MovieChunk},
    walk::{Found, walk},
    writer::AviWriter,
};
use crate::{
    containers::{
        pieces::{Kind, Pieces, Stream, open_stream, place_in_file},
        wav,
    },
    error::Result,
    input::Input,
};
#[cfg(feature = "mpegts")]
use crate::{control::LongList, input::ToldTime};

/// The first stream of sound, whose frames tell their length themselves.
pub(crate) struct AviSound {
    kind: Kind,
    pieces: Arc<Pieces>,
    size: u64,
    /// The chunk with the first frame. Those in front of it are zeros in the place of silence.
    first: u64,
    #[cfg(feature = "mpegts")]
    told_times: Arc<LongList<ToldTime>>,
}

impl AviSound {
    /// `None` when it has no frames, or when each chunk holds whole ones, which the player counts.
    pub(crate) fn read(input: &mut Input<'_>, start: u64, layout: &Layout) -> Result<Option<Self>> {
        let mut found = walk(input, start, u64::MAX)?;
        found.compare_with_index(input)?;
        let Some(sound) = Self::new(input, found)? else {
            return Ok(None);
        };
        let is_stream = layout.counts_bytes() || sound.has_cut_frames(input)?;
        Ok(is_stream.then_some(sound))
    }

    fn new(input: &mut Input<'_>, mut found: Found) -> Result<Option<Self>> {
        let Some(((_, format), first)) = found.sound.as_ref().zip(found.pieces.first()) else {
            return Ok(None);
        };
        let Some(kind) = wav::framed(input, format, first.in_file)? else {
            return Ok(None);
        };
        if kind == Kind::Mpeg {
            let block_bytes = format.block_bytes;
            found.skip_silence(input, block_bytes)?;
        }
        #[cfg(feature = "mpegts")]
        let told_times = Arc::new(found.told_times());
        Ok(Some(Self {
            kind,
            size: found.size,
            first: found.pieces.first().map_or(0, |piece| piece.in_file),
            pieces: Arc::new(found.pieces),
            #[cfg(feature = "mpegts")]
            told_times,
        }))
    }

    /// Whether many chunks begin inside of a frame.
    fn has_cut_frames(&self, input: &mut Input<'_>) -> Result<bool> {
        const LOOKED_AT: usize = 64;
        const MOST_ERRORS: usize = 16;
        let mut demuxer = open_stream(self.kind, self.sound(input.lend()))?;
        let mut starts = self.pieces.iter().map(|piece| piece.in_stream).peekable();
        let (mut count, mut cut, mut errors) = (0, 0, 0);
        while count < LOOKED_AT && errors < MOST_ERRORS {
            let packet = match demuxer.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => break,
                Err(error) if error.is_damage() => {
                    errors += 1;
                    continue;
                }
                Err(error) => return Err(error),
            };
            while let Some(start) = starts.next_if(|start| *start <= packet.offset) {
                count += 1;
                cut += usize::from(start != packet.offset);
            }
        }
        Ok(cut > count / 4)
    }

    pub(crate) const fn kind(&self) -> Kind {
        self.kind
    }

    /// The sound as a bare file.
    pub(crate) fn sound<'a>(&self, input: Input<'a>) -> Input<'a> {
        Stream::new(
            input,
            Arc::clone(&self.pieces),
            self.size,
            #[cfg(feature = "mpegts")]
            Arc::clone(&self.told_times),
        )
        .into_input()
    }

    /// Tells places in the file for those in the sound.
    pub(crate) fn places(&self) -> impl Fn(u64) -> u64 + use<> {
        let pieces = Arc::clone(&self.pieces);
        move |offset| place_in_file(&pieces, offset)
    }
}

/// Takes the new sound as if it were a bare file and fills the chunks of the old one with it.
pub(crate) struct Refill<'w, 'a, 'l> {
    writer: AviWriter<'w>,
    old: Input<'a>,
    chunks: core::slice::Iter<'l, MovieChunk>,
    /// The first chunk that takes sound.
    first: u64,
    /// Sound that does not fill the next chunk yet.
    waiting: Vec<u8>,
    /// Bytes of the sound so far.
    position: u64,
    /// Numbers in a chunk that is written already are not corrected.
    is_going_back: bool,
}

impl<'w, 'a, 'l> Refill<'w, 'a, 'l> {
    /// The list with sound and pictures has begun in `writer`.
    pub(crate) fn new(writer: AviWriter<'w>, old: Input<'a>, layout: &'l Layout, sound: &AviSound) -> Self {
        Self {
            writer,
            old,
            chunks: layout.chunks.iter(),
            first: sound.first,
            waiting: Vec::new(),
            position: 0,
            is_going_back: false,
        }
    }

    const fn is_filled(&self, chunk: MovieChunk) -> bool {
        chunk.holds_sound() && chunk.place().start >= self.first
    }

    /// Bytes of the next chunk with sound, `None` for the last one, which takes everything that is left.
    fn next_sound(&self) -> Option<usize> {
        let mut sound = self.chunks.clone().filter(|&&chunk| self.is_filled(chunk));
        let next = sound.next()?;
        sound.next().map(|_| next.size as usize)
    }

    /// Fills the next chunk with sound and writes everything in front of it.
    fn write_chunk(&mut self, bytes: usize) -> Result<()> {
        while let Some(&chunk) = self.chunks.next() {
            if self.is_filled(chunk) {
                let bytes = bytes.min(self.waiting.len());
                if bytes > 0 {
                    self.writer
                        .replace_chunk(chunk, self.waiting.get(..bytes).unwrap_or_default())?;
                    self.waiting.drain(..bytes);
                }
                break;
            }
            self.writer.copy_chunk(&mut self.old, chunk)?;
        }
        Ok(())
    }

    fn add(&mut self, sound: &[u8]) -> Result<()> {
        /// More is written at once, when the new sound is longer than the old one.
        const MOST_AHEAD: usize = 1 << 18;
        self.waiting.extend_from_slice(sound);
        while let Some(bytes) = self.next_sound().filter(|bytes| *bytes <= self.waiting.len()) {
            let ahead = self.waiting.len() - bytes;
            self.write_chunk(if ahead > MOST_AHEAD { usize::MAX } else { bytes })?;
        }
        Ok(())
    }

    /// Returns the writer and the old file.
    pub(crate) fn finish(mut self) -> Result<(AviWriter<'w>, Input<'a>)> {
        while let Some(bytes) = self.next_sound() {
            self.write_chunk(bytes)?;
        }
        self.write_chunk(usize::MAX)?;
        // Whatever follows the last sound.
        self.write_chunk(0)?;
        Ok((self.writer, self.old))
    }
}

impl Write for Refill<'_, '_, '_> {
    fn write(&mut self, sound: &[u8]) -> io::Result<usize> {
        if !self.is_going_back && !sound.is_empty() {
            self.position += sound.len() as u64;
            self.add(sound).map_err(io::Error::other)?;
        }
        Ok(sound.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Seek for Refill<'_, '_, '_> {
    fn seek(&mut self, place: SeekFrom) -> io::Result<u64> {
        match place {
            SeekFrom::Current(0) => {}
            SeekFrom::Start(_) => self.is_going_back = true,
            SeekFrom::End(0) => self.is_going_back = false,
            SeekFrom::Current(_) | SeekFrom::End(_) => return Err(io::ErrorKind::Unsupported.into()),
        }
        Ok(self.position)
    }
}
