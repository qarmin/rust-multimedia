//! Files of nothing but frames that tell their length: AAC in ADTS, AC-3, SBC and TrueHD. They cannot say that a part of a frame is not to be played.

use super::{
    Cut, CutOptions,
    select::{Piece, Sink, select},
};
#[cfg(any(feature = "ac3", feature = "sbc", feature = "truehd"))]
use crate::containers::framed::{FramedDemuxer, Syntax};
use crate::{containers::Demuxer, error::Result, input::Input, output::Output};

struct FrameSink<'w> {
    out: Output<'w>,
    /// The list of the channels, which the first frame may have to tell.
    #[cfg(feature = "aac")]
    program: Option<Vec<u8>>,
}

impl<'w> FrameSink<'w> {
    const fn new(out: Output<'w>) -> Self {
        Self {
            out,
            #[cfg(feature = "aac")]
            program: None,
        }
    }
}

impl Sink for FrameSink<'_> {
    fn most_hidden(&self) -> u32 {
        0
    }

    fn hides_end(&self) -> bool {
        false
    }

    fn add(&mut self, piece: Piece<'_>) -> Result<()> {
        #[cfg(feature = "aac")]
        if let Some(program) = self.program.take()
            && let Some(first) = crate::codecs::aac::rewrite::with_program(&piece.data, &program)
        {
            return self.out.write(&first);
        }
        self.out.write(&piece.data)
    }
}

#[cfg(feature = "aac")]
pub(super) fn write_adts(input: Input<'_>, start: u64, out: Output<'_>, options: &CutOptions) -> Result<Cut> {
    let mut demuxer = crate::containers::adts::open_adts(input, start)?;
    let mut sink = FrameSink::new(out);
    sink.program = Some(demuxer.track().codec_config.clone());
    let part = select(&mut demuxer, options, &mut sink)?;
    let tags = demuxer.end()..demuxer.source_size();
    sink.out.copy(demuxer.input(), tags)?;
    sink.out.flush()?;
    Ok(part.report())
}

#[cfg(feature = "ac3")]
pub(super) fn write_ac3(input: Input<'_>, start: u64, out: Output<'_>, options: &CutOptions) -> Result<Cut> {
    write(crate::containers::ac3::open_ac3(input, start)?, out, options)
}

#[cfg(feature = "sbc")]
pub(super) fn write_sbc(input: Input<'_>, start: u64, out: Output<'_>, options: &CutOptions) -> Result<Cut> {
    write(crate::containers::sbc::open_sbc(input, start)?, out, options)
}

#[cfg(feature = "truehd")]
pub(super) fn write_truehd(input: Input<'_>, start: u64, out: Output<'_>, options: &CutOptions) -> Result<Cut> {
    write(crate::containers::truehd::open_truehd(input, start)?, out, options)
}

/// Frames that need nothing but themselves.
#[cfg(any(feature = "ac3", feature = "sbc", feature = "truehd"))]
fn write<S: Syntax>(mut demuxer: FramedDemuxer<'_, S>, out: Output<'_>, options: &CutOptions) -> Result<Cut> {
    let mut sink = FrameSink::new(out);
    let part = select(&mut demuxer, options, &mut sink)?;
    let tags = demuxer.end()..demuxer.source_size();
    sink.out.copy(demuxer.input(), tags)?;
    sink.out.flush()?;
    Ok(part.report())
}
