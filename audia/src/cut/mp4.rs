//! MP4 and QuickTime: the packets of one track, the old description with new tables, and an edit that tells what is to be played.

use super::{
    Cut, CutOptions,
    frames::{Renumbering, config_of_part, renumbered},
    select::{Part, Piece, Sink, chosen_track, select},
};
use crate::{
    containers::mp4::{
        Edit, Mp4Demuxer, Remains, Units, in_plain_form,
        writer::{self, Blocks, Layout, NewSound, Place},
    },
    error::{Error, Result},
    input::Input,
    media::Codec,
    output::Output,
};

struct Mp4Sink<'w> {
    out: Output<'w>,
    numbering: Option<Renumbering>,
    /// For codecs whose packets are listed.
    places: Vec<Place>,
    /// Sound that is one piece: bytes and ticks.
    is_blocks: bool,
    first: Option<(u32, u32)>,
    /// End of the last packet, in ticks of the old file.
    end: Option<i64>,
    bytes: u64,
    start: u64,
}

impl Sink for Mp4Sink<'_> {
    fn most_hidden(&self) -> u32 {
        u32::MAX
    }

    fn hides_end(&self) -> bool {
        true
    }

    fn keeps_gaps(&self) -> bool {
        !self.is_blocks
    }

    fn add(&mut self, piece: Piece<'_>) -> Result<()> {
        let gap = self.end.map_or(0, |end| piece.time.saturating_sub(end).max(0));
        self.end = Some(piece.end());
        // a packet lasts until the next one begins, as in the old file
        if let Some(last) = self.places.last_mut() {
            last.duration = last.duration.saturating_add(u32::try_from(gap).unwrap_or(u32::MAX));
        }
        let duration = u32::try_from(piece.duration).unwrap_or(u32::MAX);
        let data = renumbered(&mut self.numbering, piece.data, piece.offset)?;
        let bytes = data.len() as u32;
        if !self.is_blocks {
            self.places.push(Place {
                offset: self.start + self.bytes,
                bytes,
                duration,
            });
        }
        self.first.get_or_insert((bytes, duration));
        self.bytes += u64::from(bytes);
        self.out.write(&data)
    }
}

pub(super) fn write(input: Input<'_>, start: u64, mut out: Output<'_>, options: &CutOptions) -> Result<Cut> {
    let mut input = in_plain_form(input, start)?;
    let remains = Remains::read(&mut input, start)?;
    let mut demuxer = Mp4Demuxer::open(input, start)?;
    let track = chosen_track(&demuxer, options)?;
    let missing = || Error::damaged("the description of the sound (moov) cannot be read", start);
    let movie = remains.movie.clone().ok_or_else(missing)?;
    let sound = remains.sounds.get(track.id as usize).ok_or_else(missing)?;
    // Old files of QuickTime have none.
    if let Some(place) = &remains.file_type {
        out.copy(demuxer.input(), place.clone())?;
    }
    let header_place = out.position()?;
    out.write(&writer::long_header(*b"mdat", 0))?;
    let mut sink = Mp4Sink {
        start: out.position()?,
        out,
        numbering: Renumbering::new(&track)?,
        places: Vec::new(),
        is_blocks: matches!(track.codec, Codec::Pcm(_) | Codec::Adpcm(_) | Codec::Gsm(_)),
        first: None,
        end: None,
        bytes: 0,
    };
    let part = select(&mut demuxer, options, &mut sink)?;
    sink.out
        .overwrite(header_place, &writer::long_header(*b"mdat", sink.bytes))?;
    let config = config_of_part(&part.track);
    let description = demuxer.last_description(track.id).checked_sub(1);
    let other = description.and_then(|index| sound.others.get(index));
    let (used, place) = other.map_or((&sound.entry, &sound.entry_place), |other| (&other.entry, &other.place));
    let inner = match used.units() {
        Units::Blocks { samples, .. } => sound.table.inner.map(|(bytes, _)| (bytes, samples)),
        Units::Samples { .. } | Units::Packets => None,
    };
    let entry = if track.codec == Codec::Opus || !sound.table.uses_only_first() {
        let len = usize::try_from(place.end - place.start).unwrap_or(usize::MAX);
        let mut entry = demuxer
            .input()
            .exactly(place.start, len, "the description of a track")?
            .to_vec();
        if track.codec == Codec::Opus {
            writer::set_opus_skip(&mut entry, part.hidden_at_start());
        }
        Some(entry)
    } else {
        None
    };
    let layout = if sink.is_blocks {
        Layout::Blocks(blocks_of(&sink, &part, inner)?)
    } else {
        Layout::Places(sink.places)
    };
    let new = NewSound {
        place: sound.place,
        layout,
        time_rate: part.track.time_base.denominator(),
        edit: Some(Edit {
            start: part.start - part.first,
            end: Some(part.end - part.first),
        }),
        config: config.map(|new| (part.track.codec_config.clone(), new)),
        entry,
    };
    let hidden = [part.hidden_at_start(), part.hidden_at_end()];
    let played = part.samples(part.end - part.start).unsigned_abs();
    let mut new_movie = writer::rewrite_movie(demuxer.input(), &movie, &[new], None)?;
    writer::correct_gapless(&mut new_movie, hidden, played);
    let mut out = sink.out;
    out.write(&new_movie)?;
    out.flush()?;
    Ok(part.report())
}

fn blocks_of(sink: &Mp4Sink<'_>, part: &Part, inner: Option<(u32, u32)>) -> Result<Blocks> {
    let nothing = || Error::damaged("the blocks have no size", 0);
    let (first_bytes, first_ticks) = sink.first.ok_or_else(nothing)?;
    let bytes = match part.track.codec {
        Codec::Pcm(layout) => u32::from(layout.bytes) * u32::from(part.track.channels.count()),
        _ => first_bytes,
    };
    let (sample_bytes, samples) = inner.unwrap_or((bytes, 1));
    let units = u64::from(first_bytes / bytes.max(1)) * u64::from(samples);
    let ticks = u64::from(first_ticks).checked_div(units).ok_or_else(nothing)?;
    Ok(Blocks {
        offset: sink.start,
        count: sink.bytes / u64::from(bytes.max(1)),
        bytes,
        sample_bytes,
        samples,
        sample_duration: ticks as u32,
    })
}
