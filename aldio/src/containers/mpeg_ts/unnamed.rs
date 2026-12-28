//! Streams of sound in files without any tables, as receivers that only store the chosen streams write them.

use alloc::vec::Vec;

#[cfg(feature = "cut")]
use super::tables;
use super::{Codec, Found, Kind, Layout, Payload, READ_PACKETS, step};
use crate::{containers::ContainerFormat, error::Result, input::Input};

/// More than any program has, because each of them is looked at.
const MOST: usize = 16;
/// Of the sound, enough to recognize its frames.
const PROBED_BYTES: u64 = 1 << 14;
/// Of the file, for them. A film of 40 Mbit/s has as many bytes of its poorest sound in there.
const SEARCHED_BYTES: u64 = 1 << 25;

/// A stream that calls itself sound, or private data, and where its first unit begins.
#[derive(Debug, Clone, Copy)]
pub(super) struct Unnamed {
    pid: u16,
    place: u64,
}

fn may_be_sound(payload: &Payload<'_>) -> bool {
    const PRIVATE: u8 = 0xbd;
    let id = match payload.data {
        [0, 0, 1, id, ..] => *id,
        _ => return false,
    };
    payload.starts_unit && !payload.is_scrambled && (id == PRIVATE || (0xc0..=0xdf).contains(&id))
}

/// Takes note of the stream of a packet that is not in a table.
pub(super) fn note(streams: &mut Vec<Unnamed>, payload: &Payload<'_>, place: u64) {
    let is_new = streams.iter().all(|stream| stream.pid != payload.pid);
    if may_be_sound(payload) && is_new && streams.len() < MOST {
        streams.push(Unnamed {
            pid: payload.pid,
            place,
        });
    }
}

fn codec_in(sound: &[u8]) -> Option<Codec> {
    #[cfg(feature = "aac")]
    if crate::containers::latm::has_frames(sound) {
        return Some(Codec::Latm);
    }
    match ContainerFormat::detect(sound)? {
        ContainerFormat::Mpeg => Some(Codec::Mpeg),
        ContainerFormat::Adts => Some(Codec::Adts),
        ContainerFormat::Ac3 | ContainerFormat::Eac3 => Some(Codec::Ac3),
        ContainerFormat::Dts => Some(Codec::Dts),
        _ => None,
    }
}

/// The codec of a stream, as its first frames tell it.
fn probe(input: &mut Input<'_>, stream: Unnamed, end: u64, layout: Layout) -> Result<Option<Codec>> {
    let mut found = Found::with_sound(stream.pid, Kind::Private);
    let end = end.min(stream.place.saturating_add(SEARCHED_BYTES));
    let mut offset = stream.place;
    while found.size < PROBED_BYTES && offset < end {
        let next = step(input, &mut found, offset, end, (layout, READ_PACKETS))?;
        offset = next.unwrap_or(end);
    }
    found.first_codec(input)
}

impl Found {
    /// What the first frames of the sound tell.
    fn first_codec(&self, input: &mut Input<'_>) -> Result<Option<Codec>> {
        let ends = self.pieces.iter().skip(1).map(|piece| piece.in_stream);
        let ends = ends.chain([self.size]);
        let mut sound = Vec::new();
        for (piece, end) in self.pieces.iter().zip(ends) {
            let bytes = (end - piece.in_stream) as usize;
            sound.extend_from_slice(input.exactly(piece.in_file, bytes, "a packet of MPEG-TS")?);
            if end >= PROBED_BYTES {
                break;
            }
        }
        Ok(codec_in(&sound))
    }

    /// Some tables tell another codec than the sound has.
    pub(super) fn correct_codec(&mut self, input: &mut Input<'_>) -> Result<()> {
        if let Some((pid, Kind::Known(Codec::Mpeg | Codec::Adts | Codec::Latm))) = self.sound
            && let Some(codec) = self.first_codec(input)?
        {
            self.sound = Some((pid, Kind::Known(codec)));
        }
        self.others.iter_mut().try_for_each(|other| other.correct_codec(input))
    }
}

/// What the tables would tell, for a walk from the start on. `end` is that of the file or of what is read of it.
pub(super) fn find(input: &mut Input<'_>, head: &Found, end: u64, layout: Layout) -> Result<Option<Found>> {
    if head.program.is_some() {
        return Ok(None);
    }
    let mut streams = head.unnamed.clone();
    // The most important one mostly has the lowest number.
    streams.sort_unstable_by_key(|stream| stream.pid);
    let mut first = None::<Found>;
    for stream in streams {
        let Some(codec) = probe(input, stream, end, layout)? else {
            continue;
        };
        let found = Found::with_sound(stream.pid, Kind::Known(codec));
        match &mut first {
            None => first = Some(found),
            Some(first) if cfg!(feature = "std") => first.others.push(found),
            Some(_) => break,
        }
    }
    Ok(first.map(|mut first| {
        first.has_others = true;
        #[cfg(feature = "cut")]
        for found in &mut first.others {
            found.invent_tables();
        }
        #[cfg(feature = "cut")]
        first.invent_tables();
        first
    }))
}

#[cfg(feature = "cut")]
impl Found {
    /// For a new file, which has to have them.
    fn invent_tables(&mut self) {
        const PLACES_OF_TABLE: [u16; 2] = [0x1000, 0x1001];
        let Some((pid, Kind::Known(codec))) = self.sound else {
            return;
        };
        let kind = match codec {
            Codec::Mpeg => 0x03,
            Codec::Adts => 0x0f,
            Codec::Latm => 0x11,
            Codec::Ac3 => 0x81,
            Codec::Dts => 0x82,
            Codec::Opus(_) | Codec::BluRayPcm | Codec::StudioPcm => return,
            #[cfg(feature = "mpegps")]
            Codec::TrueHd => return,
        };
        self.program = PLACES_OF_TABLE.into_iter().find(|&place| place != pid);
        self.own_table = Some(tables::new_with(kind, pid));
    }
}
