//! Headers of the packets that both kinds of MPEG-2 systems streams (ISO/IEC 13818-1) and MPEG-1 streams cut their data
//! into.

use crate::error::{Error, Result};

/// Start code, stream and length.
pub(super) const PREFIX: usize = 6;
/// Flags and the length of the rest of the header.
const FLAGS: usize = 3;
const PES_WITHOUT_HEADER: [u8; 8] = [0xBC, 0xBE, 0xBF, 0xF0, 0xF1, 0xF2, 0xF8, 0xFF];

/// Times wrap around after 33 bits.
pub(super) const TIME_RANGE: i64 = 1 << 33;

/// `private_stream_1`, which holds several streams of a DVD.
pub(super) const PRIVATE: u8 = 0xBD;

/// The number of a private stream of a DVD, which no stream of another kind or in a transport stream has.
pub(super) fn private_number(stream: u32) -> Option<u8> {
    let [.., PRIVATE, number] = stream.to_be_bytes() else {
        return None;
    };
    Some(number)
}

/// Presentation and decoding time in 1/90000 s, 33 bits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Times {
    pub(super) pts: Option<i64>,
    pub(super) dts: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Header {
    pub(super) stream: u8,
    /// Bytes behind the prefix, zero when the length is left open.
    pub(super) length: usize,
    /// Bytes from the start code to the data.
    pub(super) size: usize,
    pub(super) times: Times,
    pub(super) is_scrambled: bool,
}

/// `None` when marker bits are missing.
fn timestamp(bytes: &[u8]) -> Option<i64> {
    let &[first, second, third, fourth, fifth] = bytes.first_chunk::<5>()?;
    let parts = [
        i64::from(first >> 1 & 7) << 30,
        i64::from(second) << 22,
        i64::from(third >> 1) << 15,
        i64::from(fourth) << 7,
        i64::from(fifth >> 1),
    ];
    (first & third & fifth & 1 != 0).then(|| parts.iter().sum())
}

/// Header at the start of `data`; `None` when more bytes are needed.
pub(super) fn parse(data: &[u8], offset: u64) -> Result<Option<Header>> {
    let malformed = Error::Malformed {
        what: "header of a PES packet",
        offset,
    };
    let Some(&[0, 0, 1, stream, high, low]) = data.first_chunk::<PREFIX>() else {
        return if data.len() < PREFIX { Ok(None) } else { Err(malformed) };
    };
    let mut header = Header {
        stream,
        length: usize::from(u16::from_be_bytes([high, low])),
        size: PREFIX,
        times: Times::default(),
        is_scrambled: false,
    };
    if PES_WITHOUT_HEADER.contains(&stream) {
        return Ok(Some(header));
    }
    let rest = data.get(PREFIX..).unwrap_or_default();
    let Some(&first) = rest.first() else {
        return Ok(None);
    };
    if first >> 6 != 0b10 {
        return parse_mpeg1(rest, header, malformed);
    }
    let Some(&[_, flags, more]) = rest.first_chunk::<FLAGS>() else {
        return Ok(None);
    };
    let Some(fields) = rest.get(FLAGS..FLAGS + usize::from(more)) else {
        return Ok(None);
    };
    header.is_scrambled = first >> 4 & 3 != 0;
    header.size += FLAGS + usize::from(more);
    header.times.pts = (flags & 0x80 != 0).then(|| timestamp(fields)).flatten();
    header.times.dts = (flags & 0xC0 == 0xC0)
        .then(|| timestamp(fields.get(5..)?))
        .flatten()
        .or(header.times.pts);
    Ok(Some(header))
}

fn parse_mpeg1(rest: &[u8], mut header: Header, malformed: Error) -> Result<Option<Header>> {
    const MAX_STUFFING: usize = 16;
    const STUFFING: u8 = 0xFF;
    const NO_TIME: u8 = 0x0F;
    let mut position = rest.iter().take_while(|&&byte| byte == STUFFING).count();
    if position > MAX_STUFFING {
        return Err(malformed);
    }
    // size of a buffer
    if rest.get(position).is_some_and(|byte| byte >> 6 == 0b01) {
        position += 2;
    }
    let Some(&kind) = rest.get(position) else {
        return Ok(None);
    };
    let fields = rest.get(position..).unwrap_or_default();
    let size = match kind >> 4 {
        0b0010 => 5,
        0b0011 => 10,
        _ if kind == NO_TIME => 1,
        _ => return Err(malformed),
    };
    if fields.len() < size {
        return Ok(None);
    }
    if size > 1 {
        header.times.pts = timestamp(fields);
        header.times.dts = fields.get(5..size).and_then(timestamp).or(header.times.pts);
    }
    header.size += position + size;
    Ok(Some(header))
}

#[cfg(feature = "rewrite")]
fn write_timestamp(mark: u8, time: i64) -> [u8; 5] {
    let time = time.rem_euclid(TIME_RANGE);
    [
        mark << 4 | (time >> 29) as u8 & 0xE | 1,
        (time >> 22) as u8,
        (time >> 14) as u8 | 1,
        (time >> 7) as u8,
        (time << 1) as u8 | 1,
    ]
}

/// Header of a packet with this many bytes of data.
#[cfg(feature = "rewrite")]
pub(super) fn header(stream: u8, times: Times, size: usize) -> Vec<u8> {
    const MARK: u8 = 0x80;
    let mut fields = Vec::new();
    let mut flags = 0;
    if let Some(pts) = times.pts {
        let dts = times.dts.filter(|&dts| dts != pts);
        flags = if dts.is_some() { 0xC0 } else { 0x80 };
        fields.extend(write_timestamp(flags >> 6, pts));
        fields.extend(dts.into_iter().flat_map(|dts| write_timestamp(1, dts)));
    }
    let mut rest = Vec::new();
    if !PES_WITHOUT_HEADER.contains(&stream) {
        rest.extend([MARK, flags, fields.len() as u8]);
        rest.extend(fields);
    }
    // zero leaves it open, which is allowed for video in transport streams
    let [high, low] = u16::try_from(rest.len() + size).unwrap_or(0).to_be_bytes();
    let mut header = vec![0, 0, 1, stream, high, low];
    header.extend(rest);
    header
}

/// CRC-32 as MPEG tables have it, zero over a section with its checksum.
#[cfg(any(feature = "mpegps", feature = "mpegts", feature = "rewrite"))]
pub(super) fn checksum(data: &[u8]) -> u32 {
    const POLYNOMIAL: u32 = 0x04C1_1DB7;
    data.iter().fold(u32::MAX, |crc, &byte| {
        (0..8).fold(crc ^ u32::from(byte) << 24, |crc, _| {
            if crc >> 31 == 1 {
                crc << 1 ^ POLYNOMIAL
            } else {
                crc << 1
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_of_both_generations() {
        let pts = [0x21, 0x00, 0x01, 0x07, 0xD1];
        let mut data = vec![0, 0, 1, 0xE0, 0, 20, 0x80, 0x80, 5];
        data.extend(pts);
        let header = parse(&data, 0).unwrap().unwrap();
        assert_eq!(
            (header.size, header.times.pts, header.times.dts),
            (14, Some(1000), Some(1000))
        );
        let mut data = vec![0, 0, 1, 0xE0, 0, 20, 0xFF, 0xFF, 0x60, 0x20];
        data.extend(pts);
        let header = parse(&data, 0).unwrap().unwrap();
        assert_eq!((header.size, header.times.pts), (15, Some(1000)));
        assert_eq!(parse(&data[..12], 0).unwrap(), None);
    }

    #[test]
    #[cfg(feature = "rewrite")]
    fn written_headers_can_be_read() {
        let times = Times {
            pts: Some(TIME_RANGE - 1),
            dts: Some(0x1_2345_6789),
        };
        let header = header(0xE0, times, 100);
        let read = parse(&header, 0).unwrap().unwrap();
        assert_eq!(
            (read.times, read.size, read.length),
            (times, header.len(), header.len() - PREFIX + 100)
        );
    }
}
