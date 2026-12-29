//! MPEG-TS, as in broadcasts and HLS: packets of 188 bytes that several streams share. The streams of sound of the first program with any are put together again and read like a bare file of its codec.

pub(super) mod blu_ray;
mod clock;
mod estimate;
#[cfg(all(feature = "repair", any(feature = "aac", feature = "opus", feature = "pcm")))]
mod framing;
mod layout;
#[cfg(feature = "std")]
mod live;
#[cfg(feature = "opus")]
pub(super) mod opus;
mod pcm_frames;
mod private;
mod rest;
mod streams;
pub(super) mod studio;
#[cfg(feature = "cut")]
mod tables;
mod unnamed;
#[cfg(feature = "repair")]
mod writer;

use alloc::{boxed::Box, format, sync::Arc, vec::Vec};
use core::ops::Range;

#[cfg(all(feature = "repair", any(feature = "aac", feature = "opus", feature = "pcm")))]
pub(crate) use self::framing::Framing;
pub(super) use self::rest::{begins_with_table, find_lost_start, has_packets};
#[cfg(feature = "repair")]
pub(crate) use self::writer::TsWriter;
#[cfg(all(feature = "repair", feature = "mpegps"))]
pub(crate) use self::writer::{TICKS, TIME_RATE, duration_of};
use self::{
    estimate::Estimate,
    layout::{LONGEST_STRIDE, Layout, PACKET_BYTES, RTP_HEADER_BYTES, SURE_PACKETS, SYNC, is_rtp_header},
    rest::walk_from_start,
    streams::{Kind, has_others, language_of, others_beside, programs_of, sound_of},
    unnamed::Unnamed,
};
#[cfg(feature = "std")]
use super::several::open_streams;
#[cfg(feature = "cut")]
use super::several::stream_beside;
use super::{
    ContainerFormat, Demuxer,
    described::Described,
    pieces::{self, Kind as Codec, Piece, Pieces, Stream},
};
use crate::{
    control::{LongList, Stage},
    error::{Error, Result},
    input::{Input, ToldTime},
    media::TrackLabel,
    problem::{Problem, Problems},
};

const NO_KNOWN_SOUND: &str = "MPEG-TS without known sound";
const TABLE_OF_PROGRAMS: u16 = 0;
const TABLE_OF_SERVICES: u16 = 0x11;
/// Below are only tables, above only filler.
const PIDS_OF_STREAMS: Range<u16> = 0x20..0x1fff;
const READ_PACKETS: usize = 512;

pub(super) fn is_start(start: &[u8]) -> bool {
    Layout::find(start).is_some()
}

/// One packet without its header.
struct Payload<'a> {
    pid: u16,
    starts_unit: bool,
    is_scrambled: bool,
    counter: u8,
    may_jump: bool,
    data: &'a [u8],
}

impl<'a> Payload<'a> {
    fn parse(packet: &'a [u8]) -> Option<Self> {
        let (&[SYNC, first, second, flags], rest) = packet.split_first_chunk::<4>()? else {
            return None;
        };
        let has_error = first & 0x80 != 0;
        let (has_adaptation, has_payload) = (flags & 0x20 != 0, flags & 0x10 != 0);
        let mut may_jump = false;
        let data = if has_adaptation {
            let (&len, others) = rest.split_first()?;
            may_jump = len > 0 && others.first()? & 0x80 != 0;
            others.get(usize::from(len)..)?
        } else {
            rest
        };
        (has_payload && !has_error).then_some(Self {
            pid: u16::from_be_bytes([first & 0x1f, second]),
            starts_unit: first & 0x40 != 0,
            is_scrambled: flags & 0xc0 != 0,
            counter: flags & 0x0f,
            may_jump,
            data,
        })
    }

    /// The section that begins in this packet, as far as it is in it, without the checksum.
    fn section(&self) -> Option<&'a [u8]> {
        const CHECKSUM_BYTES: usize = 4;
        if !self.starts_unit {
            return None;
        }
        let (&skip, rest) = self.data.split_first()?;
        let section = rest.get(usize::from(skip)..)?;
        let &[_, high, low] = section.first_chunk::<3>()?;
        let len = usize::from(u16::from_be_bytes([high & 0x0f, low]));
        let body = section.get(3..)?;
        Some(body.get(..len.checked_sub(CHECKSUM_BYTES)?).unwrap_or(body))
    }
}

/// A time of 33 bits in units of 1/90 000 s, which ends in the middle of 5 bytes with marks between its parts.
pub(super) fn time_of_unit(bytes: [u8; 5]) -> u64 {
    let [b0, b1, b2, b3, b4] = bytes.map(u64::from);
    (b0 >> 1 & 7) << 30 | b1 << 22 | (b2 >> 1) << 15 | b3 << 7 | b4 >> 1
}

/// The clock that a packet carries for the players, in the same units.
fn clock_of(packet: &[u8]) -> Option<u64> {
    let &[_, _, _, flags, len, more, b0, b1, b2, b3, b4] = packet.first_chunk()?;
    let has_clock = flags & 0x20 != 0 && len > 6 && more & 0x10 != 0;
    let bytes = [b0, b1, b2, b3, b4].map(u64::from);
    let time = bytes.into_iter().fold(0, |time, byte| time << 8 | byte) >> 7;
    has_clock.then_some(time)
}

/// What the walk through the file finds.
#[derive(Default)]
struct Found {
    /// Of all programs, until one with sound is found.
    programs: Vec<u16>,
    program: Option<u16>,
    sound: Option<(u16, Kind)>,
    /// Only a few bytes of private data told the codec.
    is_guess: bool,
    language: Option<[u8; 3]>,
    /// The same of the other streams of sound of the program.
    others: Vec<Self>,
    pieces: Pieces,
    size: u64,
    /// Where the units of the sound begin, and when they are to be played.
    units: LongList<ToldTime>,
    /// The kind of the stream that the first unit tells.
    stream_id: Option<u8>,
    /// Packets that follow each other without damage.
    runs: Vec<Range<u64>>,
    /// The table of the streams names other ones as well.
    has_others: bool,
    /// Packets that may be sound stand in front of the first tables.
    has_early_packets: bool,
    /// Streams that may be sound, as long as no table was found.
    unnamed: Vec<Unnamed>,
    /// The table of the streams with nothing but the sound, when it could be made from the old one.
    #[cfg(feature = "cut")]
    own_table: Option<Vec<u8>>,
    /// The packets that carry the clock.
    clock_pid: Option<u16>,
    /// The first clock in the packets of the sound.
    clock: Option<u64>,
    counter: Option<u8>,
    /// Joined files begin with their tables again, and their counters start anew.
    has_new_table: bool,
    /// Packets are missing since the last unit with a time.
    has_loss: bool,
    /// Bytes of the header of a unit that lie in later packets.
    header_left: usize,
    problems: Problems,
    /// The file ends inside of a packet.
    is_cut_off: bool,
    /// The sound is of no use up to the start of a unit.
    waits_for_unit: bool,
    /// Where the first tables of the programs and of the streams are.
    #[cfg(feature = "repair")]
    tables: [Option<u64>; 2],
}

impl Found {
    fn with_sound(pid: u16, kind: Kind) -> Self {
        Self {
            sound: Some((pid, kind)),
            waits_for_unit: true,
            ..Self::default()
        }
    }

    /// For another part of the same file.
    fn same_sound(&self) -> Self {
        Self {
            programs: self.programs.clone(),
            program: self.program,
            sound: self.sound,
            is_guess: self.is_guess,
            others: self.others.iter().map(Self::same_sound).collect(),
            ..Self::default()
        }
    }

    fn pid(&self) -> Option<u16> {
        self.sound.map(|(pid, _)| pid)
    }

    fn add(&mut self, packet: &[u8], offset: u64) -> Result<()> {
        let Some(payload) = Payload::parse(packet) else {
            return Ok(());
        };
        if payload.pid == TABLE_OF_PROGRAMS {
            self.has_new_table = true;
            self.others.iter_mut().for_each(|other| other.has_new_table = true);
            if self.programs.is_empty() {
                self.programs = payload.section().map(programs_of).unwrap_or_default();
                #[cfg(feature = "repair")]
                {
                    self.tables[0] = Some(offset);
                }
            }
        } else if self.sound.is_none() && self.programs.contains(&payload.pid) {
            if let Some(section) = payload.section() {
                self.program = Some(payload.pid);
                #[cfg(feature = "repair")]
                {
                    self.tables[1] = Some(offset);
                }
                self.sound = sound_of(section);
                self.language = self.sound.and_then(|(pid, _)| language_of(section, pid));
                self.has_others = has_others(section);
                // Reading several streams of one source needs a lock, which only the standard library has.
                if let Some((first, _)) = self.sound.filter(|_| cfg!(feature = "std")) {
                    let others = others_beside(section, first).into_iter().map(|sound| Self {
                        sound: Some(sound),
                        language: language_of(section, sound.0),
                        ..Self::default()
                    });
                    self.others = others.collect();
                }
                #[cfg(feature = "cut")]
                {
                    let table_of = |sound: Option<(u16, Kind)>| tables::single_stream(section, sound?.0);
                    self.own_table = table_of(self.sound);
                    for other in &mut self.others {
                        other.program = self.program;
                        other.own_table = table_of(other.sound);
                    }
                }
                self.clock_pid = section
                    .get(5..)
                    .and_then(|pid| pid.first_chunk())
                    .map(|&[high, low]| u16::from_be_bytes([high & 0x1f, low]));
            }
        } else if let Some((pid, _)) = self.sound
            && pid == payload.pid
        {
            if payload.is_scrambled {
                return Err(Error::unsupported("scrambled MPEG-TS"));
            }
            self.clock = self.clock.or_else(|| clock_of(packet));
            let in_packet = packet.len() - payload.data.len();
            self.add_sound(&payload, offset + in_packet as u64);
        } else if self.sound.is_none() {
            self.has_early_packets |= PIDS_OF_STREAMS.contains(&payload.pid);
            unnamed::note(&mut self.unnamed, &payload, offset);
        } else {
            let is_same = |other: &Self| other.pid() == Some(payload.pid);
            if payload.is_scrambled {
                self.others.retain(|other| !is_same(other));
            } else if let Some(other) = self.others.iter_mut().find(|other| is_same(other)) {
                let in_packet = packet.len() - payload.data.len();
                other.add_sound(&payload, offset + in_packet as u64);
            }
        }
        Ok(())
    }

    fn add_sound(&mut self, payload: &Payload<'_>, offset: u64) {
        const UNIT_START: [u8; 3] = [0, 0, 1];
        const HEADER_BYTES: usize = 9;
        self.waits_for_unit &= !payload.starts_unit;
        if self.waits_for_unit {
            return;
        }
        if let Some(last) = self.counter.replace(payload.counter) {
            if last == payload.counter && !payload.starts_unit {
                // Any packet may be sent twice.
                return;
            }
            let is_joined = payload.starts_unit && self.has_new_table;
            let has_jump = (last + 1) & 0x0f != payload.counter && !payload.may_jump;
            // Tables are repeated within a file as well. There only the times of the units tell whether something is missing, and a joined file mostly begins with the counter 0.
            self.has_loss |= has_jump && !(is_joined && payload.counter == 0);
            if has_jump && !is_joined {
                let error = Error::damaged("packets of the sound are missing", offset);
                self.problems.push(Problem::of_container(&error));
            }
        }
        self.has_new_table = false;
        if payload.starts_unit {
            self.header_left = match payload.data.first_chunk::<HEADER_BYTES>() {
                Some(header) if header.starts_with(&UNIT_START) => {
                    self.stream_id.get_or_insert(header[3]);
                    let has_time = header[7] & 0x80 != 0 && header[8] >= 5;
                    let time = payload.data.get(HEADER_BYTES..).and_then(|rest| rest.first_chunk());
                    if let Some(&time) = time.filter(|_| has_time) {
                        self.units.push(ToldTime {
                            place: self.size,
                            time: time_of_unit(time),
                            is_behind_loss: core::mem::take(&mut self.has_loss),
                            bytes_per_second: 0,
                        });
                    }
                    HEADER_BYTES + usize::from(header[8])
                }
                _ => {
                    let error = Error::damaged("a unit of MPEG-TS has no header", offset);
                    self.problems.push(Problem::of_container(&error));
                    payload.data.len()
                }
            };
        }
        let skipped = self.header_left.min(payload.data.len());
        if payload.starts_unit
            && let Some((pid, Kind::Private)) = self.sound
            && let Some(codec) = private::codec_of(payload.data.get(skipped..).unwrap_or_default())
        {
            self.sound = Some((pid, Kind::Known(codec)));
            self.is_guess = true;
        }
        self.header_left -= skipped;
        let bytes = payload.data.len() - skipped;
        if bytes > 0 {
            self.pieces.push(Piece {
                in_stream: self.size,
                in_file: offset + skipped as u64,
            });
            self.size += bytes as u64;
        }
    }
}

/// Reads some packets from `offset` on and tells where to go on, `None` at the end of the file, which is `size`.
fn step(
    input: &mut Input<'_>,
    found: &mut Found,
    offset: u64,
    size: u64,
    (layout, packets): (Layout, usize),
) -> Result<Option<u64>> {
    let wanted = if layout.has_rtp {
        layout.group_bytes()
    } else {
        layout.stride * packets
    };
    let len = (size - offset).min(wanted as u64);
    let mut offset = offset;
    let mut data = input.up_to(offset, len as usize)?;
    if data.is_empty() {
        return Ok(None);
    }
    if layout.has_rtp
        && is_rtp_header(data)
        && let Some(packets) = data.get(RTP_HEADER_BYTES..).filter(|packets| !packets.is_empty())
    {
        data = packets;
        offset += RTP_HEADER_BYTES as u64;
    }
    let mut done = 0;
    while let Some(packet) = data.get(done..done + PACKET_BYTES) {
        if packet.first() != Some(&SYNC) {
            break;
        }
        found.add(packet, offset + done as u64)?;
        done += layout.stride;
    }
    let place = offset + done as u64;
    match found.runs.last_mut() {
        Some(run) if run.end == offset => run.end = place,
        _ if done > 0 => found.runs.push(offset..place),
        _ => {}
    }
    let Some(rest) = data.get(done..).filter(|rest| !rest.is_empty()) else {
        return Ok(Some(place));
    };
    if rest.first() == Some(&SYNC) {
        if rest.len() < PACKET_BYTES && (done == 0 || place + rest.len() as u64 >= size) {
            let error = Error::truncated("the file ends in a packet of MPEG-TS", place + rest.len() as u64);
            found.problems.push(Problem::of_container(&error));
            found.is_cut_off = true;
            return Ok(None);
        }
        return Ok(Some(place));
    }
    if layout.has_rtp && done > 0 && is_rtp_header(rest) {
        return Ok(Some(place));
    }
    let next = (1..rest.len()).find(|&next| {
        let sync = |place: usize| rest.get(place).is_none_or(|&byte| byte == SYNC);
        rest.get(next) == Some(&SYNC) && sync(next + layout.stride) && sync(next + 2 * layout.stride)
    });
    let error = Error::damaged("no packet of MPEG-TS where one should be", place);
    found.problems.push(Problem::of_container(&error));
    Ok(Some(place + next.unwrap_or(rest.len()) as u64))
}

/// Walks over all packets of a part of the file, also behind damage. It begins with a packet and ends behind one or with the file.
fn walk(input: &mut Input<'_>, mut found: Found, part: Range<u64>, layout: Layout) -> Result<Found> {
    let mut offset = part.start;
    while offset < part.end {
        input.control().report_in(Stage::Opening, offset, input.size());
        match step(input, &mut found, offset, part.end, (layout, READ_PACKETS))? {
            Some(next) => offset = next,
            None => break,
        }
    }
    Ok(found)
}

/// Private data may just begin like the header of a frame, as FLAC does, so sound without frames is no damage there.
fn doubted(error: Error, is_guess: bool) -> Error {
    if is_guess && error.is_damage() {
        Error::unsupported(NO_KNOWN_SOUND)
    } else {
        error
    }
}

/// Everything about the sound of a file but the sound itself.
pub(crate) struct TsFile {
    layout: Layout,
    codec: Codec,
    #[cfg_attr(not(feature = "repair"), expect(dead_code, reason = "only for writing a new file"))]
    pid: u16,
    found: Found,
    pieces: Arc<Pieces>,
    units: Arc<LongList<ToldTime>>,
}

impl TsFile {
    pub(crate) fn read(input: &mut Input<'_>, start: u64) -> Result<Self> {
        let layout = Layout::find(input.up_to(start, SURE_PACKETS * LONGEST_STRIDE)?)
            .ok_or_else(|| Error::damaged("no packets of MPEG-TS", start))?;
        let part = start + layout.start as u64..input.size();
        Self::new(walk_from_start(input, part, layout)?, layout)
    }

    fn new(mut found: Found, layout: Layout) -> Result<Self> {
        let (pid, codec) = match found.sound {
            Some((_, Kind::Known(_) | Kind::Private)) if found.size == 0 => {
                return Err(Error::unsupported("MPEG-TS without packets of its sound"));
            }
            Some((pid, Kind::Known(codec))) => (pid, codec),
            Some((_, Kind::Other(name))) => return Err(Error::unsupported(format!("{name} in MPEG-TS"))),
            Some((_, Kind::Private)) | None => return Err(Error::unsupported(NO_KNOWN_SOUND)),
        };
        let pieces = Arc::new(core::mem::take(&mut found.pieces));
        let units = Arc::new(core::mem::take(&mut found.units));
        Ok(Self {
            layout,
            codec,
            pid,
            found,
            pieces,
            units,
        })
    }

    fn open(self, input: Input<'_>) -> Result<Box<dyn Demuxer + '_>> {
        #[cfg(feature = "std")]
        return self.open_all(input);
        #[cfg(not(feature = "std"))]
        self.open_first(input)
    }

    /// With one of the streams of sound as if it were the first one.
    #[cfg(feature = "cut")]
    pub(crate) fn read_track(input: &mut Input<'_>, start: u64, track: u32) -> Result<Self> {
        let mut file = Self::read(input, start)?;
        if track == 0 {
            return Ok(file);
        }
        stream_beside(input, file.take_others(), track, |input, file| {
            pieces::open_stream(file.codec, file.sound(input)).map(drop)
        })
    }

    /// The other streams of sound that have any.
    #[cfg(feature = "std")]
    fn take_others(&mut self) -> Vec<Self> {
        let layout = self.layout;
        let others = core::mem::take(&mut self.found.others).into_iter();
        let is_cut_off = self.found.is_cut_off;
        let others = others.filter(|found| found.size > 0);
        let others = others.map(|found| Found { is_cut_off, ..found });
        others.filter_map(|found| Self::new(found, layout).ok()).collect()
    }

    #[cfg(feature = "std")]
    fn open_all(mut self, input: Input<'_>) -> Result<Box<dyn Demuxer + '_>> {
        let others = self.take_others();
        open_streams(input, self, others, |input, file| file.open_first(input))
    }

    fn open_first(self, input: Input<'_>) -> Result<Box<dyn Demuxer + '_>> {
        let stream = Stream::new(input, self.pieces, self.found.size, self.units);
        // Receivers stop recording wherever a packet ends.
        let stream = stream.ending_anywhere(!self.found.is_cut_off);
        let is_guess = self.found.is_guess;
        let demuxer = pieces::open(stream, (ContainerFormat::MpegTs, self.codec), self.found.problems)
            .map_err(|error| doubted(error, is_guess))?;
        let Some(language) = self.found.language else {
            return Ok(demuxer);
        };
        let label = TrackLabel {
            is_default: None,
            ..TrackLabel::new(&language, &[], false)
        };
        Ok(Described::labelled(demuxer, &label))
    }
}

/// `problem` is what is known already.
pub(super) fn open<'a>(mut input: Input<'a>, start: u64, problem: Option<Problem>) -> Result<Box<dyn Demuxer + 'a>> {
    if input.is_endless() {
        #[cfg(feature = "std")]
        return live::open(input, start);
        #[cfg(not(feature = "std"))]
        return Err(Error::unsupported(
            "MPEG-TS from a stream whose end is not known in a build without std",
        ));
    }
    if problem.is_none()
        && input.may_estimate(input.size().saturating_sub(start))
        && let Some(layout) = Layout::find(input.up_to(start, SURE_PACKETS * LONGEST_STRIDE)?)
        && let Some(estimate) = Estimate::new(&mut input, start, layout)?
    {
        input.note_estimate();
        return estimate.open(input);
    }
    let mut file = TsFile::read(&mut input, start)?;
    if let Some(problem) = problem {
        file.found.problems.push(problem);
    }
    file.open(input)
}
