//! Native FLAC: whole frames with new numbers behind a new description, whose MD5 is that of the part.

use md5::{Digest, Md5};

use super::{
    Cut, CutOptions,
    frames::Renumbering,
    select::{Piece, Sink, select},
};
use crate::{
    codecs::flac::{FrameDecoder, FrameHeader, StreamFormat},
    containers::{
        Demuxer,
        flac::{FlacDemuxer, FlacWriter},
    },
    error::{Error, Result},
    input::Input,
    output::Output,
    samples::AudioBuffer,
};

struct FlacSink<'w> {
    writer: FlacWriter<'w>,
    numbering: Renumbering,
    format: StreamFormat,
    md5: Md5,
    decoder: FrameDecoder,
    samples: AudioBuffer,
    bytes: Vec<u8>,
}

impl Sink for FlacSink<'_> {
    fn most_hidden(&self) -> u32 {
        0
    }

    fn hides_end(&self) -> bool {
        false
    }

    fn add(&mut self, piece: Piece<'_>) -> Result<()> {
        let offset = piece.offset;
        self.decoder
            .decode(&piece.data, Some(self.format), None, &mut self.samples)
            .map_err(|fault| Error::damaged(fault, offset))?;
        self.bytes.clear();
        self.samples.write_bytes(&mut self.bytes);
        self.md5.update(&self.bytes);
        let block = FrameHeader::parse(&piece.data).map_or(0, |header| header.block_size);
        let frame = self.numbering.apply(piece.data, offset)?;
        self.writer.write_frame(&frame, block)
    }
}

pub(super) fn write(input: Input<'_>, start: u64, out: Output<'_>, options: &CutOptions) -> Result<Cut> {
    let mut demuxer = FlacDemuxer::open(input, start)?;
    let format = demuxer.format();
    let frames_end = demuxer.frames().end;
    let (blocks, _) = demuxer.blocks();
    let blocks: Vec<_> = blocks.iter().copied().filter(|block| !block.is_cue_sheet()).collect();
    let mut sink = FlacSink {
        writer: FlacWriter::new(out, demuxer.input(), &blocks)?,
        numbering: Renumbering::of_stream(demuxer.numbering()),
        format,
        md5: Md5::new(),
        decoder: FrameDecoder::default(),
        samples: AudioBuffer::default(),
        bytes: Vec::new(),
    };
    let part = select(&mut demuxer, options, &mut sink)?;
    let mut out = sink.writer.finish(format, Some(sink.md5.finalize().into()))?;
    let size = demuxer.source_size();
    out.copy(demuxer.input(), frames_end..size)?;
    out.flush()?;
    Ok(part.report())
}
