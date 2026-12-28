//! CAF: the old chunks around the packets of the part and a new table of them, which tells what is not to be played.

use super::{
    Cut, CutOptions,
    frames::{Renumbering, renumbered},
    select::{Piece, Sink, select},
};
use crate::{
    containers::caf::{
        CafDemuxer,
        remains::{Remains, header},
    },
    error::Result,
    input::Input,
    media::Codec,
    output::Output,
};

const EDIT_COUNT: [u8; 4] = [0; 4];

struct CafSink<'w> {
    out: Output<'w>,
    numbering: Option<Renumbering>,
    /// Bytes and samples of every packet, unless it is PCM.
    packets: Vec<(u32, u32)>,
    is_pcm: bool,
    bytes: u64,
}

impl Sink for CafSink<'_> {
    fn most_hidden(&self) -> u32 {
        u32::MAX
    }

    fn hides_end(&self) -> bool {
        true
    }

    fn add(&mut self, piece: Piece<'_>) -> Result<()> {
        let data = renumbered(&mut self.numbering, piece.data, piece.offset)?;
        if !self.is_pcm {
            let samples = u32::try_from(piece.duration).unwrap_or(u32::MAX);
            self.packets.push((data.len() as u32, samples));
        }
        self.bytes += data.len() as u64;
        self.out.write(&data)
    }
}

pub(super) fn write(mut input: Input<'_>, start: u64, mut out: Output<'_>, options: &CutOptions) -> Result<Cut> {
    let mut remains = Remains::read(&mut input, start)?;
    remains.copy_start(&mut input, &mut out)?;
    let mut demuxer = CafDemuxer::open(input, start)?;
    let place = out.position()?;
    out.write(&header(*b"data", 0))?;
    out.write(&EDIT_COUNT)?;
    let mut sink = CafSink {
        out,
        numbering: Renumbering::new(&remains.track)?,
        packets: Vec::new(),
        is_pcm: matches!(remains.track.codec, Codec::Pcm(_)),
        bytes: 0,
    };
    let part = select(&mut demuxer, options, &mut sink)?;
    let mut out = sink.out;
    out.overwrite(place, &header(*b"data", sink.bytes + EDIT_COUNT.len() as u64))?;
    if !sink.is_pcm {
        remains.priming = u32::try_from(part.start - part.first).unwrap_or(u32::MAX);
        out.write(&remains.table(&sink.packets, (part.end - part.start).unsigned_abs()))?;
    }
    remains.copy_end(demuxer.input(), &mut out)?;
    out.flush()?;
    Ok(part.report())
}
