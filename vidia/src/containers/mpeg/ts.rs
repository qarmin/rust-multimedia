//! Transport streams (ISO/IEC 13818-1, section 2.4), also with the time codes of Blu-ray and camcorders in between.

use std::collections::BTreeMap;

use super::{Layer, Piece, pes::checksum, stream::Kind};
use crate::{
    error::{Error, Result},
    format::{TS_PACKET, TS_SYNC, transport_stream_layout},
    limits::Cancel,
    media::{AudioCodec, VideoCodec},
    search::occurrences,
};

const PAYLOAD_AT: usize = 4;
const PROGRAMS_PID: u16 = 0;
const NULL_PID: u16 = 0x1FFF;
/// The bits of a number in front of which others lie.
#[cfg(feature = "convert")]
pub(super) const PID_MASK: u16 = 0x1FFF;
const PROGRAMS_TABLE: u8 = 0;
const STREAMS_TABLE: u8 = 2;
/// Table, length, number, version and sections in front of the entries, and the checksum behind them.
pub(super) const SECTION_HEAD: usize = 8;
pub(super) const CHECKSUM: usize = 4;
const REGISTRATION: u8 = 5;
/// Descriptors that name the coding of private data as sound: AC-3 and enhanced AC-3, DTS and AAC.
const AC3_DESCRIPTORS: [u8; 2] = [0x6A, 0x7A];
const SOUND_DESCRIPTORS: [u8; 2] = [0x7B, 0x7C];

/// Coding of a stream from its type and its descriptors.
fn kind_of(stream_type: u8, descriptors: &[u8]) -> Kind {
    const PRIVATE: u8 = 0x06;
    match stream_type {
        0x01 => Kind::Video(VideoCodec::Mpeg1),
        0x02 => Kind::Video(VideoCodec::Mpeg2),
        0x10 => Kind::Video(VideoCodec::Mpeg4Part2),
        0x1B => Kind::Video(VideoCodec::H264),
        0x24 => Kind::Video(VideoCodec::Hevc),
        0x42 => Kind::Video(VideoCodec::Other(*b"CAVS")),
        0xEA => Kind::Video(VideoCodec::Vc1),
        0x0F => Kind::Audio(AudioCodec::AacStream),
        // AC-3 and E-AC-3, the latter on Blu-ray and in broadcasts
        0x81 | 0x84 | 0x87 => Kind::Audio(AudioCodec::Ac3Stream),
        0x03 | 0x04 => Kind::Audio(AudioCodec::MpegStream),
        0x11 | 0x1C | 0x80..=0x87 | 0x8A | 0xA1 | 0xA2 => Kind::Audio(AudioCodec::Other),
        PRIVATE => private_kind(descriptors),
        _ => Kind::Other,
    }
}

fn private_kind(mut descriptors: &[u8]) -> Kind {
    while let [tag, length, rest @ ..] = descriptors {
        let (body, next) = rest.split_at_checked(usize::from(*length)).unwrap_or((rest, &[]));
        match (*tag, body) {
            (REGISTRATION, [b'H', b'E', b'V', b'C', ..]) => return Kind::Video(VideoCodec::Hevc),
            (REGISTRATION, [b'A', b'C', b'-', b'3', ..]) => return Kind::Audio(AudioCodec::Ac3Stream),
            (REGISTRATION, [b'O', b'p', b'u', b's', ..]) => return Kind::Audio(AudioCodec::Opus),
            // the last one tells the size of the frames
            (REGISTRATION, [b'D', b'T', b'S', b'1'..=b'3', ..]) => return Kind::Audio(AudioCodec::Other),
            (tag, _) if AC3_DESCRIPTORS.contains(&tag) => return Kind::Audio(AudioCodec::Ac3Stream),
            (tag, _) if SOUND_DESCRIPTORS.contains(&tag) => return Kind::Audio(AudioCodec::Other),
            _ => {}
        }
        descriptors = next;
    }
    Kind::Other
}

/// Tables while their packets come in. They may follow each other without filling up the packets.
#[derive(Debug, Default, Clone)]
struct Section {
    data: Vec<u8>,
}

impl Section {
    /// Returns the sections that are complete now and whose checksums are right.
    fn add(&mut self, payload: &[u8], is_start: bool) -> Vec<Vec<u8>> {
        let mut complete = Vec::new();
        if is_start {
            let split = payload
                .split_first()
                .and_then(|(&pointer, rest)| rest.split_at_checked(usize::from(pointer)));
            let (end, begin) = split.unwrap_or_default();
            if !self.data.is_empty() {
                self.data.extend_from_slice(end);
                self.take_complete(&mut complete);
            }
            self.data.clear();
            self.data.extend_from_slice(begin);
        } else if self.data.is_empty() {
            return complete;
        } else {
            self.data.extend_from_slice(payload);
        }
        self.take_complete(&mut complete);
        complete
    }

    fn take_complete(&mut self, complete: &mut Vec<Vec<u8>>) {
        /// Stands where a table would begin when there are no more of them in the packet.
        const FILLING: u8 = 0xFF;
        if self.data.first() == Some(&FILLING) {
            self.data.clear();
        }
        while let Some(&[_, high, low]) = self.data.first_chunk::<3>() {
            let length = 3 + (usize::from(high & 0xF) << 8 | usize::from(low));
            if self.data.len() < length {
                return;
            }
            let rest = self.data.split_off(length);
            let section = std::mem::replace(&mut self.data, rest);
            if checksum(&section) == 0 {
                complete.push(section);
            }
            if self.data.first() == Some(&FILLING) {
                self.data.clear();
            }
        }
    }
}

/// Where a table names the program or the network it is about, and its number among the parts of a longer table.
#[cfg(feature = "rewrite")]
fn identity(section: &[u8]) -> Option<(u16, u8)> {
    const SUBJECT_AT: usize = 3;
    const NUMBER_AT: usize = 6;
    let subject = section.get(SUBJECT_AT..)?.first_chunk()?;
    Some((u16::from_be_bytes(*subject), *section.get(NUMBER_AT)?))
}

#[derive(Debug, Clone)]
pub(super) struct TransportLayer<'a> {
    data: &'a [u8],
    /// Distance of two packets, and where the first one starts.
    stride: usize,
    start: usize,
    position: usize,
    sections: BTreeMap<u16, Section>,
    kinds: BTreeMap<u16, Kind>,
    /// Streams whose video has another codec by the last table than by the first one.
    replaced: BTreeMap<u16, VideoCodec>,
    /// A replaced codec that nobody was told about yet.
    news: Option<VideoCodec>,
    /// Streams in the order of the tables.
    order: Vec<u16>,
    /// Counters of the last packets and what they carried.
    counters: BTreeMap<u16, (u8, &'a [u8])>,
    is_in_sync: bool,
    /// Whole packets are missing at the start of the file, not only the piece of one that a cut leaves.
    has_to_report_start: bool,
    cancel: Cancel,
    #[cfg(feature = "rewrite")]
    tables: super::writer::Tables,
}

/// The table of the streams of a program without some of them.
#[cfg(feature = "rewrite")]
fn without_streams(section: &[u8], dropped: &[u32]) -> Vec<u8> {
    const PROGRAM: usize = SECTION_HEAD + 4;
    const STREAM: usize = 5;
    const LENGTH_AT: usize = 1;
    let length_at = |at: usize| {
        let bytes = section.get(at..).and_then(<[u8]>::first_chunk::<2>);
        bytes.map_or(0, |&bytes| usize::from(u16::from_be_bytes(bytes) & 0xFFF))
    };
    let end = section.len().saturating_sub(CHECKSUM);
    let mut at = PROGRAM + length_at(PROGRAM - 2);
    if dropped.is_empty() || at > end {
        return section.to_vec();
    }
    let mut table = section.get(..at).unwrap_or_default().to_vec();
    while at + STREAM <= end {
        let next = (at + STREAM + length_at(at + STREAM - 2)).min(end);
        let pid = length_at(at + 1) as u32 | u32::from(section.get(at + 1).unwrap_or(&0) & 0x10) << 8;
        if !dropped.contains(&pid) {
            table.extend_from_slice(section.get(at..next).unwrap_or_default());
        }
        at = next;
    }
    let length = (table.len() + CHECKSUM - LENGTH_AT - 2) as u16;
    if let Some(field) = table.get_mut(LENGTH_AT..).and_then(<[u8]>::first_chunk_mut::<2>) {
        *field = (u16::from_be_bytes(*field) & 0xF000 | length).to_be_bytes();
    }
    let sum = checksum(&table);
    table.extend(sum.to_be_bytes());
    table
}

impl<'a> TransportLayer<'a> {
    pub(super) fn new(data: &'a [u8], cancel: &Cancel) -> Result<Self> {
        let (start, stride) = transport_stream_layout(data).ok_or(Error::UnknownFormat)?;
        Ok(Self {
            data,
            stride,
            start,
            position: start,
            sections: BTreeMap::from([(PROGRAMS_PID, Section::default())]),
            kinds: BTreeMap::new(),
            replaced: BTreeMap::new(),
            news: None,
            order: Vec::new(),
            cancel: cancel.clone(),
            counters: BTreeMap::new(),
            is_in_sync: true,
            has_to_report_start: start >= stride,
            #[cfg(feature = "rewrite")]
            tables: super::writer::Tables::default(),
        })
    }

    fn read_table(&mut self, pid: u16, payload: &[u8], is_start: bool) {
        let Some(section) = self.sections.get_mut(&pid) else {
            return;
        };
        for section in section.add(payload, is_start) {
            self.read_section(pid, &section);
        }
    }

    fn read_section(&mut self, pid: u16, section: &[u8]) {
        let Some(entries) = section.get(SECTION_HEAD..section.len().saturating_sub(CHECKSUM)) else {
            return;
        };
        let pid_at = |bytes: &[u8]| Some(u16::from_be_bytes(*bytes.first_chunk::<2>()?) & 0x1FFF);
        #[cfg(feature = "rewrite")]
        self.keep_table(pid, section);
        match section.first() {
            Some(&PROGRAMS_TABLE) if pid == PROGRAMS_PID => {
                for &[number_high, number_low, high, low] in entries.as_chunks::<4>().0 {
                    // program zero is about the network
                    if (number_high, number_low) != (0, 0)
                        && let Some(pid) = pid_at(&[high, low])
                    {
                        self.sections.entry(pid).or_default();
                    }
                }
            }
            Some(&STREAMS_TABLE) => {
                let program_length = entries
                    .get(2..)
                    .and_then(pid_at)
                    .map_or(0, |length| usize::from(length & 0xFFF));
                let mut rest = entries.get(4 + program_length..).unwrap_or_default();
                while let [stream_type, high, low, length_high, length_low, body @ ..] = rest {
                    let length = usize::from(length_high & 0xF) << 8 | usize::from(*length_low);
                    let (descriptors, next) = body.split_at_checked(length).unwrap_or((body, &[]));
                    if let Some(pid) = pid_at(&[*high, *low]).filter(|pid| !self.sections.contains_key(pid)) {
                        self.set_kind(pid, kind_of(*stream_type, descriptors));
                    }
                    rest = next;
                }
            }
            _ => {}
        }
    }

    /// A track has one codec. Of files that were put behind one another without a program for it, all others are left out.
    fn set_kind(&mut self, pid: u16, kind: Kind) {
        let Some(known) = self.kinds.get_mut(&pid) else {
            self.kinds.insert(pid, kind);
            self.order.push(pid);
            return;
        };
        let is_mpeg = |codec| matches!(codec, VideoCodec::Mpeg1 | VideoCodec::Mpeg2);
        match (*known, kind) {
            (Kind::Video(old), Kind::Video(new)) if old != new && !(is_mpeg(old) && is_mpeg(new)) => {
                if self.replaced.insert(pid, new) != Some(new) {
                    self.news = Some(new);
                }
            }
            _ => {
                self.replaced.remove(&pid);
                *known = kind;
            }
        }
    }

    /// Whether the writer has to have a table besides those that it got before: the programs of the file are those that the first
    /// one lists, and each of them has one table, which may share its PID with others.
    #[cfg(feature = "rewrite")]
    fn is_missing(&self, pid: u16, section: &[u8]) -> bool {
        const PROGRAM: usize = 4;
        let known = &self.tables.sections;
        let mut same = known.iter().filter(|(known, _)| *known == pid).peekable();
        if same.peek().is_none() {
            return true;
        }
        let Some((subject, number)) = identity(section) else {
            return false;
        };
        let mut others = same.filter_map(|(_, known)| identity(known));
        if pid == PROGRAMS_PID {
            return others.all(|(known, part)| known == subject && part != number);
        }
        let lists = |table: &[u8]| {
            let entries = table.get(SECTION_HEAD..table.len().saturating_sub(CHECKSUM));
            let entries = entries.unwrap_or_default().as_chunks::<PROGRAM>().0;
            entries.iter().any(|&[first, second, pid_high, pid_low]| {
                u16::from_be_bytes([first, second]) == subject
                    && u16::from_be_bytes([pid_high, pid_low]) & NULL_PID == pid
            })
        };
        let is_listed = known
            .iter()
            .any(|(known, table)| *known == PROGRAMS_PID && lists(table));
        is_listed && others.all(|(known, _)| known != subject)
    }

    /// Keeps the first table of the programs and of each of them for the writer.
    #[cfg(feature = "rewrite")]
    fn keep_table(&mut self, pid: u16, section: &[u8]) {
        let is_wanted = matches!(section.first(), Some(&(PROGRAMS_TABLE | STREAMS_TABLE)));
        if !is_wanted || !self.is_missing(pid, section) {
            return;
        }
        if pid != PROGRAMS_PID && self.tables.clock_pid.is_none() {
            let clock_pid = section.get(SECTION_HEAD..).and_then(<[u8]>::first_chunk::<2>);
            self.tables.clock_pid = clock_pid.map(|&pid| u16::from_be_bytes(pid) & NULL_PID);
        }
        self.tables.sections.push((pid, section.to_vec()));
    }

    /// Finds the next place where packets follow each other.
    fn resync(&mut self) {
        let next = occurrences(self.data, self.position, &[TS_SYNC], &self.cancel).find(|&start| {
            (1..3).all(|index| {
                self.data
                    .get(start + index * self.stride)
                    .is_none_or(|&byte| byte == TS_SYNC)
            })
        });
        self.position = next.unwrap_or(self.data.len());
        self.counters.clear();
    }

    fn read_packet(&mut self, packet: &'a [u8; TS_PACKET], offset: u64) -> Option<Result<Piece<'a>>> {
        let &[_, first, second, control, ..] = packet;
        let pid = u16::from_be_bytes([first, second]) & 0x1FFF;
        let is_start = first & 0x40 != 0;
        if pid == NULL_PID {
            return None;
        }
        let is_table = self.sections.contains_key(&pid);
        let is_stream = self.kinds.contains_key(&pid);
        if !is_table && !is_stream {
            return None;
        }
        if first & 0x80 != 0 {
            return Some(Err(Error::Malformed {
                what: "transport stream packet marked as damaged",
                offset,
            }));
        }
        let mut payload_at = PAYLOAD_AT;
        let mut is_discontinuous = false;
        if control & 0x20 != 0 {
            let length = usize::from(packet[PAYLOAD_AT]);
            is_discontinuous = length > 0 && packet[PAYLOAD_AT + 1] & 0x80 != 0;
            payload_at += 1 + length;
        }
        if control & 0x10 == 0 {
            return None;
        }
        let payload = packet.get(payload_at..)?;
        let counter = control & 0xF;
        let last = self.counters.insert(pid, (counter, payload));
        // a packet may be sent twice, but where files were joined another one may have the same counter by chance
        if last == Some((counter, payload)) && !is_discontinuous {
            return None;
        }
        if is_table {
            self.read_table(pid, payload, is_start);
            return self.news.take().map(|codec| {
                let what = format!("a transport stream whose video goes on with another codec, {codec}");
                Err(Error::Unsupported(what))
            });
        }
        if self.replaced.contains_key(&pid) {
            return None;
        }
        if control >> 6 != 0 {
            return Some(Err(Error::Unsupported("encrypted streams".to_owned())));
        }
        Some(Ok(Piece {
            stream: u32::from(pid),
            is_start,
            data: payload,
            offset: offset + payload_at as u64,
            restart: offset,
            follows_gap: !is_discontinuous && last.is_some_and(|(last, _)| (last + 1) & 0xF != counter),
            is_headless: false,
        }))
    }
}

impl<'a> Layer<'a> for TransportLayer<'a> {
    fn boxed_clone(&self) -> Box<dyn Layer<'a> + Send + 'a> {
        Box::new(self.clone())
    }

    fn next(&mut self) -> Option<Result<Piece<'a>>> {
        if std::mem::replace(&mut self.has_to_report_start, false) {
            return Some(Err(Error::Malformed {
                what: "transport stream: no packets at its start",
                offset: 0,
            }));
        }
        loop {
            let offset = self.position as u64;
            let rest = self.data.get(self.position..).filter(|rest| !rest.is_empty())?;
            let Some(packet) = rest.first_chunk::<TS_PACKET>() else {
                self.position = self.data.len();
                return (rest.first() == Some(&TS_SYNC)).then_some(Err(Error::Truncated {
                    what: "transport stream packet",
                    offset,
                }));
            };
            if packet[0] != TS_SYNC {
                let was_in_sync = std::mem::replace(&mut self.is_in_sync, false);
                self.resync();
                if was_in_sync {
                    return Some(Err(Error::Malformed {
                        what: "transport stream: packets do not follow each other",
                        offset,
                    }));
                }
                continue;
            }
            self.is_in_sync = true;
            self.position += self.stride;
            let piece = self.read_packet(packet, offset);
            if piece.is_some() {
                return piece;
            }
        }
    }

    fn streams(&self) -> Vec<(u32, Kind)> {
        let kinds = self.order.iter().filter_map(|pid| Some((pid, self.kinds.get(pid)?)));
        kinds.map(|(&pid, &kind)| (u32::from(pid), kind)).collect()
    }

    #[cfg(feature = "rewrite")]
    fn writer(&self, dropped: &[u32]) -> Box<dyn super::writer::Writer + Send> {
        let is_timed = self.stride == crate::format::TIMED_TS_PACKET;
        let mut tables = self.tables.clone();
        for (_, section) in &mut tables.sections {
            if section.first() == Some(&STREAMS_TABLE) {
                *section = without_streams(section, dropped);
            }
        }
        Box::new(super::writer::TransportWriter::new(tables, is_timed))
    }

    #[cfg(feature = "convert")]
    fn language(&self, stream: u32) -> Option<crate::containers::convert::Language> {
        let pid = u16::try_from(stream).ok()?;
        let tables = self.tables.sections.iter().map(|(_, section)| section);
        let mut of_programs = tables.filter(|section| section.first() == Some(&STREAMS_TABLE));
        of_programs.find_map(|section| super::languages::language_of(section, pid))
    }

    fn position(&self) -> usize {
        self.position
    }

    fn go_to(&mut self, position: usize) {
        self.position = self.start + position.saturating_sub(self.start) / self.stride * self.stride;
        self.counters.clear();
        self.replaced.clear();
        self.is_in_sync = true;
        self.has_to_report_start = self.position == self.start && self.start >= self.stride;
        if self.data.get(self.position).is_some_and(|&byte| byte != TS_SYNC) {
            self.resync();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_of_a_table_is_zero() {
        // the table of programs that ffmpeg writes: program 1 at PID 0x1000
        let section = [
            0x00, 0xB0, 0x0D, 0x00, 0x01, 0xC1, 0x00, 0x00, 0x00, 0x01, 0xF0, 0x00, 0x2A, 0xB1, 0x04, 0xB2,
        ];
        assert_eq!(checksum(&section), 0);
        let mut table = Section::default();
        let mut payload = vec![0];
        payload.extend(section);
        assert!(table.add(&payload[..9], true).is_empty());
        assert_eq!(table.add(&payload[9..], false), [section.to_vec()]);

        // three in a row, whose last one ends in front of a new start
        let row = [&[0_u8][..], &section, &section, &section[..5]].concat();
        assert_eq!(table.add(&row, true), [section.to_vec(), section.to_vec()]);
        let end = [&[11_u8][..], &section[5..], &section, &[0xFF; 20]].concat();
        assert_eq!(table.add(&end, true), [section.to_vec(), section.to_vec()]);
        assert!(table.add(&section, false).is_empty());
    }

    #[cfg(feature = "rewrite")]
    #[test]
    fn programs_on_one_pid_keep_their_tables() {
        const PID: u16 = 0x100;
        let sealed = |mut table: Vec<u8>| {
            table[2] = (table.len() + CHECKSUM - 3) as u8;
            table.extend(checksum(&table).to_be_bytes());
            table
        };
        let programs = sealed(vec![0, 0xB0, 0, 0, 1, 0xC1, 0, 0, 0, 1, 0xE1, 0, 0, 2, 0xE1, 0]);
        let program = |number: u8| sealed(vec![2, 0xB0, 0, 0, number, 0xC1, 0, 0, 0xE1, number, 0xF0, 0]);
        let mut data = vec![0xFF; 4 * TS_PACKET];
        for packet in data.chunks_mut(TS_PACKET) {
            packet[..4].copy_from_slice(&[TS_SYNC, 0x1F, 0xFF, 0x10]);
        }
        let mut layer = TransportLayer::new(&data, &Cancel::default()).unwrap();
        layer.read_section(PROGRAMS_PID, &programs);
        for number in [1, 2, 1, 3] {
            layer.read_section(PID, &program(number));
        }
        let kept = [(PROGRAMS_PID, programs), (PID, program(1)), (PID, program(2))];
        assert_eq!(layer.tables.sections, kept);
        assert_eq!(layer.tables.clock_pid, Some(0x101));
    }

    #[test]
    #[cfg(feature = "rewrite")]
    fn a_table_without_one_stream() {
        let mut section = vec![2, 0xB0, 0, 0, 1, 0xC1, 0, 0, 0xE1, 0, 0xF0, 0];
        section.extend([0x1B, 0xE1, 0, 0xF0, 0, 0x0F, 0xE1, 1, 0xF0, 2, 0x0A, 0]);
        section[2] = (section.len() + CHECKSUM - 3) as u8;
        section.extend(checksum(&section).to_be_bytes());
        let table = without_streams(&section, &[0x101]);
        assert_eq!(checksum(&table), 0);
        assert_eq!(table[12..17], [0x1B, 0xE1, 0, 0xF0, 0]);
        assert_eq!((table.len(), usize::from(table[2])), (21, 18));
    }

    #[test]
    fn descriptors_name_private_streams() {
        assert_eq!(
            kind_of(6, &[5, 4, b'H', b'E', b'V', b'C']),
            Kind::Video(VideoCodec::Hevc)
        );
        assert_eq!(kind_of(6, &[0x52, 1, 0, 0x6A, 0]), Kind::Audio(AudioCodec::Ac3Stream));
        assert_eq!(kind_of(6, &[0x59]), Kind::Other);
        // DTS of GStreamer
        assert_eq!(kind_of(0x8A, &[]), Kind::Audio(AudioCodec::Other));
    }
}
