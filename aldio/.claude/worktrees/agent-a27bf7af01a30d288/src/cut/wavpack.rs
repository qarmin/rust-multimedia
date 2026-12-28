//! `WavPack`: whole packets, whose blocks tell their place in the sound.

use super::{
    Cut, CutOptions,
    select::{Piece, Sink, select},
};
use crate::{
    codecs::wavpack::rewrite::forget_original,
    containers::{
        Demuxer,
        wavpack::{WavPackFile, WavPackWriter},
    },
    error::Result,
    input::Input,
    output::Output,
};

impl Sink for WavPackWriter<'_> {
    fn most_hidden(&self) -> u32 {
        0
    }

    fn hides_end(&self) -> bool {
        false
    }

    fn add(&mut self, piece: Piece<'_>) -> Result<()> {
        let mut packet = piece.data.into_owned();
        forget_original(&mut packet);
        self.write_packet(packet, piece.duration as u32)
    }
}

pub(super) fn write(input: Input<'_>, start: u64, out: Output<'_>, options: &CutOptions) -> Result<Cut> {
    let WavPackFile { mut demuxer, end, .. } = WavPackFile::open(input, start)?;
    let mut writer = WavPackWriter::new(out);
    let part = select(&mut demuxer, options, &mut writer)?;
    writer.finish()?;
    let size = demuxer.source_size();
    writer.out.copy(demuxer.input(), end..size)?;
    writer.out.flush()?;
    Ok(part.report())
}
