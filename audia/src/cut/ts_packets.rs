//! Opus, PCM and AAC in LATM inside of MPEG-TS: packets get headers of their own again. Those of Opus tell how many samples are not to be played, so any part of it can be cut out.

use super::{
    Cut, CutOptions,
    select::{Piece, Sink, chosen_track, select},
};
use crate::{
    containers::{
        mpeg_ts::Framing,
        pieces::{Kind, open_stream},
    },
    error::Result,
    input::Input,
    output::Output,
    samples::time_to_samples,
};

struct PacketSink<'w> {
    out: Output<'w>,
    framing: Framing,
    /// First sample of the wanted part.
    start: i64,
    /// The last packet and its samples that are not to be played at the start. It waits, because it may be the one that tells about the end.
    last: Option<(Vec<u8>, u32)>,
}

impl PacketSink<'_> {
    fn write_last(&mut self, hidden_at_end: u32) -> Result<()> {
        match self.last.take() {
            Some((packet, hidden)) => self.out.write(&self.framing.frame(&packet, (hidden, hidden_at_end))?),
            None => Ok(()),
        }
    }
}

impl Sink for PacketSink<'_> {
    fn most_hidden(&self) -> u32 {
        // Of `OpusHead`, into which the headers are translated.
        if self.framing.can_hide() { u16::MAX.into() } else { 0 }
    }

    fn hides_end(&self) -> bool {
        self.framing.can_hide()
    }

    fn add(&mut self, piece: Piece<'_>) -> Result<()> {
        self.write_last(0)?;
        let hidden = if self.framing.can_hide() {
            let before = self.start.saturating_sub(piece.time).max(0).unsigned_abs();
            before.min(piece.duration) as u32
        } else {
            0
        };
        self.last = Some((piece.data.into_owned(), hidden));
        Ok(())
    }
}

/// `sound` is what the units hold.
pub(super) fn write(sound: Input<'_>, kind: Kind, out: Output<'_>, options: &CutOptions) -> Result<Cut> {
    let mut demuxer = open_stream(kind, sound)?;
    let track = chosen_track(&*demuxer, options)?;
    let mut sink = PacketSink {
        out,
        framing: Framing::new(kind, &track)?,
        start: i64::try_from(time_to_samples(options.start, track.sample_rate)).unwrap_or(i64::MAX),
        last: None,
    };
    let part = select(&mut *demuxer, options, &mut sink)?;
    sink.write_last(u32::try_from(part.hidden_at_end()).unwrap_or(0))?;
    sink.out.flush()?;
    Ok(part.report())
}
