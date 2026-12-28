//! The list of channels that a frame may begin with.

use super::{
    ElementId, Fault,
    adts::AdtsHeader,
    config::{self, AacConfig},
};
use crate::{bits::BitReader, samples::Channels};

/// What a decoder needs of the first frame of ADTS when its header does not tell the channels.
pub(crate) fn start_of_adts(frame: &[u8]) -> Option<(Channels, &[u8])> {
    let header = AdtsHeader::parse(frame)?;
    if header.channel_configuration() != 0 {
        return None;
    }
    let config = AacConfig::of_adts_start(frame)?.ok()?;
    let program = program_of(frame.get(header.bytes()..)?)?;
    let start = frame.get(..header.bytes() + program.len())?;
    Some((config.channels(), start)).filter(|(channels, _)| channels.count() > 0)
}

/// The bytes at the start of a frame that hold the list of channels. It ends with a whole byte.
pub(super) fn program_of(body: &[u8]) -> Option<&[u8]> {
    let mut reader = BitReader::new(body);
    if !matches!(ElementId::read(&mut reader), ElementId::Program) {
        return None;
    }
    skip_program(&mut reader).ok()?;
    body.get(..reader.align())
}

/// The list of channels when a frame begins with it.
pub(super) fn first_program(body: &[u8]) -> Option<Result<Vec<config::Element>, Fault>> {
    let mut reader = BitReader::new(program_of(body)?);
    ElementId::read(&mut reader);
    Some(config::read_program(&mut reader))
}

pub(super) fn skip_program(reader: &mut BitReader<'_>) -> Result<(), Fault> {
    config::read_program(reader)?;
    skip_comment(reader);
    Ok(())
}

/// A list of channels ends with a comment.
pub(super) fn skip_comment(reader: &mut BitReader<'_>) {
    reader.align();
    let bytes = reader.bits(8) as usize;
    reader.skip_far(8 * bytes);
}
