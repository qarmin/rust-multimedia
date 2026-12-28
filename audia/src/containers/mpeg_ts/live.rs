//! MPEG-TS from a source that only goes forward: the sound is put together while it is read, and nothing is known of what follows.

use alloc::{boxed::Box, format, sync::Arc, vec::Vec};
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::{Found, Kind, LONGEST_STRIDE, Layout, NO_KNOWN_SOUND, SURE_PACKETS, doubted, step};
use crate::{
    containers::{
        ContainerFormat, Demuxer,
        described::Described,
        pieces::{self, Kind as Codec, Piece, place_in_file},
    },
    error::{Error, ErrorKind, Result},
    input::Input,
    media::{Packet, Track, TrackLabel},
    problem::Problems,
    source::Source,
};

/// Few, so that a slow stream does not wait for many of them.
const READ_PACKETS: usize = 32;
/// The tables and the first sound stand in front of this.
const MOST_START_BYTES: u64 = 1 << 23;
/// Bytes of the sound that stay in front of the last read.
const HISTORY_BYTES: usize = 1 << 21;

/// What the walk over the packets tells the demuxer around the sound.
#[derive(Default)]
struct Notes {
    /// Of the sound that is still there.
    pieces: Vec<Piece>,
    problems: Problems,
}

impl Notes {
    fn of(shared: &Mutex<Self>) -> MutexGuard<'_, Self> {
        shared.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The bytes of the sound as a source of their own, whose end is not known either.
struct LiveSound<'a> {
    input: Input<'a>,
    layout: Layout,
    found: Found,
    /// Of the next packet.
    offset: u64,
    has_ended: bool,
    buffer: Vec<u8>,
    /// Place of `buffer` in the sound.
    start: u64,
    notes: Arc<Mutex<Notes>>,
}

impl LiveSound<'_> {
    /// Reads some packets.
    fn pull(&mut self) -> Result<()> {
        let end = self.input.size();
        // Some packets end with bytes that the last one may lack.
        if self.offset >= end {
            self.has_ended = true;
            return Ok(());
        }
        let next = step(
            &mut self.input,
            &mut self.found,
            self.offset,
            end,
            (self.layout, READ_PACKETS),
        )?;
        match next {
            Some(next) => self.offset = next,
            None => self.has_ended = true,
        }
        let pieces = core::mem::take(&mut self.found.pieces);
        // Those times only serve to measure gaps in a file that is there as a whole.
        self.found.units.clear();
        self.found.runs.clear();
        self.found.others.clear();
        for (index, piece) in pieces.iter().enumerate() {
            let piece_end = pieces.get(index + 1).map_or(self.found.size, |next| next.in_stream);
            let bytes = (piece_end - piece.in_stream) as usize;
            let data = self.input.exactly(piece.in_file, bytes, "a packet of MPEG-TS")?;
            self.buffer.extend_from_slice(data);
        }
        let mut notes = Notes::of(&self.notes);
        notes.pieces.extend_from_slice(&pieces);
        notes.problems.append(&mut self.found.problems);
        Ok(())
    }

    /// Goes back for the sound in front of the first tables, when the source still has it.
    fn rewind(&mut self, start: u64) -> Result<()> {
        match self.input.up_to(start, 1) {
            Err(error) if error.kind() == ErrorKind::Unsupported => return Ok(()),
            read => read.map(drop)?,
        }
        self.found = core::mem::take(&mut self.found).rewound();
        self.offset = start;
        self.has_ended = false;
        self.buffer.clear();
        *Notes::of(&self.notes) = Notes::default();
        Ok(())
    }

    /// Drops what nobody needs, but only when it is much, because the rest has to be moved.
    fn forget_before(&mut self, offset: u64) {
        let end = self.start + self.buffer.len() as u64;
        let unneeded = offset.min(end).saturating_sub(self.start) as usize;
        let unneeded = unneeded.saturating_sub(HISTORY_BYTES);
        if unneeded < HISTORY_BYTES {
            return;
        }
        self.buffer.drain(..unneeded);
        self.start += unneeded as u64;
        let mut notes = Notes::of(&self.notes);
        let first = notes.pieces.partition_point(|piece| piece.in_stream <= self.start);
        notes.pieces.drain(..first.saturating_sub(1));
    }
}

impl Source for LiveSound<'_> {
    fn size(&self) -> u64 {
        if self.has_ended { self.found.size } else { u64::MAX }
    }

    fn read_at(&mut self, offset: u64, len: usize) -> Result<&[u8]> {
        let end = offset.saturating_add(len as u64);
        while !self.has_ended && self.found.size < end {
            self.forget_before(offset);
            self.pull()?;
        }
        let Some(place) = offset.checked_sub(self.start) else {
            let message = "going back in a stream that can only be read forward";
            return Err(Error::unsupported(message).at_offset(offset));
        };
        let place = usize::try_from(place).map_or(self.buffer.len(), |place| place.min(self.buffer.len()));
        let rest = self.buffer.get(place..).unwrap_or_default();
        Ok(rest.get(..len).unwrap_or(rest))
    }
}

/// Reads the sound with the demuxer of its codec, but tells places in the stream around it.
struct LiveDemuxer<'a> {
    sound: Box<dyn Demuxer + 'a>,
    notes: Arc<Mutex<Notes>>,
}

fn moved(notes: &Mutex<Notes>, error: Error) -> Error {
    match error.offset() {
        Some(offset) => error.at_offset(place_in_file(&Notes::of(notes).pieces, offset)),
        None => error,
    }
}

impl Demuxer for LiveDemuxer<'_> {
    fn format(&self) -> ContainerFormat {
        ContainerFormat::MpegTs
    }

    fn source_size(&self) -> u64 {
        u64::MAX
    }

    fn tracks(&self) -> &[Track] {
        self.sound.tracks()
    }

    fn next_packet(&mut self) -> Result<Option<Packet<'_>>> {
        let notes = &self.notes;
        let packet = self.sound.next_packet().map_err(|error| moved(notes, error))?;
        Ok(packet.map(|packet| Packet {
            offset: place_in_file(&Notes::of(notes).pieces, packet.offset),
            ..packet
        }))
    }

    fn seek(&mut self, track: u32, time: i64) -> Result<()> {
        self.sound.seek(track, time)
    }

    fn take_problems(&mut self) -> Problems {
        let mut of_sound = self.sound.take_problems();
        let mut notes = Notes::of(&self.notes);
        of_sound.move_places(|offset| place_in_file(&notes.pieces, offset));
        let mut problems = core::mem::take(&mut notes.problems);
        problems.append(&mut of_sound);
        problems
    }
}

/// Opens the first stream of sound. The others would need a second place in the source.
pub(super) fn open(mut input: Input<'_>, start: u64) -> Result<Box<dyn Demuxer + '_>> {
    let layout = Layout::find(input.up_to(start, SURE_PACKETS * LONGEST_STRIDE)?)
        .ok_or_else(|| Error::damaged("no packets of MPEG-TS", start))?;
    let notes = Arc::new(Mutex::new(Notes::default()));
    let mut sound = LiveSound {
        input,
        layout,
        found: Found::default(),
        offset: start + layout.start as u64,
        has_ended: false,
        buffer: Vec::new(),
        start: 0,
        notes: Arc::clone(&notes),
    };
    while sound.found.sound.is_none() && !sound.has_ended && sound.offset - start <= MOST_START_BYTES {
        sound.pull()?;
    }
    if sound.found.has_early_packets && sound.found.sound.is_some() {
        sound.rewind(start + layout.start as u64)?;
    }
    let codec = loop {
        match sound.found.sound {
            Some((_, Kind::Known(codec))) if sound.found.size > 0 => break codec,
            Some((_, Kind::Other(name))) => return Err(Error::unsupported(format!("{name} in MPEG-TS"))),
            _ if sound.has_ended || sound.offset - start > MOST_START_BYTES => {
                return Err(Error::unsupported(NO_KNOWN_SOUND));
            }
            _ => sound.pull()?,
        }
    };
    // The demuxers of the others list all packets first.
    if !matches!(codec, Codec::Mpeg | Codec::Adts | Codec::Ac3) {
        return Err(Error::unsupported(
            "this codec in MPEG-TS from a stream whose end is not known",
        ));
    }
    let language = sound.found.language;
    let is_guess = sound.found.is_guess;
    let control = sound.input.control().clone();
    let sound = pieces::open_stream(codec, Input::new(Box::new(sound), control))
        .map_err(|error| doubted(moved(&notes, error), is_guess))?;
    let demuxer: Box<dyn Demuxer + '_> = Box::new(LiveDemuxer { sound, notes });
    Ok(match language {
        Some(language) => {
            let label = TrackLabel {
                is_default: None,
                ..TrackLabel::new(&language, &[], false)
            };
            Described::labelled(demuxer, &label)
        }
        None => demuxer,
    })
}
