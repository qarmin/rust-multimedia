//! Puts new sound into the place of the old one in MPEG-TS. All other packets are copied.

use alloc::{sync::Arc, vec, vec::Vec};
use std::{
    io,
    io::{Seek, SeekFrom, Write},
};

#[cfg(feature = "cut")]
use super::tables::Tables;
use super::{PACKET_BYTES, SYNC, TsFile};
#[cfg(feature = "aac")]
use crate::containers::latm;
#[cfg(feature = "cut")]
use crate::error::Error;
use crate::{
    containers::pieces::{Kind as Codec, Stream, place_in_file},
    error::Result,
    input::Input,
    output::Output,
};

/// Of the times of units.
pub(crate) const TIME_RATE: u64 = 90_000;
/// Every sample rate of the codecs divides it.
pub(crate) const TICKS: u64 = 28_224_000;
const TIME_MASK: u64 = (1 << 33) - 1;
/// More bytes of sound begin a new unit.
const USUAL_UNIT_BYTES: usize = 2800;
/// The length of a unit has 16 bits, with a part of its header.
const MOST_UNIT_BYTES: usize = 60_000;
const HEADER_BYTES: usize = 4;
/// How much earlier than its sound a packet comes when the file does not tell.
const USUAL_DELAY: u64 = TIME_RATE * 7 / 10;
const SOUND_STREAM: u8 = 0xc0;

/// Takes the frames of the new sound one by one, as if it were a bare file of them.
pub(crate) struct TsWriter<'w, 'a> {
    out: Output<'w>,
    old: Input<'a>,
    file: TsFile,
    /// Frames that wait for others to share a unit with.
    unit: Vec<u8>,
    /// Ticks from the first frame, for the unit and for the next frame.
    unit_time: u64,
    time: u64,
    /// When the first frame is to be played.
    origin: u64,
    /// The next unit of the old sound.
    next_unit: usize,
    /// The next packet that is to be copied: the run and the place.
    next_run: usize,
    next_place: u64,
    counter: u8,
    /// Bytes of the sound so far.
    position: u64,
    /// Take the place of all other packets, and when they were written last.
    #[cfg(feature = "cut")]
    tables: Option<(Tables, Option<u64>)>,
    /// Numbers in a frame that is written already are not corrected, because players of streams do not read them.
    is_going_back: bool,
    /// 0 as long as no frame told it.
    latm_rate: u32,
}

/// Length of a frame in ticks. `last_rate` is the sample rate of AAC in LATM and of MLP, which not every frame tells.
#[cfg_attr(
    not(any(feature = "aac", all(feature = "truehd", feature = "mpegps"))),
    expect(unused_variables, clippy::needless_pass_by_ref_mut, reason = "only for AAC and MLP")
)]
pub(crate) fn duration_of(codec: Codec, frame: &[u8], last_rate: &mut u32) -> u64 {
    let (samples, rate) = match codec {
        #[cfg(feature = "mp3")]
        Codec::Mpeg => crate::codecs::mpeg::header::FrameHeader::parse(frame)
            .map(|header| (u64::from(header.samples()), header.sample_rate())),
        #[cfg(feature = "aac")]
        Codec::Adts => crate::codecs::aac::adts::AdtsHeader::parse(frame)
            .map(|header| (u64::from(header.samples()), header.sample_rate())),
        #[cfg(feature = "ac3")]
        Codec::Ac3 => crate::codecs::ac3::header::FrameHeader::parse(frame)
            .map(|header| (header.samples() as u64, header.sample_rate)),
        #[cfg(feature = "dts")]
        Codec::Dts => crate::containers::dts::length_of(frame),
        #[cfg(feature = "aac")]
        Codec::Latm => {
            *last_rate = latm::rate_of(frame).unwrap_or(*last_rate);
            Some((latm::SAMPLES.into(), *last_rate))
        }
        #[cfg(feature = "opus")]
        Codec::Opus(_) => {
            super::opus::samples_of(frame).map(|samples| (samples.into(), crate::codecs::opus::SAMPLE_RATE))
        }
        #[cfg(not(feature = "opus"))]
        Codec::Opus(_) => None,
        #[cfg(all(feature = "truehd", feature = "mpegps"))]
        Codec::TrueHd => {
            use crate::codecs::truehd::{MajorSync, unit_samples};
            *last_rate = MajorSync::parse(frame).map_or(*last_rate, |sync| sync.sample_rate);
            Some((unit_samples(*last_rate) as u64, *last_rate))
        }
        Codec::BluRayPcm => super::pcm_frames::length_of::<super::blu_ray::BluRay>(frame),
        Codec::StudioPcm => super::pcm_frames::length_of::<super::studio::Studio>(frame),
        #[cfg(not(all(
            feature = "mp3",
            feature = "aac",
            feature = "ac3",
            feature = "dts",
            any(feature = "truehd", not(feature = "mpegps"))
        )))]
        _ => {
            let _ = frame;
            None::<(u64, u32)>
        }
    }
    .unwrap_or((0, 1));
    samples * TICKS / u64::from(rate.max(1))
}

impl<'w, 'a> TsWriter<'w, 'a> {
    /// `first` is the place of the first frame in the old sound.
    pub(crate) fn new(out: Output<'w>, old: Input<'a>, file: TsFile, first: u64) -> Self {
        let units = &file.units;
        let index = units.partition_point(|unit| unit.place <= first);
        let unit = index.checked_sub(1).and_then(|index| units.get(index));
        let origin = unit.or_else(|| units.first()).map_or(USUAL_DELAY, |unit| unit.time);
        Self {
            out,
            old,
            unit: Vec::new(),
            unit_time: 0,
            time: 0,
            origin,
            next_unit: 0,
            next_run: 0,
            next_place: file.found.runs.first().map_or(0, |run| run.start),
            counter: 0,
            position: 0,
            #[cfg(feature = "cut")]
            tables: None,
            is_going_back: false,
            latm_rate: 0,
            file,
        }
    }

    /// For a file that has nothing but sound.
    #[cfg(feature = "cut")]
    pub(crate) fn with_one(out: Output<'w>, old: Input<'a>, mut file: TsFile) -> Result<Self> {
        let table = file.found.own_table.as_deref();
        let tables = file
            .found
            .program
            .zip(table)
            .and_then(|(program, table)| Tables::new(program, table));
        let tables = tables.ok_or_else(|| Error::unsupported("cutting MPEG-TS with a long table of streams"))?;
        file.found.clock_pid = Some(file.pid);
        Ok(Self {
            tables: Some((tables, None)),
            ..Self::new(out, old, file, 0)
        })
    }

    pub(crate) fn finish(mut self) -> Result<()> {
        self.end_unit()?;
        #[cfg(feature = "cut")]
        if self.tables.is_some() {
            return self.out.flush();
        }
        self.copy_others(u64::MAX)?;
        self.out.flush()
    }

    fn add_frame(&mut self, frame: &[u8]) -> Result<()> {
        let is_full = self.unit.len() + frame.len() > USUAL_UNIT_BYTES;
        if is_full
            || matches!(
                self.file.codec,
                Codec::Ac3 | Codec::Dts | Codec::BluRayPcm | Codec::StudioPcm
            )
        {
            self.end_unit()?;
        }
        if self.unit.is_empty() {
            self.unit_time = self.time;
        }
        for piece in frame.chunks(MOST_UNIT_BYTES) {
            if self.unit.len() + piece.len() > MOST_UNIT_BYTES {
                self.end_unit()?;
            }
            self.unit.extend_from_slice(piece);
        }
        self.time += duration_of(self.file.codec, frame, &mut self.latm_rate);
        Ok(())
    }

    /// The first tables, when the sound of the old file begins in front of them.
    pub(crate) fn copy_late_tables(&mut self) -> Result<()> {
        if !self.file.found.has_early_packets {
            return Ok(());
        }
        for place in self.file.found.tables.into_iter().flatten() {
            self.copy_packet(place)?;
        }
        Ok(())
    }

    /// Copies a packet when it is not one of the sound.
    fn copy_packet(&mut self, place: u64) -> Result<()> {
        // What precedes a packet belongs to it, the checksum behind it does not fit any more.
        let before = self.file.layout.start;
        let packet = self.old.up_to(place - before as u64, before + PACKET_BYTES)?;
        if let Some(&[SYNC, high, low]) = packet.get(before..).and_then(|packet| packet.first_chunk())
            && packet.len() == before + PACKET_BYTES
            && u16::from_be_bytes([high & 0x1f, low]) != self.file.pid
        {
            self.out.write(packet)?;
        }
        Ok(())
    }

    /// Copies packets of other streams from the old file up to a place.
    fn copy_others(&mut self, end: u64) -> Result<()> {
        while let Some(run) = self.file.found.runs.get(self.next_run) {
            let run_end = run.end;
            while self.next_place < run_end {
                if self.next_place >= end {
                    return Ok(());
                }
                self.copy_packet(self.next_place)?;
                self.next_place += self.file.layout.stride as u64;
                self.old.control().report(self.next_place, self.old.size());
            }
            self.next_run += 1;
            if let Some(next) = self.file.found.runs.get(self.next_run) {
                self.next_place = next.start;
            }
        }
        Ok(())
    }

    /// Where the old file had the sound for a time, given from the first frame.
    fn old_place(&mut self, time: u64) -> u64 {
        let units = &self.file.units;
        // The tables have to precede the first unit in any case.
        let mut place = 0;
        while let Some(unit) = units.get(self.next_unit) {
            let from_origin = unit.time.wrapping_sub(self.origin) & TIME_MASK;
            // A time in front of the first one, or a wrong one, counts as passed.
            if from_origin > time && from_origin <= TIME_MASK / 2 {
                break;
            }
            place = unit.place;
            self.next_unit += 1;
        }
        place_in_file(&self.file.pieces, place)
    }

    fn end_unit(&mut self) -> Result<()> {
        if self.unit.is_empty() {
            return Ok(());
        }
        let time = (u128::from(self.unit_time) * u128::from(TIME_RATE) / u128::from(TICKS)) as u64;
        self.write_others(time)?;
        let time = self.origin.wrapping_add(time) & TIME_MASK;
        let sound = core::mem::take(&mut self.unit);
        let unit = [&self.unit_header(time, sound.len())[..], &sound].concat();
        let clock = time.wrapping_sub(self.delay()) & TIME_MASK;
        let mut rest = &unit[..];
        let mut is_first = true;
        while !rest.is_empty() {
            let own_clock = (is_first && self.file.found.clock_pid == Some(self.file.pid)).then_some(clock);
            let (packet, left) = self.packet(rest, is_first, own_clock);
            self.write_packet(&packet, clock)?;
            rest = left;
            is_first = false;
        }
        self.unit = sound;
        self.unit.clear();
        Ok(())
    }

    /// How much earlier than its sound a packet comes.
    fn delay(&self) -> u64 {
        let delay = self
            .file
            .found
            .clock
            .map_or(USUAL_DELAY, |clock| self.origin.wrapping_sub(clock) & TIME_MASK);
        // A clock behind the sound is a wrong one.
        if delay > TIME_MASK / 2 { USUAL_DELAY } else { delay }
    }

    /// Writes what stands in front of the sound for a time, given from the first frame.
    #[cfg(not(feature = "cut"))]
    fn write_others(&mut self, time: u64) -> Result<()> {
        let place = self.old_place(time);
        self.copy_others(place)
    }

    /// Writes what stands in front of the sound for a time, given from the first frame.
    #[cfg(feature = "cut")]
    fn write_others(&mut self, time: u64) -> Result<()> {
        /// Players that begin in the middle need them.
        const TABLE_DISTANCE: u64 = TIME_RATE / 5;
        let Some((tables, last)) = &mut self.tables else {
            let place = self.old_place(time);
            return self.copy_others(place);
        };
        if last.is_some_and(|last| time - last < TABLE_DISTANCE) {
            return Ok(());
        }
        *last = Some(time);
        let packets = tables.repeat();
        let arrival = self.origin.wrapping_add(time).wrapping_sub(self.delay()) & TIME_MASK;
        for packet in packets {
            self.write_packet(&packet, arrival)?;
        }
        Ok(())
    }

    fn write_packet(&mut self, packet: &[u8], clock: u64) -> Result<()> {
        if self.file.layout.start > 0 {
            // The time of arrival in units of the fast clock, whose upper two bits allow copies.
            const FAST: u64 = 300;
            let arrival = (clock * FAST) as u32 & 0x3fff_ffff;
            self.out.write(&arrival.to_be_bytes())?;
        }
        self.out.write(packet)
    }

    fn unit_header(&self, time: u64, bytes: usize) -> [u8; 14] {
        const IS_ALIGNED: u8 = 0x84;
        const HAS_TIME: u8 = 0x80;
        const TIME_BYTES: u8 = 5;
        const TIME_MARK: u8 = 0x20;
        let id = self.file.found.stream_id.unwrap_or(SOUND_STREAM);
        let [high, low] = ((bytes + 3 + usize::from(TIME_BYTES)) as u16).to_be_bytes();
        let part = |shift: u32| (time >> shift) as u8;
        [
            0,
            0,
            1,
            id,
            high,
            low,
            IS_ALIGNED,
            HAS_TIME,
            TIME_BYTES,
            TIME_MARK | (part(30) & 7) << 1 | 1,
            part(22),
            part(14) | 1,
            part(7),
            part(0) << 1 | 1,
        ]
    }

    /// The next packet of a unit and what is left of it.
    fn packet<'u>(&mut self, unit: &'u [u8], is_first: bool, clock: Option<u64>) -> (Vec<u8>, &'u [u8]) {
        const STARTS_UNIT: u8 = 0x40;
        const HAS_SOUND: u8 = 0x10;
        const HAS_MORE: u8 = 0x20;
        const HAS_CLOCK: u8 = 0x10;
        const FILLER: u8 = 0xff;
        /// Bits between the two parts of the clock.
        const RESERVED: u8 = 0x7e;
        const ROOM: usize = PACKET_BYTES - HEADER_BYTES;
        // What stands in front of the sound: its own length, flags, the clock and filler.
        let mut more = clock.map_or_else(Vec::new, |clock| {
            let part = |shift: u32| (clock >> shift) as u8;
            let last = part(0) << 7 | RESERVED;
            vec![0, HAS_CLOCK, part(25), part(17), part(9), part(1), last, 0]
        });
        let bytes = unit.len().min(ROOM - more.len());
        if more.is_empty() {
            more.extend((bytes < ROOM).then_some(0));
            more.extend((bytes + 1 < ROOM).then_some(0));
        }
        more.resize(ROOM - bytes, FILLER);
        let len = more.len().saturating_sub(1) as u8;
        if let Some(first) = more.first_mut() {
            *first = len;
        }
        let [high, low] = self.file.pid.to_be_bytes();
        let flags = HAS_SOUND | if more.is_empty() { 0 } else { HAS_MORE } | self.counter;
        self.counter = (self.counter + 1) & 0x0f;
        let start = if is_first { STARTS_UNIT } else { 0 };
        let (now, left) = unit.split_at(bytes);
        ([&[SYNC, start | high, low, flags], &more[..], now].concat(), left)
    }
}

impl Write for TsWriter<'_, '_> {
    fn write(&mut self, frame: &[u8]) -> io::Result<usize> {
        if !self.is_going_back && !frame.is_empty() {
            self.position += frame.len() as u64;
            self.add_frame(frame).map_err(io::Error::other)?;
        }
        Ok(frame.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Seek for TsWriter<'_, '_> {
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

impl TsFile {
    /// The sound as a bare file.
    pub(crate) fn sound<'a>(&self, input: Input<'a>) -> Input<'a> {
        let (pieces, units) = (Arc::clone(&self.pieces), Arc::clone(&self.units));
        Stream::new(input, pieces, self.found.size, units).into_input()
    }

    pub(crate) const fn codec(&self) -> Codec {
        self.codec
    }

    /// Whether other streams would lose their place in time when the sound gets shorter.
    pub(crate) const fn has_others(&self) -> bool {
        self.found.has_others
    }

    /// Tells places in the file for those in the sound.
    pub(crate) fn places(&self) -> impl Fn(u64) -> u64 + use<> {
        let pieces = Arc::clone(&self.pieces);
        move |offset| place_in_file(&pieces, offset)
    }
}
