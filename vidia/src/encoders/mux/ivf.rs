//! IVF: a header of 32 bytes and every packet behind a header of 12.

use std::io::{self, Seek, SeekFrom, Write};

use crate::encoders::common::{Codec, EncodedPacket, VideoStream};

const HEADER_SIZE: u16 = 32;
const FRAME_COUNT_AT: u64 = 24;

pub(super) struct IvfMuxer<W: Write + Seek> {
    writer: W,
    frames: u32,
}

const fn fourcc(codec: Codec) -> [u8; 4] {
    match codec {
        Codec::Av1 => *b"AV01",
        Codec::Vp9 => *b"VP90",
        _ => *b"VP80",
    }
}

impl<W: Write + Seek> IvfMuxer<W> {
    pub(super) fn new(mut writer: W, stream: &VideoStream) -> io::Result<Self> {
        let size = |value: u32| u16::try_from(value).map_err(|_| io::ErrorKind::InvalidInput);
        let mut header = b"DKIF\0\0".to_vec();
        header.extend_from_slice(&HEADER_SIZE.to_le_bytes());
        header.extend_from_slice(&fourcc(stream.codec));
        header.extend_from_slice(&size(stream.width)?.to_le_bytes());
        header.extend_from_slice(&size(stream.height)?.to_le_bytes());
        header.extend_from_slice(&stream.frame_duration.denominator.to_le_bytes());
        header.extend_from_slice(&stream.frame_duration.numerator.to_le_bytes());
        header.extend_from_slice(&[0; 8]);
        writer.write_all(&header)?;
        Ok(Self { writer, frames: 0 })
    }

    pub(super) fn write(&mut self, packet: &EncodedPacket) -> io::Result<()> {
        let size = u32::try_from(packet.data.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
        self.writer.write_all(&size.to_le_bytes())?;
        self.writer.write_all(&packet.pts.to_le_bytes())?;
        self.writer.write_all(&packet.data)?;
        self.frames += 1;
        Ok(())
    }

    pub(super) fn finish(mut self) -> io::Result<W> {
        self.writer.seek(SeekFrom::Start(FRAME_COUNT_AT))?;
        self.writer.write_all(&self.frames.to_le_bytes())?;
        self.writer.seek(SeekFrom::End(0))?;
        self.writer.flush()?;
        Ok(self.writer)
    }
}
