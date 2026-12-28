//! AVI: the packets of the part in a file with nothing but sound and the list of tags. PCM is cut at any sample, all else between packets or blocks.

use super::{
    Cut, CutOptions,
    select::{Piece, Sink, chosen_track, select},
};
use crate::{
    containers::avi::{
        self,
        layout::Layout,
        writer::{AviWriter, Units},
    },
    error::{Error, Result},
    input::Input,
    media::{Codec, Track},
    output::Output,
};

/// Place of the bytes of a block in the format.
const BLOCK_BYTES: usize = 12;
/// A longer list of tags is left out.
const MAX_TAG_BYTES: u64 = 1 << 20;
/// The header of a list and its name.
const LIST_START_BYTES: usize = 12;

/// The lists INFO of the old file, each with its header.
fn lists_of_tags(input: &mut Input<'_>, layout: &Layout) -> Result<Vec<Vec<u8>>> {
    let mut lists = Vec::new();
    for place in layout.front.iter().chain(&layout.behind) {
        let len = place.end - place.start;
        let is_list = matches!(
            input.up_to(place.start, LIST_START_BYTES)?,
            [b'L', b'I', b'S', b'T', _, _, _, _, b'I', b'N', b'F', b'O']
        );
        if is_list && len <= MAX_TAG_BYTES {
            lists.push(input.exactly(place.start, len as usize, "the list INFO")?.to_vec());
        }
    }
    Ok(lists)
}

struct ChunkSink<'w> {
    /// Taken by the first packet, which tells how the length is counted.
    out: Option<Output<'w>>,
    writer: Option<AviWriter<'w>>,
    track: Track,
    format: Vec<u8>,
    tags: Vec<Vec<u8>>,
    /// 0 when every chunk is a unit of its own.
    unit_bytes: u32,
    units: u64,
}

impl ChunkSink<'_> {
    fn units_of(&self, piece: &Piece<'_>) -> Result<Units> {
        let ticks = piece.duration.cast_signed();
        let samples = self.track.time_base.to_samples(ticks, self.track.sample_rate);
        let samples = u64::try_from(samples).unwrap_or(0);
        let blocks = match self.unit_bytes {
            0 => 1,
            bytes => (piece.data.len() as u64).div_ceil(bytes.into()).max(1),
        };
        let samples = u32::try_from(samples / blocks).ok().filter(|&samples| samples > 0);
        Ok(Units {
            samples: samples.ok_or_else(|| Error::unsupported("AVI with packets of this length"))?,
            sample_rate: self.track.sample_rate,
            bytes: self.unit_bytes,
        })
    }
}

impl Sink for ChunkSink<'_> {
    fn most_hidden(&self) -> u32 {
        0
    }

    fn hides_end(&self) -> bool {
        false
    }

    fn add(&mut self, piece: Piece<'_>) -> Result<()> {
        if let Some(out) = self.out.take() {
            let mut writer = AviWriter::with_sound(out, &self.format, self.units_of(&piece)?)?;
            for list in &self.tags {
                writer.add_whole(list)?;
            }
            writer.begin_movie()?;
            self.writer = Some(writer);
        }
        self.units += match self.unit_bytes {
            0 => 1,
            bytes => piece.data.len() as u64 / u64::from(bytes),
        };
        match &mut self.writer {
            Some(writer) => writer.add_sound(&piece.data),
            None => Ok(()),
        }
    }
}

pub(super) fn write(mut input: Input<'_>, start: u64, out: Output<'_>, options: &CutOptions) -> Result<Cut> {
    let layout = Layout::read(&mut input, start)?;
    let tags = lists_of_tags(&mut input, &layout)?;
    let (mut demuxer, number) = avi::open_track(input, start, options.track.unwrap_or(0))?;
    let format = layout.sound_stream_from(number).map(|(_, _, format)| format.to_vec());
    let format = format.ok_or_else(|| Error::unsupported("AVI without sound"))?;
    // There is only one left.
    let options = &CutOptions {
        track: None,
        ..options.clone()
    };
    let track = chosen_track(&*demuxer, options)?;
    let block_bytes = format.get(BLOCK_BYTES..).and_then(<[u8]>::first_chunk);
    let block_bytes = block_bytes.map_or(0, |bytes| u16::from_le_bytes(*bytes));
    let mut sink = ChunkSink {
        out: Some(out),
        writer: None,
        unit_bytes: if matches!(track.codec, Codec::Pcm(_) | Codec::Adpcm(_) | Codec::Gsm(_)) {
            block_bytes.into()
        } else {
            0
        },
        track,
        format,
        tags,
        units: 0,
    };
    let part = select(&mut *demuxer, options, &mut sink)?;
    let units = sink.units;
    if let Some(mut writer) = sink.writer {
        writer.end_movie()?;
        writer.finish(units)?.flush()?;
    }
    Ok(part.report())
}
