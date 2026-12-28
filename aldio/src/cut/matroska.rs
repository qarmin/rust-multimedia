//! Matroska and `WebM`: the packets of one track in new clusters. The track tells how much of the start is not to be played, the last block the same of the end.

use super::{
    Cut, CutOptions,
    frames::{Renumbering, config_of_part, renumbered},
    select::{Part, Piece, Sink, chosen_track, select},
};
use crate::{
    containers::matroska::{Content, MatroskaDemuxer, SegmentWriter, packing::Packing},
    error::{Error, Result},
    input::Input,
    media::{Codec, Track},
    output::Output,
};

const NANOSECONDS: i128 = 1_000_000_000;

struct BlockSink<'w> {
    out: Output<'w>,
    writer: SegmentWriter,
    numbering: Option<Renumbering>,
    number: u64,
    /// Nanoseconds of a tick of the file.
    scale: u64,
    /// Ticks of the packets in a second.
    rate: u32,
    /// Only of the kinds that belong to the codec; the others are undone.
    packing: Packing,
    first: Option<i64>,
    /// The last packet, whose block may have to tell that a part of it is not to be played.
    last: Option<(i64, Vec<u8>)>,
}

fn nanoseconds(samples: i64, rate: u32) -> i64 {
    let rate = i128::from(rate.max(1));
    ((i128::from(samples) * NANOSECONDS + rate / 2) / rate) as i64
}

impl Sink for BlockSink<'_> {
    fn most_hidden(&self) -> u32 {
        u32::MAX
    }

    fn hides_end(&self) -> bool {
        true
    }

    fn keeps_gaps(&self) -> bool {
        true
    }

    fn add(&mut self, piece: Piece<'_>) -> Result<()> {
        self.write_last(0)?;
        let first = *self.first.get_or_insert(piece.time);
        let data = renumbered(&mut self.numbering, piece.data, piece.offset)?;
        self.last = Some((piece.time - first, data.into_owned()));
        Ok(())
    }
}

impl BlockSink<'_> {
    /// `unplayed` counts samples at the end.
    fn write_last(&mut self, unplayed: i64) -> Result<()> {
        let Some((time, data)) = self.last.take() else {
            return Ok(());
        };
        let scale = i64::try_from(self.scale).unwrap_or(i64::MAX).max(1);
        let ticks = (nanoseconds(time, self.rate) + scale / 2) / scale;
        let discarded = nanoseconds(unplayed, self.rate);
        let what = "a packet that cannot be written as Matroska asks for";
        let content = Content::New(self.packing.pack(data).ok_or_else(|| Error::unsupported(what))?);
        // Nothing is copied from the old file, so the writer does not need it.
        let place = (self.number, ticks, discarded);
        self.writer.add(&mut Input::empty(), place, content, &mut self.out)
    }
}

pub(super) fn write(input: Input<'_>, start: u64, mut out: Output<'_>, options: &CutOptions) -> Result<Cut> {
    let mut demuxer = MatroskaDemuxer::open(input, start)?;
    let track = chosen_track(&demuxer, options)?;
    let stream = demuxer
        .streams()
        .find(|(other, ..)| other.id == track.id)
        .map(|(_, stream, _)| (stream.number, stream.packing.of_codec()));
    let (number, packing) = stream.ok_or_else(|| Error::damaged("the track has no number", start))?;
    let description = demuxer.description();
    let scale = description.scale;
    let writer = SegmentWriter::start_with_one(description, number, demuxer.input(), &mut out)?;
    let mut sink = BlockSink {
        out,
        writer,
        numbering: Renumbering::new(&track)?,
        number,
        scale,
        rate: track.time_base.denominator(),
        packing,
        first: None,
        last: None,
    };
    let part = select(&mut demuxer, options, &mut sink)?;
    sink.write_last(part.last - part.end)?;
    let BlockSink {
        mut out,
        mut writer,
        rate,
        ..
    } = sink;
    writer.set_delay(nanoseconds(part.start - part.first, rate).unsigned_abs(), &mut out)?;
    if let Some(config) = config_of(&track, &part) {
        writer.replace_config(&track.codec_config, &config, &mut out)?;
    }
    for element in demuxer.tops_behind()? {
        writer.copy_top(demuxer.input(), element, &mut out)?;
    }
    let duration = nanoseconds(part.end - part.first, rate) as f64 / scale as f64;
    writer.finish(demuxer.input(), duration, &mut out)?;
    out.flush()?;
    Ok(part.report())
}

/// The configuration when it tells something about the whole sound.
fn config_of(track: &Track, part: &Part) -> Option<Vec<u8>> {
    match track.codec {
        Codec::Flac => config_of_part(track),
        #[cfg(any(feature = "opus", feature = "ogg"))]
        Codec::Opus => {
            let mut config = track.codec_config.clone();
            crate::codecs::opus::set_skip(&mut config, u16::try_from(part.hidden_at_start()).unwrap_or(u16::MAX))?;
            Some(config)
        }
        _ => None,
    }
}
