//! Monkey's Audio: whole frames, which have several seconds.

use super::{
    Cut, CutOptions,
    select::{Piece, Sink, select},
};
use crate::{
    containers::{
        Demuxer,
        ape::{ApeDemuxer, ApeWriter},
    },
    error::Result,
    input::Input,
    output::Output,
};

impl Sink for ApeWriter<'_> {
    fn most_hidden(&self) -> u32 {
        0
    }

    fn hides_end(&self) -> bool {
        false
    }

    fn add(&mut self, piece: Piece<'_>) -> Result<()> {
        self.write_frame(&piece.data, piece.duration as u32)
    }
}

pub(super) fn write(input: Input<'_>, start: u64, out: Output<'_>, options: &CutOptions) -> Result<Cut> {
    let mut demuxer = ApeDemuxer::open(input, start)?;
    let (header, frames) = (demuxer.header.clone(), demuxer.told_frames());
    let mut writer = ApeWriter::new(out, demuxer.input(), header, frames, false)?;
    let part = select(&mut demuxer, options, &mut writer)?;
    writer.finish(&[])?;
    let (end, size) = (demuxer.end, demuxer.source_size());
    writer.out.copy(demuxer.input(), end..size)?;
    writer.out.flush()?;
    Ok(part.report())
}
