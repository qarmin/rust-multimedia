//! MPEG-TS, as in broadcasts and HLS: packets of 188 bytes that several streams share. The first stream of sound is put together again and read like a bare file of its codec.

#[cfg(feature = "repair")]
mod writer;

use std::{ops::Range, sync::Arc};

#[cfg(feature = "repair")]
pub(crate) use self::writer::TsWriter;
use super::{
    ContainerFormat, Demuxer,
    pieces::{self, Kind as Codec, Piece, Pieces, Stream},
};
use crate::{
    control::{LongList, Stage},
    error::{Error, Result},
    input::{Input, ToldTime},
    problem::{Problem, Problems},
};

const SYNC: u8 = 0x47;
const PACKET_BYTES: usize = 188;
/// Packets of Blu-ray and cameras begin with a time of 4 bytes, those of some receivers end with 16 bytes for correction.
const LAYOUTS: [Layout; 3] = [
    Layout { stride: 188, start: 0 },
    Layout { stride: 192, start: 4 },
    Layout { stride: 204, start: 0 },
];
/// Packets that have to follow each other when a file is recognized.
const SURE_PACKETS: usize = 5;
const TABLE_OF_PROGRAMS: u16 = 0;
const TABLE_OF_SERVICES: u16 = 0x11;
const READ_PACKETS: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Layout {
    stride: usize,
    start: usize,
}

impl Layout {
    fn find(start: &[u8]) -> Option<Self> {
        LAYOUTS.into_iter().find(|layout| {
            let syncs = start
                .iter()
                .skip(layout.start)
                .step_by(layout.stride)
                .take(SURE_PACKETS);
            start.len() >= layout.stride * 2 && syncs.copied().all(|byte| byte == SYNC)
        })
    }
}

pub(super) fn is_start(start: &[u8]) -> bool {
    Layout::find(start).is_some()
}

/// The first whole packet of a file that begins in the middle of one. A loss of whole packets cannot be told from a recording that began later.
pub(super) fn find_lost_start(input: &mut Input<'_>, start: u64) -> Result<Option<u64>> {
    /// More than for a file that begins with a packet, because many places are tried.
    const CHAIN: usize = 8;
    /// Every packet has at least one of a body and an adaptation field.
    const HAS_ANYTHING: u8 = 0x30;
    let longest = LAYOUTS.iter().map(|layout| layout.stride).max().unwrap_or(0);
    let data = input.up_to(start, (CHAIN + 2) * longest)?;
    let is_packet = |packet: &[u8]| matches!(packet, [SYNC, _, _, flags, ..] if flags & HAS_ANYTHING != 0);
    let found = LAYOUTS.into_iter().find_map(|Layout { stride, start: skipped }| {
        let mut places = (1..stride).map(|place| (place, skipped));
        places.find(|&(place, _)| {
            let packets = (0..CHAIN).map(|index| data.get(place + skipped + index * stride..));
            packets.into_iter().all(|packet| packet.is_some_and(is_packet))
        })
    });
    let Some((place, skipped)) = found else {
        return Ok(None);
    };
    // Whole files begin with their tables, so this one stands behind something else.
    let first = data.get(place + skipped..).and_then(Payload::parse);
    let is_table = first.is_some_and(|packet| [TABLE_OF_PROGRAMS, TABLE_OF_SERVICES].contains(&packet.pid));
    Ok((!is_table).then_some(start + place as u64))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Known(Codec),
    Other(&'static str),
}

impl Kind {
    /// `descriptors` tell what private data are.
    fn new(stream_type: u8, descriptors: &[u8]) -> Option<Self> {
        const AC3: u8 = 0x6a;
        const EAC3: u8 = 0x7a;
        const DTS: u8 = 0x7b;
        let has = |wanted: u8| {
            let mut rest = descriptors;
            while let [tag, len, others @ ..] = rest {
                if *tag == wanted {
                    return true;
                }
                rest = others.get(usize::from(*len)..).unwrap_or_default();
            }
            false
        };
        Some(match stream_type {
            0x03 | 0x04 => Self::Known(Codec::Mpeg),
            0x0f => Self::Known(Codec::Adts),
            0x11 => Self::Other("AAC in LATM"),
            0x81 | 0x87 => Self::Known(Codec::Ac3),
            0x82 | 0x85 | 0x86 => Self::Other("DTS"),
            0x83 => Self::Other("TrueHD"),
            0x06 if has(AC3) || has(EAC3) => Self::Known(Codec::Ac3),
            0x06 if has(DTS) => Self::Other("DTS"),
            _ => return None,
        })
    }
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

/// The packets that hold the table of the streams.
fn program_of(section: &[u8]) -> Option<u16> {
    let (programs, _) = section.get(5..)?.as_chunks::<4>();
    let first = programs.iter().find(|program| program[..2] != [0, 0])?;
    Some(u16::from_be_bytes([first[2] & 0x1f, first[3]]))
}

/// The first stream of sound of a program that can be read, or else the first one.
fn sound_of(section: &[u8]) -> Option<(u16, Kind)> {
    let &[high, low] = section.get(7..)?.first_chunk::<2>()?;
    let len = usize::from(u16::from_be_bytes([high & 0x0f, low]));
    let mut rest = section.get(9 + len..)?;
    let mut found: Option<(u16, Kind)> = None;
    while let Some((&[kind, high, low, len_high, len_low], others)) = rest.split_first_chunk::<5>() {
        let len = usize::from(u16::from_be_bytes([len_high & 0x0f, len_low]));
        let descriptors = others.get(..len).unwrap_or(others);
        if let Some(kind) = Kind::new(kind, descriptors) {
            let stream = (u16::from_be_bytes([high & 0x1f, low]), kind);
            if !matches!(kind, Kind::Other(_)) {
                return Some(stream);
            }
            found.get_or_insert(stream);
        }
        rest = others.get(len..).unwrap_or_default();
    }
    found
}

/// A time of 33 bits in units of 1/90 000 s, which ends in the middle of 5 bytes with marks between its parts.
fn time_of_unit(bytes: [u8; 5]) -> u64 {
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
    program: Option<u16>,
    sound: Option<(u16, Kind)>,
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
}

impl Found {
    fn add(&mut self, packet: &[u8], offset: u64) -> Result<()> {
        let Some(payload) = Payload::parse(packet) else {
            return Ok(());
        };
        if payload.pid == TABLE_OF_PROGRAMS {
            self.has_new_table = true;
            if self.program.is_none() {
                self.program = payload.section().and_then(program_of);
            }
        } else if Some(payload.pid) == self.program && self.sound.is_none() {
            if let Some(section) = payload.section() {
                self.sound = sound_of(section);
                self.has_others = has_others(section);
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
        }
        Ok(())
    }

    fn add_sound(&mut self, payload: &Payload<'_>, offset: u64) {
        const UNIT_START: [u8; 3] = [0, 0, 1];
        const HEADER_BYTES: usize = 9;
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
                            is_behind_loss: std::mem::take(&mut self.has_loss),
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

/// Whether a program has more than one stream.
fn has_others(section: &[u8]) -> bool {
    const ENTRY_BYTES: usize = 5;
    let len_at = |place: usize| {
        let bytes = section.get(place..)?.first_chunk::<2>()?;
        Some(usize::from(u16::from_be_bytes([bytes[0] & 0x0f, bytes[1]])))
    };
    let first = 9 + len_at(7).unwrap_or(0);
    let second = first + ENTRY_BYTES + len_at(first + 3).unwrap_or(0);
    section.len() >= second + ENTRY_BYTES
}

/// Walks over all packets, also behind damage.
fn walk(input: &mut Input<'_>, start: u64, layout: Layout) -> Result<Found> {
    let mut found = Found::default();
    let mut offset = start + layout.start as u64;
    let size = input.size();
    while offset < size {
        input.control().report_in(Stage::Opening, offset, size);
        let data = input.up_to(offset, layout.stride * READ_PACKETS)?;
        if data.is_empty() {
            break;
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
            offset = place;
            continue;
        };
        if rest.first() == Some(&SYNC) {
            if rest.len() < PACKET_BYTES && (done == 0 || place + rest.len() as u64 >= size) {
                let error = Error::truncated("the file ends in a packet of MPEG-TS", size);
                found.problems.push(Problem::of_container(&error));
                break;
            }
            offset = place;
            continue;
        }
        let next = (1..rest.len()).find(|&next| {
            let sync = |place: usize| rest.get(place).is_none_or(|&byte| byte == SYNC);
            rest.get(next) == Some(&SYNC) && sync(next + layout.stride) && sync(next + 2 * layout.stride)
        });
        let error = Error::damaged("no packet of MPEG-TS where one should be", place);
        found.problems.push(Problem::of_container(&error));
        offset = place + next.unwrap_or(rest.len()) as u64;
    }
    Ok(found)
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
        let layout = Layout::find(input.up_to(start, SURE_PACKETS * 204)?)
            .ok_or_else(|| Error::damaged("no packets of MPEG-TS", start))?;
        let mut found = walk(input, start, layout)?;
        let (pid, codec) = match found.sound {
            Some((pid, Kind::Known(codec))) => (pid, codec),
            Some((_, Kind::Other(name))) => return Err(Error::unsupported(format!("{name} in MPEG-TS"))),
            None => return Err(Error::unsupported("MPEG-TS without known sound")),
        };
        let pieces = Arc::new(std::mem::take(&mut found.pieces));
        let units = Arc::new(std::mem::take(&mut found.units));
        Ok(Self {
            layout,
            codec,
            pid,
            found,
            pieces,
            units,
        })
    }
}

/// `problem` is what is known already.
pub(super) fn open<'a>(mut input: Input<'a>, start: u64, problem: Option<Problem>) -> Result<Box<dyn Demuxer + 'a>> {
    let mut file = TsFile::read(&mut input, start)?;
    if let Some(problem) = problem {
        file.found.problems.push(problem);
    }
    let stream = Stream::new(input, file.pieces, file.found.size, file.units);
    pieces::open(stream, (ContainerFormat::MpegTs, file.codec), file.found.problems)
}
