//! Packets of the data object and the pieces of media objects in them.

use crate::{error::Result, reader::ByteReader};

/// A piece of a media object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Payload<'a> {
    pub(super) stream: u32,
    pub(super) is_key: bool,
    /// Number of the media object, which starts again from zero after the largest.
    pub(super) object: u32,
    /// Place of the piece within its object.
    pub(super) at: u32,
    /// Bytes of the whole object.
    pub(super) size: u32,
    /// In milliseconds, the preroll included.
    pub(super) time: u32,
    pub(super) data: &'a [u8],
    pub(super) offset: u64,
    /// What stands behind size and time in the data that every piece of an object repeats.
    #[cfg(feature = "rewrite")]
    pub(super) extension: &'a [u8],
}

/// Bits that hold the number of payloads, in the byte in front of the first of several.
pub(super) const COUNT: u8 = 0x3F;

/// Number whose length two bits tell.
fn read_number(reader: &mut ByteReader<'_>, kind: u8) -> Result<u32> {
    match kind & 3 {
        0 => Ok(0),
        1 => reader.u8().map(u32::from),
        2 => reader.u16_le().map(u32::from),
        _ => reader.u32_le(),
    }
}

/// Lengths of the fields in front of the payloads.
struct Layout {
    replicated: u8,
    offset: u8,
    object: u8,
    length: Option<u8>,
}

/// What a packet tells of itself.
struct Header {
    flags: u8,
    properties: u8,
    /// Zero when it is as long as all others.
    length: usize,
    padding: usize,
    time: u32,
}

/// Reads the header of a packet up to its time.
fn read_header(reader: &mut ByteReader<'_>) -> Result<Header> {
    const HAS_CORRECTION: u8 = 0x80;
    const CORRECTION_LENGTH: u8 = 0xF;
    let mut flags = reader.u8()?;
    if flags & HAS_CORRECTION != 0 {
        reader.skip(usize::from(flags & CORRECTION_LENGTH))?;
        flags = reader.u8()?;
    }
    let properties = reader.u8()?;
    let length = read_number(reader, flags >> 5)? as usize;
    read_number(reader, flags >> 1)?;
    let padding = read_number(reader, flags >> 3)? as usize;
    let time = reader.u32_le()?;
    reader.skip(size_of::<u16>())?;
    Ok(Header {
        flags,
        properties,
        length,
        padding,
        time,
    })
}

/// When the packet is sent, which never decreases.
pub(super) fn send_time(data: &[u8]) -> Option<u32> {
    read_header(&mut ByteReader::new(data, 0, "ASF packet"))
        .ok()
        .map(|header| header.time)
}

/// Reads all payloads of a packet that begins at `base` in the file, those in front of an error as well.
pub(super) fn read_payloads<'a>(data: &'a [u8], base: u64, payloads: &mut Vec<Payload<'a>>) -> Result<()> {
    read(data, base, false, payloads)
}

/// The same for a packet whose end is not there.
pub(super) fn read_cut_payloads<'a>(data: &'a [u8], base: u64, payloads: &mut Vec<Payload<'a>>) -> Result<()> {
    read(data, base, true, payloads)
}

fn read<'a>(data: &'a [u8], base: u64, is_cut: bool, payloads: &mut Vec<Payload<'a>>) -> Result<()> {
    const MULTIPLE: u8 = 1;
    let mut reader = ByteReader::new(data, base, "ASF packet");
    let Header {
        flags,
        properties,
        length,
        padding,
        ..
    } = read_header(&mut reader)?;
    // some packets end before the next one begins
    let behind = if length > 0 {
        data.len().saturating_sub(length)
    } else {
        0
    };
    let mut layout = Layout {
        replicated: properties,
        offset: properties >> 2,
        object: properties >> 4,
        length: None,
    };
    let mut count = 1;
    if flags & MULTIPLE != 0 {
        let payload_flags = reader.u8()?;
        count = payload_flags & COUNT;
        layout.length = Some(payload_flags >> 6);
    }
    // GStreamer does not count the padding in the length
    let is_padded_outside = flags & MULTIPLE != 0 && behind == padding;
    let unused = if is_cut {
        // the padding is what was cut off first
        0
    } else if is_padded_outside {
        padding
    } else {
        padding.saturating_add(behind)
    };
    let body = reader
        .remaining()
        .checked_sub(unused)
        .ok_or_else(|| reader.malformed())?;
    let base = reader.offset();
    let mut reader = ByteReader::new(reader.bytes(body)?, base, "ASF payload");
    for _ in 0..count {
        let whole = payloads.len();
        if let Err(error) = read_payload(&mut reader, &layout, payloads) {
            payloads.truncate(whole);
            return Err(error);
        }
    }
    Ok(())
}

fn read_payload<'a>(reader: &mut ByteReader<'a>, layout: &Layout, payloads: &mut Vec<Payload<'a>>) -> Result<()> {
    const KEY: u8 = 0x80;
    /// Length of the replicated data that stands for several small objects in one payload.
    const COMPRESSED: u32 = 1;
    const SIZE_AND_TIME: u32 = 8;
    let stream = reader.u8()?;
    let object = read_number(reader, layout.object)?;
    let at = read_number(reader, layout.offset)?;
    let replicated = read_number(reader, layout.replicated)?;
    let mut payload = Payload {
        stream: u32::from(stream & !KEY),
        is_key: stream & KEY != 0,
        object,
        at,
        size: 0,
        time: 0,
        data: &[],
        offset: 0,
        #[cfg(feature = "rewrite")]
        extension: &[],
    };
    let mut step = None;
    if replicated == COMPRESSED {
        step = Some(u32::from(reader.u8()?));
    } else if replicated >= SIZE_AND_TIME {
        payload.size = reader.u32_le()?;
        payload.time = reader.u32_le()?;
        let extension = reader.bytes((replicated - SIZE_AND_TIME) as usize)?;
        #[cfg(feature = "rewrite")]
        {
            payload.extension = extension;
        }
        #[cfg(not(feature = "rewrite"))]
        let _ = extension;
    } else if replicated > 0 {
        return Err(reader.malformed());
    }
    let length = match layout.length {
        Some(kind) => read_number(reader, kind)? as usize,
        None => reader.remaining(),
    };
    let base = reader.offset();
    payload.offset = base;
    payload.data = reader.bytes(length)?;
    let Some(step) = step else {
        if replicated == 0 {
            payload.size = payload.data.len() as u32;
        }
        payloads.push(payload);
        return Ok(());
    };
    let mut objects = ByteReader::new(payload.data, base, "ASF payload");
    for index in 0.. {
        if objects.is_empty() {
            break;
        }
        let length = usize::from(objects.u8()?);
        payloads.push(Payload {
            object: object.wrapping_add(index),
            at: 0,
            size: length as u32,
            // the place in the object stands for the time here
            time: at.wrapping_add(step.wrapping_mul(index)),
            offset: objects.offset(),
            data: objects.bytes(length)?,
            ..payload
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn several_payloads_and_padding() {
        let mut data = vec![0x82, 0, 0, 0x09, 0x5D, 2, 1, 0, 0, 0, 9, 0, 0x42];
        // a whole object of three bytes
        data.extend([0x81, 7, 0, 0, 0, 0, 8, 3, 0, 0, 0, 40, 0, 0, 0, 3, 1, 2, 3]);
        // two small ones
        data.extend([0x02, 8, 80, 0, 0, 0, 1, 20, 4, 1, 5, 1, 6]);
        data.extend([0, 0]);
        let mut payloads = Vec::new();
        read_payloads(&data, 100, &mut payloads).unwrap();
        let found: Vec<_> = payloads
            .iter()
            .map(|p| (p.stream, p.is_key, p.object, p.time, p.size, p.data))
            .collect();
        assert_eq!(
            found,
            [
                (1, true, 7, 40, 3, &[1, 2, 3][..]),
                (2, false, 8, 80, 1, &[5]),
                (2, false, 9, 100, 1, &[6])
            ]
        );
        assert_eq!(send_time(&data), Some(1));
        assert!(read_payloads(&data[..30], 0, &mut payloads).is_err());
    }

    #[test]
    fn a_packet_can_be_shorter_than_its_place() {
        let mut data = vec![0x82, 0, 0, 0x50, 0x5D, 0, 0, 0, 0, 1, 0, 0, 0, 9, 0];
        data.extend([0x81, 7, 0, 0, 0, 0, 8, 2, 0, 0, 0, 40, 0, 0, 0, 1, 2]);
        data[5] = data.len() as u8;
        data.extend([0xFF; 20]);
        let mut payloads = Vec::new();
        read_payloads(&data, 0, &mut payloads).unwrap();
        let found: Vec<_> = payloads.iter().map(|payload| (payload.size, payload.data)).collect();
        assert_eq!(found, [(2, &[1, 2][..])]);
    }

    /// The last packet of a file by asfmux of `GStreamer` 1.28, made smaller.
    #[test]
    fn padding_may_lie_behind_the_length_of_a_packet() {
        const PADDING: usize = 30;
        let mut data = vec![0x82, 0, 0, 0x51, 0x5D, 0, 0, PADDING as u8, 0, 0, 0, 0, 0, 0, 0, 0x81];
        data.extend([0x81, 7, 0, 0, 0, 0, 8, 2, 0, 0, 0, 40, 0, 0, 0, 2, 0, 1, 2]);
        data[5] = data.len() as u8;
        data.extend([0; PADDING]);
        let mut payloads = Vec::new();
        read_payloads(&data, 0, &mut payloads).unwrap();
        assert_eq!(payloads[0].data, [1, 2]);
    }
}
