//! The tables of a new file with nothing but the sound of an old one.

use alloc::vec::Vec;

use super::{PACKET_BYTES, SYNC, TABLE_OF_PROGRAMS};

const PROGRAMS: u8 = 0;
const STREAMS: u8 = 2;
/// Reserved bits in front of a number of 13 bits, and of a length of 12 bits.
const PID_MARK: u16 = 0xe000;

/// The table of the streams without its header and its checksum, with the sound as the only stream, which also carries the clock. `None` when the old one is not whole.
pub(super) fn single_stream(section: &[u8], pid: u16) -> Option<Vec<u8>> {
    const START_BYTES: usize = 5;
    const ENTRY_BYTES: usize = 5;
    let len_at = |place: usize| {
        let &[high, low] = section.get(place..)?.first_chunk::<2>()?;
        Some(usize::from(u16::from_be_bytes([high & 0x0f, low])))
    };
    let about_program = START_BYTES + 2;
    let mut place = about_program + 2 + len_at(about_program)?;
    let mut new = section.get(..START_BYTES)?.to_vec();
    new.extend((PID_MARK | pid).to_be_bytes());
    new.extend_from_slice(section.get(about_program..place)?);
    loop {
        let &[_, high, low, ..] = section.get(place..)?.first_chunk::<ENTRY_BYTES>()?;
        let end = place + ENTRY_BYTES + len_at(place + 3)?;
        if u16::from_be_bytes([high & 0x1f, low]) == pid {
            new.extend_from_slice(section.get(place..end)?);
            return Some(new);
        }
        place = end;
    }
}

/// Like [`single_stream`] for a file that has no table. `kind` is the number of the codec.
pub(super) fn new_with(kind: u8, pid: u16) -> Vec<u8> {
    /// The first program, version 0 that holds from now on, and the first of one part.
    const START: [u8; 5] = [0, 1, 0xc1, 0, 0];
    const NO_DESCRIPTORS: [u8; 2] = [0xf0, 0];
    let pid = (PID_MARK | pid).to_be_bytes();
    [&START[..], &pid, &NO_DESCRIPTORS, &[kind], &pid, &NO_DESCRIPTORS].concat()
}

/// Writes the same two tables again and again.
pub(super) struct Tables {
    packets: [[u8; PACKET_BYTES]; 2],
    counter: u8,
}

impl Tables {
    /// `program` are the packets that hold the table of the streams. `None` when that does not fit into a packet.
    pub(super) fn new(program: u16, streams: &[u8]) -> Option<Self> {
        /// The number of the file, version 0 that holds from now on, and the first of one part.
        const START: [u8; 5] = [0, 1, 0xc1, 0, 0];
        let number = streams.get(..2)?;
        let programs = [&START, number, &(PID_MARK | program).to_be_bytes()].concat();
        Some(Self {
            packets: [
                packet(TABLE_OF_PROGRAMS, PROGRAMS, &programs)?,
                packet(program, STREAMS, streams)?,
            ],
            counter: 0,
        })
    }

    pub(super) fn repeat(&mut self) -> [[u8; PACKET_BYTES]; 2] {
        const COUNTER: u8 = 0x0f;
        let counter = self.counter;
        self.counter = (counter + 1) & COUNTER;
        self.packets.map(|mut packet| {
            let [_, _, _, flags, ..] = &mut packet;
            *flags |= counter;
            packet
        })
    }
}

fn packet(pid: u16, kind: u8, body: &[u8]) -> Option<[u8; PACKET_BYTES]> {
    const STARTS_UNIT: u8 = 0x40;
    const HAS_DATA: u8 = 0x10;
    /// Packets without a time in front of the table that begins at once.
    const DISTANCE: u8 = 0;
    const HAS_LONG_FORM: u16 = 0x8000 | 0x3000;
    const CHECKSUM_BYTES: usize = 4;
    const FILLER: u8 = 0xff;
    let [high, low] = pid.to_be_bytes();
    let len = u16::try_from(body.len() + CHECKSUM_BYTES).ok()?;
    let mut section = [&[kind], &(HAS_LONG_FORM | len).to_be_bytes()[..], body].concat();
    section.extend(checksum(&section).to_be_bytes());
    let data = [&[SYNC, STARTS_UNIT | high, low, HAS_DATA, DISTANCE], &section[..]].concat();
    let mut packet = [FILLER; PACKET_BYTES];
    packet.get_mut(..data.len())?.copy_from_slice(&data);
    Some(packet)
}

/// CRC of 32 bits with the polynomial of Ethernet, but with the highest bit first, starting with ones.
fn checksum(data: &[u8]) -> u32 {
    const POLYNOMIAL: u32 = 0x04c1_1db7;
    data.iter().fold(u32::MAX, |crc, &byte| {
        (0..8).fold(crc ^ u32::from(byte) << 24, |crc, _| {
            (crc << 1) ^ if crc >> 31 == 0 { 0 } else { POLYNOMIAL }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As ffmpeg writes it into a file of Blu-ray with AC-3.
    const STREAMS_OF_FFMPEG: [u8; 39] = [
        0x02, 0xb0, 0x24, 0x00, 0x01, 0xc1, 0x00, 0x00, 0xf1, 0x00, 0xf0, 0x0c, 0x05, 0x04, 0x48, 0x44, 0x4d, 0x56,
        0x88, 0x04, 0x0f, 0xff, 0xfc, 0xfc, 0x81, 0xf1, 0x00, 0xf0, 0x06, 0x05, 0x04, 0x41, 0x43, 0x2d, 0x33, 0x31,
        0xb1, 0xd8, 0x27,
    ];

    #[test]
    fn a_table_with_one_stream_stays_the_same() {
        let section = &STREAMS_OF_FFMPEG[3..STREAMS_OF_FFMPEG.len() - 4];
        assert_eq!(single_stream(section, 0x1100).unwrap(), section);
        assert_eq!(single_stream(section, 0x1101), None);
        let new = packet(0x100, STREAMS, section).unwrap();
        assert_eq!(new[..5], [SYNC, 0x41, 0, 0x10, 0]);
        assert_eq!(new[5..5 + STREAMS_OF_FFMPEG.len()], STREAMS_OF_FFMPEG);
        assert_eq!(new[5 + STREAMS_OF_FFMPEG.len()..], [0xff; 144]);
    }

    #[test]
    fn other_streams_are_left_out() {
        let section = [
            0, 1, 0xc1, 0, 0, 0xe1, 0, 0xf0, 0, 0x1b, 0xe1, 0, 0xf0, 2, 9, 0, 0x0f, 0xe1, 1, 0xf0, 0,
        ];
        let expected = [0, 1, 0xc1, 0, 0, 0xe1, 1, 0xf0, 0, 0x0f, 0xe1, 1, 0xf0, 0];
        assert_eq!(single_stream(&section, 0x101).unwrap(), expected);
        assert_eq!(single_stream(&section[..section.len() - 1], 0x101), None);
    }

    #[test]
    fn counters_go_on() {
        let mut tables = Tables::new(0x100, &[0, 1, 0xc1, 0, 0, 0xe1, 1, 0xf0, 0]).unwrap();
        for round in 0..20 {
            for packet in tables.repeat() {
                assert_eq!(packet[3], 0x10 | (round % 16));
            }
        }
        assert!(Tables::new(0x100, &[0; 200]).is_none());
    }
}
