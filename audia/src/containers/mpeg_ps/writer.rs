//! Puts frames of sound into packs of a new MPEG program stream that has nothing else, in the form of MPEG-2 and with the size of the sectors of DVDs.

use alloc::{collections::VecDeque, sync::Arc, vec::Vec};
use std::{
    io,
    io::{Seek, SeekFrom, Write},
};

use super::{
    Codec, END, Found, PACK, PRIVATE, SYSTEM,
    headers::{Id, Kind},
    music,
};
use crate::{
    containers::{
        mpeg_crc::crc32_mpeg,
        mpeg_ts::{TICKS, TIME_RATE, duration_of},
        pieces::{Pieces, Stream, place_in_file},
    },
    control::LongList,
    error::{Error, Result},
    input::{Input, ToldTime},
    output::Output,
};

pub(super) const PACK_BYTES: usize = 2048;
/// Filler behind the last sound.
const PADDING: u8 = 0xbe;
/// The code and length, two bytes of flags, the length of what follows them, and a time.
pub(super) const PACKET_HEADER_BYTES: usize = 6 + 3 + TIME_BYTES;
const TIME_BYTES: usize = 5;
/// The code and the length of a packet.
pub(super) const LEAST_PACKET_BYTES: usize = 6;
/// The kind, the number of frames and where the first one begins.
pub(super) const PRIVATE_BYTES: usize = 4;
/// When the first frame is played.
pub(super) const FIRST_TIME: u64 = TIME_RATE / 2;
/// How much earlier than its first frame a pack comes. More would not fit into the memory of a player.
pub(super) const DELAY: u64 = TIME_RATE / 20;
const FILLER: u8 = 0xff;
/// 4 KiB in units of 128 bytes.
const FRAMES_MEMORY: [u8; 2] = [0xc0, 0x20];

/// One stream of sound of a program stream, mostly the first one.
pub(crate) struct PsFile {
    codec: Codec,
    pub(super) id: Id,
    pub(super) pieces: Arc<Pieces>,
    units: Arc<LongList<ToldTime>>,
    pub(super) size: u64,
}

impl PsFile {
    /// `None` for PCM, which has no frames.
    pub(super) fn new(found: Found) -> Result<Option<Self>> {
        let Some((id, kind)) = found.sound else {
            return Err(Error::unsupported("an MPEG program stream without known sound"));
        };
        let Kind::Known(codec) = kind else {
            return Ok(None);
        };
        Ok(Some(Self {
            codec,
            id,
            pieces: Arc::new(found.pieces),
            units: Arc::new(found.units),
            size: found.size,
        }))
    }

    pub(crate) const fn codec(&self) -> Codec {
        self.codec
    }

    /// The sound as a bare file.
    pub(crate) fn sound<'a>(&self, input: Input<'a>) -> Input<'a> {
        Stream::new(input, Arc::clone(&self.pieces), self.size, Arc::clone(&self.units)).into_input()
    }

    /// Tells places in the file for those in the sound.
    pub(crate) fn places(&self) -> impl Fn(u64) -> u64 + use<> {
        let pieces = Arc::clone(&self.pieces);
        move |offset| place_in_file(&pieces, offset)
    }
}

/// Takes the frames of the sound one by one, as if it were a bare file of them.
pub(crate) struct PsWriter<'w> {
    out: Output<'w>,
    codec: Codec,
    id: Id,
    /// Sound that waits for a full pack.
    waiting: Vec<u8>,
    /// Where frames begin in it, with their times.
    starts: VecDeque<(usize, u64)>,
    /// Time of the frame to which the first waiting byte belongs.
    first_time: u64,
    /// Ticks from the first frame to the next one.
    time: u64,
    has_description: bool,
    /// Bytes of the sound so far.
    position: u64,
    /// Numbers in a frame that is written already are not corrected, because players of streams do not read them.
    is_going_back: bool,
    sample_rate: u32,
    /// Bytes of a unit of MLP that are still to come.
    unit_left: usize,
    /// Packets so far.
    number: usize,
}

impl<'w> PsWriter<'w> {
    pub(crate) const fn new(out: Output<'w>, file: &PsFile) -> Self {
        Self {
            out,
            codec: file.codec,
            id: file.id,
            waiting: Vec::new(),
            starts: VecDeque::new(),
            first_time: 0,
            time: 0,
            has_description: false,
            position: 0,
            is_going_back: false,
            sample_rate: 0,
            unit_left: 0,
            number: 0,
        }
    }

    pub(crate) fn finish(mut self) -> Result<()> {
        while !self.waiting.is_empty() {
            self.write_pack()?;
        }
        self.out.write(&[0, 0, 1, END])?;
        self.out.flush()
    }

    /// `data` are whole frames, but MLP comes with many units at once.
    fn add_frames(&mut self, mut data: &[u8]) -> Result<()> {
        if self.codec != Codec::TrueHd {
            return self.add_frame(data);
        }
        while !data.is_empty() {
            let is_new = self.unit_left == 0;
            if is_new {
                self.unit_left = truehd_unit_bytes(data).unwrap_or(data.len());
            }
            let (unit, rest) = data.split_at(self.unit_left.min(data.len()));
            self.unit_left -= unit.len();
            if is_new {
                self.add_frame(unit)?;
            } else {
                self.waiting.extend_from_slice(unit);
            }
            data = rest;
        }
        Ok(())
    }

    fn add_frame(&mut self, frame: &[u8]) -> Result<()> {
        self.starts.push_back((self.waiting.len(), self.time));
        self.waiting.extend_from_slice(frame);
        self.time += duration_of(self.codec, frame, &mut self.sample_rate);
        while self.waiting.len() >= PACK_BYTES {
            self.write_pack()?;
        }
        Ok(())
    }

    /// Writes as much of the waiting sound as a pack holds.
    fn write_pack(&mut self) -> Result<()> {
        let is_private = self.id.code == PRIVATE;
        let in_time = |time: u64| (u128::from(time) * u128::from(TIME_RATE) / u128::from(TICKS)) as u64 + FIRST_TIME;
        if let Some(&(0, time)) = self.starts.front() {
            self.first_time = time;
        }
        let mut pack = pack_header(in_time(self.first_time) - DELAY).to_vec();
        if !core::mem::replace(&mut self.has_description, true) {
            pack.extend(description(self.id.code, FRAMES_MEMORY));
            if self.codec == Codec::Adts {
                pack.extend(map_of_adts(self.id.code));
            }
        }
        let own_bytes = match self.codec {
            Codec::TrueHd => music::MLP_BYTES,
            _ if is_private => PRIVATE_BYTES,
            _ => 0,
        };
        let room = PACK_BYTES - pack.len() - PACKET_HEADER_BYTES - own_bytes;
        let bytes = self.waiting.len().min(room);
        let left = room - bytes;
        // What is too short for a packet of filler goes into the header.
        let more = if left < LEAST_PACKET_BYTES { left } else { 0 };

        let count = self.starts.partition_point(|&(place, _)| place < bytes);
        let first = self.starts.front().copied().filter(|_| count > 0);
        let body_bytes = PACKET_HEADER_BYTES - LEAST_PACKET_BYTES + more + own_bytes + bytes;
        pack.extend(packet_start(self.id.code, body_bytes));
        pack.extend(time_fields(first.map(|(_, time)| in_time(time)), more));
        if self.codec == Codec::TrueHd {
            pack.extend(music::mlp_fields(self.number, first.map(|(place, _)| place)));
        } else if is_private {
            // Counted from the last byte of this number; 0 when no frame begins here.
            let place = first.map_or(0, |(place, _)| place + 1);
            pack.extend([self.id.private.unwrap_or_default(), count as u8]);
            pack.extend((place as u16).to_be_bytes());
        }
        pack.extend(self.waiting.drain(..bytes));
        add_filler(&mut pack, left - more);

        if let Some((_, time)) = self.starts.drain(..count).next_back() {
            self.first_time = time;
        }
        for (place, _) in &mut self.starts {
            *place -= bytes;
        }
        self.number += 1;
        self.out.write(&pack)
    }
}

#[cfg(feature = "truehd")]
use crate::codecs::truehd::bytes_of_unit as truehd_unit_bytes;

#[cfg(not(feature = "truehd"))]
const fn truehd_unit_bytes(_: &[u8]) -> Option<usize> {
    None
}

/// Fills a pack up with a packet of its own. Nothing happens when it is full.
pub(super) fn add_filler(pack: &mut Vec<u8>, left: usize) {
    if let Some(filler) = left.checked_sub(LEAST_PACKET_BYTES) {
        pack.extend(packet_start(PADDING, filler));
        pack.resize(pack.len() + filler, FILLER);
    }
}

pub(super) fn packet_start(code: u8, bytes: usize) -> [u8; LEAST_PACKET_BYTES] {
    let [high, low] = (bytes as u16).to_be_bytes();
    [0, 0, 1, code, high, low]
}

/// Flags and the time of the first frame, or filler instead of it.
pub(super) fn time_fields(time: Option<u64>, more: usize) -> Vec<u8> {
    const MARK: u8 = 0x80;
    const HAS_TIME: u8 = 0x80;
    const TIME_MARK: u8 = 0x20;
    let mut fields = [
        MARK,
        if time.is_some() { HAS_TIME } else { 0 },
        (TIME_BYTES + more) as u8,
    ]
    .to_vec();
    if let Some(time) = time {
        let part = |shift: u32| (time >> shift) as u8;
        fields.extend([
            TIME_MARK | (part(30) & 7) << 1 | 1,
            part(22),
            part(14) | 1,
            part(7),
            part(0) << 1 | 1,
        ]);
    }
    fields.resize(PACKET_HEADER_BYTES - LEAST_PACKET_BYTES + more, FILLER);
    fields
}

/// `clock` is when the pack arrives.
pub(super) fn pack_header(clock: u64) -> [u8; 14] {
    /// In units of 50 bytes in a second, as on DVDs.
    const RATE: u32 = 25_200;
    /// Between the parts of the numbers, so that they never look like a code.
    const MARK: u8 = 0b100;
    const NO_FILLER: u8 = 0xf8;
    let part = |shift: u32| (clock >> shift) as u8;
    let [_, high, middle, low] = (RATE << 2 | 3).to_be_bytes();
    [
        0,
        0,
        1,
        PACK,
        0x40 | (part(30) & 7) << 3 | MARK | part(28) & 3,
        part(20),
        part(15) << 3 | MARK | part(13) & 3,
        part(5),
        part(0) << 3 | MARK,
        1,
        high,
        middle,
        low,
        NO_FILLER,
    ]
}

/// The packet that describes all streams, of which there is one. `memory` is what a player needs for it, with the marks in front of the number.
pub(super) fn description(code: u8, memory: [u8; 2]) -> [u8; 15] {
    /// The rate of the packs between two marks.
    const RATE: [u8; 3] = [0x80, 0xc4, 0xe1];
    const ONE_SOUND: u8 = 1 << 2;
    const NO_PICTURES: u8 = 0x20;
    const BODY_BYTES: usize = 9;
    let [z0, z1, one, code_of_system, high, low] = packet_start(SYSTEM, BODY_BYTES);
    let [rate_high, rate_middle, rate_low] = RATE;
    let [memory_high, memory_low] = memory;
    [
        z0,
        z1,
        one,
        code_of_system,
        high,
        low,
        rate_high,
        rate_middle,
        rate_low,
        ONE_SOUND,
        NO_PICTURES,
        FILLER,
        code,
        memory_high,
        memory_low,
    ]
}

/// The program stream map of ISO/IEC 13818-1, 2.5.4. Without it players take every sound for MPEG audio.
fn map_of_adts(code: u8) -> Vec<u8> {
    const MAP: u8 = 0xbc;
    /// It counts now, and is the first version.
    const VERSION: u8 = 0xe1;
    const ADTS: u8 = 0x0f;
    const ENTRY_BYTES: u8 = 4;
    const BODY_BYTES: usize = 6 + ENTRY_BYTES as usize + size_of::<u32>();
    let mut map = packet_start(MAP, BODY_BYTES).to_vec();
    map.extend([VERSION, FILLER, 0, 0, 0, ENTRY_BYTES, ADTS, code, 0, 0]);
    map.extend(crc32_mpeg(&map).to_be_bytes());
    map
}

impl Write for PsWriter<'_> {
    fn write(&mut self, frame: &[u8]) -> io::Result<usize> {
        if !self.is_going_back && !frame.is_empty() {
            self.position += frame.len() as u64;
            self.add_frames(frame).map_err(io::Error::other)?;
        }
        Ok(frame.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Seek for PsWriter<'_> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_map_tells_aac() {
        const CODE: u8 = 0xc0;
        let map = map_of_adts(CODE);
        let length = usize::from(u16::from_be_bytes([map[4], map[5]]));
        assert_eq!(length, map.len() - LEAST_PACKET_BYTES);
        assert_eq!(map[12..16], [0x0f, CODE, 0, 0]);
        assert_eq!(crc32_mpeg(&map), 0);
    }
}
