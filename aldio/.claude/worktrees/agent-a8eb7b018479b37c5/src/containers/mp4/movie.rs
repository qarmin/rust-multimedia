//! The box `moov`: tracks and what is common to them.

use std::ops::Range;

use super::{
    boxes::{self, BoxPlace, Kind},
    entry::SoundEntry,
    tables::SampleTable,
};
use crate::{
    error::{Error, Result},
    input::Input,
    media::{Codec, TimeBase},
};

#[derive(Debug)]
pub(crate) struct SoundTrack {
    /// Where the body of its box begins.
    #[cfg(feature = "repair")]
    pub(crate) place: u64,
    /// The entry of the codec with its header.
    #[cfg(feature = "repair")]
    pub(crate) entry_place: Range<u64>,
    /// Number that fragments use.
    pub(crate) number: u32,
    pub(crate) entry: SoundEntry,
    pub(crate) time_base: TimeBase,
    pub(crate) table: SampleTable,
    pub(crate) edit: Edit,
}

/// The part of a track that is to be played, in ticks of the track.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Edit {
    pub(crate) start: i64,
    pub(crate) end: Option<i64>,
}

const SOUND: Kind = *b"soun";
/// Version and flags.
const FULL_BOX_BYTES: usize = 4;

/// Reads the tracks of sound.
pub(super) fn read_tracks(input: &mut Input<'_>, movie: &Range<u64>, is_quicktime: bool) -> Result<Vec<SoundTrack>> {
    let mut tracks = Vec::new();
    let movie_rate = match boxes::find(input, movie, &[*b"mvhd"])? {
        Some(header) => read_time_rate(input, &header)?,
        None => 1,
    };
    let mut gapless = None;
    for part in boxes::all(input, movie.clone())? {
        match &part.kind {
            b"trak" => {
                if let Some(track) = read_track(input, &part.body, movie_rate, is_quicktime)? {
                    tracks.push(track);
                }
            }
            b"udta" => gapless = read_gapless(input, &part.body)?,
            _ => {}
        }
    }
    if let (Some((delay, samples)), [track]) = (gapless, &mut tracks[..])
        && track.edit.start == 0
    {
        let rate = track.entry.sample_rate;
        let ticks = |samples: u64| {
            let samples = i64::try_from(samples).unwrap_or(i64::MAX);
            track.time_base.ticks_of_samples(samples, rate)
        };
        track.edit = Edit {
            start: ticks(delay),
            end: Some(ticks(delay.saturating_add(samples))),
        };
    }
    Ok(tracks)
}

/// Ticks in a second, from `mvhd` or `mdhd`.
fn read_time_rate(input: &mut Input<'_>, header: &BoxPlace) -> Result<u32> {
    let mut fields = header.read(input, "the header of a track")?;
    let is_long = fields.array::<FULL_BOX_BYTES>()?.first() == Some(&1);
    fields.bytes(if is_long { 16 } else { 8 })?;
    fields.u32()
}

/// `None` for tracks of another kind.
fn read_track(
    input: &mut Input<'_>,
    track: &Range<u64>,
    movie_rate: u32,
    is_quicktime: bool,
) -> Result<Option<SoundTrack>> {
    let Some(media) = boxes::find(input, track, &[*b"mdia"])? else {
        return Ok(None);
    };
    let Some(handler) = boxes::find(input, &media.body, &[*b"hdlr"])? else {
        return Ok(None);
    };
    let mut fields = handler.read(input, "the kind of a track")?;
    fields.bytes(FULL_BOX_BYTES + 4)?;
    if fields.array::<4>()? != SOUND {
        return Ok(None);
    }
    let missing = || Error::damaged("the description of a track is not complete", track.start);
    let header = boxes::find(input, &media.body, &[*b"mdhd"])?.ok_or_else(missing)?;
    let time_rate = read_time_rate(input, &header)?;
    let time_base = TimeBase::of_samples(time_rate);
    let number = match boxes::find(input, track, &[*b"tkhd"])? {
        Some(header) => {
            let mut fields = header.read(input, "the header of a track")?;
            let is_long = fields.array::<FULL_BOX_BYTES>()?.first() == Some(&1);
            fields.bytes(if is_long { 16 } else { 8 })?;
            fields.u32()?
        }
        None => 0,
    };
    let tables = boxes::find(input, &media.body, &[*b"minf", *b"stbl"])?.ok_or_else(missing)?;
    let tables = boxes::all(input, tables.body)?;
    let find = |kinds: &[Kind]| tables.iter().find(|table| kinds.contains(&table.kind));

    let descriptions = find(&[*b"stsd"]).ok_or_else(missing)?;
    let mut fields = descriptions.read(input, "the description of a track")?;
    let is_version_1 = fields.array::<FULL_BOX_BYTES>()?.first() == Some(&1);
    fields.u32()?;
    let place = fields.offset()..descriptions.body.end;
    let entry = boxes::first(input, place)?.ok_or_else(missing)?;
    #[cfg(feature = "repair")]
    let entry_place = entry.start..entry.body.end;
    let mut entry = SoundEntry::read(input, &entry, is_quicktime || !is_version_1)?;
    if entry.sample_rate == 0 {
        entry.sample_rate = time_rate.max(1);
    }

    let cancel = input.control().cancel.clone();
    let mut table = SampleTable::default();
    if let Some(sizes) = find(&[*b"stsz", *b"stz2"]) {
        let is_compact = sizes.kind == *b"stz2";
        table.read_sizes(&mut sizes.read(input, "the sizes of samples")?, is_compact, &cancel)?;
    }
    if let Codec::Pcm(layout) = entry.codec {
        table.set_size(u32::from(layout.bytes) * u32::from(entry.channels.count()));
    }
    if let Some(times) = find(&[*b"stts"]) {
        table.read_times(&mut times.read(input, "the times of samples")?, &cancel)?;
    }
    let mut offsets = Vec::new();
    if let Some(places) = find(&[*b"stco", *b"co64"]) {
        let is_long = places.kind == *b"co64";
        let mut fields = places.read(input, "the places of samples")?;
        fields.bytes(FULL_BOX_BYTES)?;
        let count = fields.u32()? as usize;
        let bytes = if is_long { 8 } else { 4 };
        for index in 0..count.min(fields.left() / bytes) {
            cancel.check_step(index)?;
            offsets.push(if is_long {
                fields.u64()?
            } else {
                u64::from(fields.u32()?)
            });
        }
    }
    if let Some(groups) = find(&[*b"stsc"]) {
        table.read_chunks(&mut groups.read(input, "the groups of samples")?, &offsets, &cancel)?;
    }
    if let Some(block) = entry.block {
        table.group(block.bytes, block.samples);
    }
    let edit = match boxes::find(input, track, &[*b"edts", *b"elst"])? {
        Some(edits) => read_edit(input, &edits, movie_rate, time_base)?,
        None => Edit::default(),
    };
    Ok(Some(SoundTrack {
        #[cfg(feature = "repair")]
        place: track.start,
        #[cfg(feature = "repair")]
        entry_place,
        number,
        entry,
        time_base,
        table,
        edit,
    }))
}

/// Reads the only edit that plays something; of several ones just the start is taken.
fn read_edit(input: &mut Input<'_>, edits: &BoxPlace, movie_rate: u32, unit: TimeBase) -> Result<Edit> {
    let mut fields = edits.read(input, "the list of edits")?;
    let is_long = fields.array::<FULL_BOX_BYTES>()?.first() == Some(&1);
    let count = fields.u32()? as usize;
    let bytes = if is_long { 20 } else { 12 };
    let mut edit = None;
    for _ in 0..count.min(fields.left() / bytes) {
        let (duration, start) = if is_long {
            (fields.u64()?, fields.u64()?.cast_signed())
        } else {
            (u64::from(fields.u32()?), i64::from(fields.u32()?.cast_signed()))
        };
        fields.u32()?;
        if start < 0 {
            // Silence in front of the sound, which only lines tracks up.
            continue;
        }
        if let Some(Edit { end, .. }) = &mut edit {
            *end = None;
            break;
        }
        // The duration is rounded to the ticks of the movie, which often are longer; 0 stands for everything.
        let ticks = i64::try_from(duration).ok().filter(|&duration| duration > 0);
        let end = ticks.map(|ticks| {
            let movie = TimeBase::of_samples(movie_rate);
            let is_exact = unit.in_unit(1, movie) >= 1 && movie.in_unit(unit.in_unit(1, movie), unit) == 1;
            let ticks = movie.in_unit(ticks.saturating_add(i64::from(!is_exact)), unit);
            start.saturating_add(ticks)
        });
        edit = Some(Edit { start, end });
    }
    Ok(edit.unwrap_or_default())
}

/// Delay and length in samples, as iTunes writes them into a comment.
fn read_gapless(input: &mut Input<'_>, user_data: &Range<u64>) -> Result<Option<(u64, u64)>> {
    const NAME: &[u8] = b"iTunSMPB";
    /// Longer values are something else.
    const MAX_BYTES: u64 = 1 << 10;
    let Some(list) = find_metadata(input, user_data)? else {
        return Ok(None);
    };
    for item in boxes::all(input, list)? {
        if item.kind != *b"----" || item.body.end - item.body.start > MAX_BYTES {
            continue;
        }
        let parts = boxes::all(input, item.body)?;
        let find = |kind: Kind| parts.iter().find(|part| part.kind == kind);
        let (Some(name), Some(value)) = (find(*b"name"), find(*b"data")) else {
            continue;
        };
        let mut fields = name.read(input, "the name of a tag")?;
        fields.bytes(FULL_BOX_BYTES)?;
        if fields.bytes(fields.left())? != NAME {
            continue;
        }
        let mut fields = value.read(input, "a tag")?;
        // Its type and language.
        fields.bytes(8)?;
        let text = String::from_utf8_lossy(fields.bytes(fields.left())?).into_owned();
        let mut numbers = text
            .split_ascii_whitespace()
            .map(|number| u64::from_str_radix(number, 16).ok());
        let numbers = (numbers.nth(1).flatten(), numbers.nth(1).flatten());
        if let (Some(delay), Some(samples)) = numbers {
            return Ok(Some((delay, samples)).filter(|&(_, samples)| samples > 0));
        }
    }
    Ok(None)
}

/// The box `ilst` with the tags. QuickTime leaves out the version of the box around it.
fn find_metadata(input: &mut Input<'_>, user_data: &Range<u64>) -> Result<Option<Range<u64>>> {
    let Some(meta) = boxes::find(input, user_data, &[*b"meta"])? else {
        return Ok(None);
    };
    for skipped in [FULL_BOX_BYTES as u64, 0] {
        let place = (meta.body.start + skipped).min(meta.body.end)..meta.body.end;
        if let Some(list) = boxes::find(input, &place, &[*b"ilst"])? {
            return Ok(Some(list.body));
        }
    }
    Ok(None)
}
