//! Writing packets back into a transport or a program stream.

use std::collections::BTreeMap;

use super::pes::{self, TIME_RANGE, Times};
use crate::{
    containers::Output,
    format::{TS_PACKET, TS_SYNC},
};

/// How far the clock of the receiver runs behind the decoding times, 0.7 s as ffmpeg has it.
pub(super) const DELAY: i64 = 63_000;
const CLOCK_FACTOR: i64 = 300;
const TS_HEADER: usize = 4;
const TS_PAYLOAD: usize = TS_PACKET - TS_HEADER;
const START_FLAG: u16 = 0x4000;
/// Tables are repeated after this many packets, so that a player can start anywhere.
const TABLE_DISTANCE: usize = 1000;

/// One of the two kinds of streams.
pub(super) trait Writer {
    /// Something in front of each picture that tells the time: `clock` in 1/90000 s.
    fn write_clock(&mut self, output: &mut Output<'_>, clock: i64);

    /// A packet of the stream `id`, whose packets are marked with `pes_stream`.
    fn write_packet(&mut self, output: &mut Output<'_>, id: u32, pes_stream: u8, times: Times, data: &[u8]);

    fn finish(&mut self, output: &mut Output<'_>);
}

pub(super) const fn clock_before(time: i64) -> i64 {
    (time - DELAY).rem_euclid(TIME_RANGE)
}

/// Tables of the original file with the PIDs they were on.
#[derive(Debug, Clone, Default)]
pub(super) struct Tables {
    pub(super) sections: Vec<(u16, Vec<u8>)>,
    /// PID of the clock of the first program.
    pub(super) clock_pid: Option<u16>,
}

#[derive(Debug)]
pub(super) struct TransportWriter {
    tables: Tables,
    counters: BTreeMap<u16, u8>,
    /// Time codes stand in front of the packets.
    is_timed: bool,
    clock: i64,
    since_tables: Option<usize>,
}

impl TransportWriter {
    pub(super) const fn new(tables: Tables, is_timed: bool) -> Self {
        Self {
            tables,
            counters: BTreeMap::new(),
            is_timed,
            clock: 0,
            since_tables: None,
        }
    }

    /// Writes one packet with as much of `data` as fits and returns how much that was. Shorter data is filled up by the
    /// adaptation field, which holds the clock when there is one.
    fn write_piece(
        &mut self,
        output: &mut Output<'_>,
        pid: u16,
        is_start: bool,
        data: &[u8],
        clock: Option<i64>,
    ) -> usize {
        const TIME_CODE_MASK: i64 = 0x3FFF_FFFF;
        const CLOCK_FLAG: u8 = 0x10;
        const HAS_PAYLOAD: u8 = 0x10;
        const HAS_ADAPTATION: u8 = 0x20;
        const STUFFING: u8 = 0xFF;
        if self.is_timed {
            let code = ((self.clock * CLOCK_FACTOR) & TIME_CODE_MASK) as u32;
            output.push(&code.to_be_bytes());
        }
        let mut adaptation = Vec::new();
        if let Some(clock) = clock {
            // 33 bits, 6 reserved ones and 9 of the fraction, which is zero
            let field = (clock as u64) << 15 | 0x7E00;
            let [_, _, field @ ..] = field.to_be_bytes();
            adaptation.push(CLOCK_FLAG);
            adaptation.extend(field);
        }
        // the length of the field is a byte of its own
        let head = |adaptation: &[u8]| if adaptation.is_empty() { 0 } else { adaptation.len() + 1 };
        let length = data.len().min(TS_PAYLOAD - head(&adaptation));
        let missing = TS_PAYLOAD - head(&adaptation) - length;
        let has_field = missing > 0 || !adaptation.is_empty();
        if missing > 1 && adaptation.is_empty() {
            adaptation.push(0);
        }
        let field_length = if has_field { TS_PAYLOAD - length - 1 } else { 0 };
        adaptation.resize(field_length, STUFFING);
        let counter = self.counters.entry(pid).or_insert(15);
        if length > 0 {
            *counter = (*counter + 1) & 0xF;
        }
        let mut control = *counter;
        control |= if length > 0 { HAS_PAYLOAD } else { 0 };
        control |= if has_field { HAS_ADAPTATION } else { 0 };
        let [high, low] = (pid | if is_start { START_FLAG } else { 0 }).to_be_bytes();
        output.push(&[TS_SYNC, high, low, control]);
        if has_field {
            output.push(&[field_length as u8]);
            output.push(&adaptation);
        }
        output.push(data.get(..length).unwrap_or_default());
        if let Some(count) = &mut self.since_tables {
            *count += 1;
        }
        length
    }

    fn write_tables(&mut self, output: &mut Output<'_>) {
        if self.since_tables.is_some_and(|count| count < TABLE_DISTANCE) {
            return;
        }
        for (pid, section) in self.tables.sections.clone() {
            // the first byte points at the start of the section, what follows it is filled up
            let mut payload = vec![0];
            payload.extend_from_slice(&section);
            payload.resize(payload.len().next_multiple_of(TS_PAYLOAD), 0xFF);
            for (index, piece) in payload.chunks(TS_PAYLOAD).enumerate() {
                self.write_piece(output, pid, index == 0, piece, None);
            }
        }
        self.since_tables = Some(0);
    }
}

impl Writer for TransportWriter {
    fn write_clock(&mut self, output: &mut Output<'_>, clock: i64) {
        self.clock = clock;
        self.write_tables(output);
        if let Some(pid) = self.tables.clock_pid {
            self.write_piece(output, pid, false, &[], Some(clock));
        }
    }

    fn write_packet(&mut self, output: &mut Output<'_>, id: u32, pes_stream: u8, times: Times, data: &[u8]) {
        self.write_tables(output);
        let mut rest = pes::header(pes_stream, times, data.len());
        rest.extend_from_slice(data);
        let mut rest = rest.as_slice();
        let mut is_start = true;
        while !rest.is_empty() {
            let used = self.write_piece(output, id as u16, is_start, rest, None);
            rest = rest.get(used..).unwrap_or_default();
            is_start = false;
        }
    }

    fn finish(&mut self, _output: &mut Output<'_>) {}
}

#[derive(Debug)]
pub(super) struct ProgramWriter {
    has_begun: bool,
    /// The packet that tells the codecs, behind every pack so that a player can start anywhere. Without it players take AAC for MPEG audio.
    stream_map: Vec<u8>,
}

impl ProgramWriter {
    /// `stream_map` is empty when the original has none.
    pub(super) fn new(stream_map: &[u8]) -> Self {
        Self {
            has_begun: false,
            stream_map: stream_map.to_vec(),
        }
    }
}

impl Writer for ProgramWriter {
    fn write_clock(&mut self, output: &mut Output<'_>, clock: i64) {
        const RATE: [u8; 3] = [0x01, 0x89, 0xC3];
        const NO_STUFFING: u8 = 0xF8;
        self.has_begun = true;
        let clock = clock as u64;
        let bits = 0b01 << 46
            | (clock >> 30 & 7) << 43
            | 1 << 42
            | (clock >> 15 & 0x7FFF) << 27
            | 1 << 26
            | (clock & 0x7FFF) << 11
            | 1 << 10
            | 1;
        let [_, _, field @ ..] = u64::to_be_bytes(bits);
        output.push(&[0, 0, 1, 0xBA]);
        output.push(&field);
        output.push(&RATE);
        output.push(&[NO_STUFFING]);
        output.push(&self.stream_map);
    }

    fn write_packet(&mut self, output: &mut Output<'_>, _id: u32, pes_stream: u8, times: Times, data: &[u8]) {
        // the length has to be told here and has 16 bits
        const LARGEST: usize = 0xF000;
        // the file is recognized by the header of a pack, also when it begins with sound
        if !self.has_begun {
            self.write_clock(output, clock_before(times.dts.unwrap_or(0)));
        }
        let mut times = times;
        for piece in data.chunks(LARGEST) {
            output.push(&pes::header(pes_stream, std::mem::take(&mut times), piece.len()));
            output.push(piece);
        }
    }

    fn finish(&mut self, output: &mut Output<'_>) {
        output.push(&[0, 0, 1, 0xB9]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn program_streams_begin_with_a_pack() {
        const SOUND: u8 = 0xBD;
        let mut output = Output::new(&[]);
        let map = [0, 0, 1, 0xBC, 0, 2, 0xE1, 0xFF];
        let mut writer = ProgramWriter::new(&map);
        for _ in 0..2 {
            writer.write_packet(&mut output, 0, SOUND, Times::default(), &[1, 2, 3]);
        }
        let data = output.to_bytes();
        assert!(data.starts_with(&[0, 0, 1, 0xBA]));
        let packs = data.windows(4).filter(|bytes| *bytes == [0, 0, 1, 0xBA]);
        assert_eq!(packs.count(), 1);
        assert_eq!(data[14..22], map);
    }
}
