//! The box `moov`: tracks and what is common to them.

use alloc::{string::String, vec, vec::Vec};
use core::ops::Range;

use super::{
    boxes::{self, BoxPlace, Kind},
    entry::SoundEntry,
    languages::letters_of,
    tables::{SampleTable, Units},
};
use crate::{
    error::{Error, ErrorKind, Result},
    input::Input,
    media::{Codec, TimeBase, TrackLabel},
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
    /// Descriptions of other chunks, in the order of their numbers in the table, which begin with 1.
    pub(crate) others: Vec<Described>,
    pub(crate) time_base: TimeBase,
    pub(crate) table: SampleTable,
    pub(crate) edit: Edit,
    pub(crate) label: TrackLabel,
}

impl SoundTrack {
    /// Corrects what `GStreamer` writes into the list of edits. All samples have to be known.
    pub(super) fn correct_edit(&mut self, has_fragments: bool) {
        let delay = self
            .time_base
            .ticks_of_samples(self.entry.delay.into(), self.entry.sample_rate);
        let Edit { start, end } = &mut self.edit;
        let old_end = self.table.end();
        if self.entry.codec == Codec::Opus && self.table.add_delay(delay) {
            *end = end.filter(|&end| end < old_end).map(|end| end.saturating_add(delay));
            if *start != delay {
                *start = start.saturating_add(delay);
            }
        }
        // It tells the length of the first fragment, and once a start of many hours.
        if has_fragments && end.is_some_and(|end| self.table.goes_on_behind(end)) {
            *end = None;
        }
        if *start >= self.table.end() && self.table.end() > 0 {
            self.edit = Edit::default();
        }
    }

    /// Makes the description of the first sound the one of the track. Fragments only tell it when they are read.
    pub(super) fn begin_with_used(&mut self) {
        let used = usize::from(self.table.begin_with_used());
        let Some(other) = used.checked_sub(1).and_then(|index| self.others.get_mut(index)) else {
            return;
        };
        core::mem::swap(&mut self.entry, &mut other.entry);
        #[cfg(feature = "repair")]
        core::mem::swap(&mut self.entry_place, &mut other.place);
    }
}

/// An entry of `stsd` that differs from the ones before it.
#[derive(Debug, Clone)]
pub(crate) struct Described {
    pub(crate) entry: SoundEntry,
    /// With its header.
    #[cfg(feature = "repair")]
    pub(crate) place: Range<u64>,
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
/// Longer names of tracks are something else.
const MOST_NAME_BYTES: u64 = 1 << 12;

/// Reads the tracks of sound.
pub(super) fn read_tracks(input: &mut Input<'_>, movie: &Range<u64>, is_quicktime: bool) -> Result<Vec<SoundTrack>> {
    let mut tracks = Vec::new();
    let movie_rate = match boxes::find(input, movie, &[*b"mvhd"])? {
        Some(header) => read_time_rate(input, &header)?,
        None => 1,
    };
    let mut gapless = None;
    let mut is_elsewhere = false;
    for part in boxes::all(input, movie.clone())? {
        match &part.kind {
            b"trak" if is_in_other_file(input, &part.body)? => is_elsewhere = true,
            b"trak" => {
                if let Some(track) = read_track(input, &part.body, movie_rate, is_quicktime)? {
                    tracks.push(track);
                }
            }
            b"udta" => gapless = read_gapless(input, &part.body)?,
            _ => {}
        }
    }
    if is_elsewhere && tracks.is_empty() {
        return Err(Error::unsupported("the sound is in another file"));
    }
    if tracks.is_empty() && is_broken(input, movie.clone(), 0)? {
        return Err(Error::damaged("the description of the sound is damaged", movie.start));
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

/// Whether the boxes that lead to the tables do not fill the place that they should.
fn is_broken(input: &mut Input<'_>, place: Range<u64>, depth: usize) -> Result<bool> {
    const PATH: [Kind; 4] = [*b"trak", *b"mdia", *b"minf", *b"stbl"];
    const HEADER_BYTES: u64 = 8;
    let parts = boxes::all(input, place.clone())?;
    let end = parts.last().map_or(place.start, |last| last.body.end);
    let is_wrong = |part: &BoxPlace| part.missing > 0 || part.kind.iter().any(|&letter| letter < b' ');
    if end + HEADER_BYTES <= place.end || parts.iter().any(is_wrong) {
        return Ok(true);
    }
    let Some(kind) = PATH.get(depth) else {
        return Ok(false);
    };
    for part in parts.into_iter().filter(|part| part.kind == *kind) {
        if is_broken(input, part.body, depth + 1)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether a track of sound only names the file that has its samples, as projects of QuickTime do.
fn is_in_other_file(input: &mut Input<'_>, track: &Range<u64>) -> Result<bool> {
    const IS_HERE: u8 = 1;
    /// Enough of a name to see that there is one.
    const NAME_BYTES: usize = 16;
    let Some(sound) = boxes::find(input, track, &[*b"mdia", *b"minf"])? else {
        return Ok(false);
    };
    let is_sound = boxes::find(input, &sound.body, &[*b"smhd"])?.is_some();
    let Some(references) = boxes::find(input, &sound.body, &[*b"dinf", *b"dref"])?.filter(|_| is_sound) else {
        return Ok(false);
    };
    // Version, flags and the number of references.
    let list = (references.body.start + 8).min(references.body.end)..references.body.end;
    let Some(reference) = boxes::first(input, list)? else {
        return Ok(false);
    };
    let bytes = input.up_to(reference.body.start, FULL_BOX_BYTES + NAME_BYTES)?;
    let there = usize::try_from(reference.body.end - reference.body.start).unwrap_or(usize::MAX);
    let Some((&[_, _, _, flags], name)) = bytes
        .get(..there.min(bytes.len()))
        .unwrap_or_default()
        .split_first_chunk()
    else {
        return Ok(false);
    };
    Ok(flags & IS_HERE == 0 && name.iter().any(|&byte| byte != 0))
}

/// Ticks in a second, from `mvhd` or `mdhd`.
fn read_time_rate(input: &mut Input<'_>, header: &BoxPlace) -> Result<u32> {
    let mut fields = header.read(input, "the header of a track")?;
    let is_long = fields.array::<FULL_BOX_BYTES>()?.first() == Some(&1);
    fields.bytes(if is_long { 16 } else { 8 })?;
    fields.u32()
}

/// Ticks from `mdhd`, which are 0 for tracks that an editor left empty.
fn read_length(input: &mut Input<'_>, header: &BoxPlace) -> Result<u64> {
    let mut fields = header.read(input, "the header of a track")?;
    let is_long = fields.array::<FULL_BOX_BYTES>()?.first() == Some(&1);
    // Two dates and the ticks in a second.
    fields.bytes(if is_long { 20 } else { 12 })?;
    if is_long {
        fields.u64()
    } else {
        fields.u32().map(u64::from)
    }
}

/// The language from `mdhd`: three letters of 5 bits each, and in QuickTime also numbers below them.
fn read_language(input: &mut Input<'_>, header: &BoxPlace, is_quicktime: bool) -> Result<[u8; 3]> {
    const FIRST_OF_LETTERS: u16 = 0x400;
    const UNSPECIFIED: u16 = 0x7fff;
    let mut fields = header.read(input, "the header of a track")?;
    let is_long = fields.array::<FULL_BOX_BYTES>()?.first() == Some(&1);
    // Two dates, the ticks in a second and the length.
    fields.bytes(if is_long { 28 } else { 16 })?;
    // Files that are cut off or odd may miss it.
    let code = fields.u16().unwrap_or(UNSPECIFIED);
    Ok(if (FIRST_OF_LETTERS..UNSPECIFIED).contains(&code) {
        [10, 5, 0].map(|shift| 0x60 | (code >> shift & 0x1f) as u8)
    } else {
        let letters = is_quicktime.then(|| letters_of(code)).flatten();
        letters.unwrap_or_default()
    })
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
    let language = read_language(input, &header, is_quicktime)?;
    let title = match boxes::find(input, track, &[*b"udta", *b"name"])? {
        Some(name) if name.body.end - name.body.start <= MOST_NAME_BYTES => {
            let mut fields = name.read(input, "the name of a track")?;
            fields.bytes(fields.left())?.to_vec()
        }
        _ => Vec::new(),
    };
    let mut is_enabled = true;
    let number = match boxes::find(input, track, &[*b"tkhd"])? {
        Some(header) => {
            const IS_ENABLED: u8 = 1;
            let mut fields = header.read(input, "the header of a track")?;
            let [version, _, _, flags] = fields.array::<FULL_BOX_BYTES>()?;
            is_enabled = flags & IS_ENABLED != 0;
            fields.bytes(if version == 1 { 16 } else { 8 })?;
            fields.u32()?
        }
        None => 0,
    };
    let tables = boxes::find(input, &media.body, &[*b"minf", *b"stbl"])?.ok_or_else(missing)?;
    if tables.body.is_empty() && read_length(input, &header)? == 0 {
        return Ok(None);
    }
    let tables = boxes::all(input, tables.body)?;
    let find = |kinds: &[Kind]| tables.iter().find(|table| kinds.contains(&table.kind));

    let descriptions = find(&[*b"stsd"]).ok_or_else(missing)?;
    let mut fields = descriptions.read(input, "the description of a track")?;
    let is_version_1 = fields.array::<FULL_BOX_BYTES>()?.first() == Some(&1);
    let count = fields.u32()?;
    let place = fields.offset()..descriptions.body.end;
    let first = boxes::first(input, place.clone())?.ok_or_else(missing)?;
    let read = |input: &mut Input<'_>, entry: &BoxPlace| {
        let mut read = SoundEntry::read(input, entry, is_quicktime || !is_version_1)?;
        if read.sample_rate == 0 {
            read.sample_rate = time_rate.max(1);
        }
        Ok(Described {
            entry: read,
            #[cfg(feature = "repair")]
            place: entry.start..entry.body.end,
        })
    };
    let mut entries = vec![read(input, &first)?];

    let cancel = input.control().cancel.clone();
    let mut table = SampleTable::default();
    if count > 1 {
        table.set_descriptions(read_others(
            input,
            first.body.end..place.end,
            count,
            &mut entries,
            read,
        )?);
    }
    if let Some(sizes) = find(&[*b"stsz", *b"stz2"]) {
        let is_compact = sizes.kind == *b"stz2";
        table.read_sizes(&mut sizes.read(input, "the sizes of samples")?, is_compact, &cancel)?;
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
    let mut entries = entries.into_iter();
    let first = entries.next().ok_or_else(missing)?;
    let mut sound = SoundTrack {
        #[cfg(feature = "repair")]
        place: track.start,
        #[cfg(feature = "repair")]
        entry_place: first.place,
        number,
        entry: first.entry,
        others: entries.collect(),
        time_base,
        table,
        edit: Edit::default(),
        label: TrackLabel::new(&language, &title, is_enabled),
    };
    sound.begin_with_used();
    let SoundTrack {
        entry,
        others,
        table,
        edit: sound_edit,
        ..
    } = &mut sound;
    if table.has_several_descriptions() {
        let units = core::iter::once(&*entry).chain(others.iter().map(|other| &other.entry));
        table.group_each(&units.map(SoundEntry::units).collect::<Vec<_>>())?;
    } else {
        match entry.units() {
            Units::Samples { bytes } if table.split_buffers(bytes) => {}
            Units::Samples { bytes } => table.set_size(bytes),
            Units::Blocks { bytes, samples } => table.group(bytes, samples),
            Units::Packets => {}
        }
    }
    #[cfg(feature = "mp3")]
    if let Some(block) = entry.block.filter(|_| entry.codec == Codec::Mp3) {
        table.find_frames(input, block)?;
    }
    let mut edit = match boxes::find(input, track, &[*b"edts", *b"elst"])? {
        Some(edits) => read_edit(input, &edits, movie_rate, time_base)?,
        None => Edit {
            start: time_base.ticks_of_samples(entry.delay.into(), entry.sample_rate),
            end: None,
        },
    };
    let duration = steady_duration(entry, time_base, table).filter(|_| !table.has_several_descriptions());
    table.even_out(duration);
    if let Some(duration) = duration {
        table.make_steady(duration, [Some(&mut edit.start), edit.end.as_mut()], &cancel)?;
    }
    *sound_edit = edit;
    Ok(Some(sound))
}

/// Adds the entries of `stsd` behind the first one that tell something new. Returns for all of them where they are in `entries`.
fn read_others(
    input: &mut Input<'_>,
    place: Range<u64>,
    count: u32,
    entries: &mut Vec<Described>,
    read: impl Fn(&mut Input<'_>, &BoxPlace) -> Result<Described>,
) -> Result<Vec<Option<u16>>> {
    /// More are no accident.
    const MOST: usize = 256;
    let mut places = vec![Some(0)];
    let others = boxes::all(input, place)?;
    if count as usize > MOST && others.len() >= MOST {
        return Err(Error::unsupported("so many descriptions of one track"));
    }
    for other in others.iter().take(count as usize - 1) {
        let other = match read(input, other) {
            Ok(other) => other,
            Err(error) if matches!(error.kind(), ErrorKind::Io | ErrorKind::Cancelled) => return Err(error),
            // It only matters when some sound has it.
            Err(_) => {
                places.push(None);
                continue;
            }
        };
        let same = entries.iter().position(|entry| entry.entry.is_same_sound(&other.entry));
        places.push(Some(same.unwrap_or(entries.len()) as u16));
        if same.is_none() {
            entries.push(other);
        }
    }
    Ok(places)
}

/// The ticks of a packet for codecs whose packets all have the same length, when that is a whole number.
fn steady_duration(entry: &SoundEntry, unit: TimeBase, table: &SampleTable) -> Option<u32> {
    const AAC_SAMPLES: i64 = 1024;
    const MANY: i64 = 1000;
    if entry.codec != Codec::Aac || table.samples() == 0 {
        return None;
    }
    let ticks = unit.ticks_of_samples(AAC_SAMPLES, entry.sample_rate);
    if ticks <= 0 || unit.ticks_of_samples(MANY * AAC_SAMPLES, entry.sample_rate) != MANY * ticks {
        return None;
    }
    // HE-AAC has twice as many samples at the rate that is played, whichever one the entry tells.
    let usual = table.end() / i64::try_from(table.samples()).ok()?;
    let durations = [ticks, ticks * 2, ticks / 2];
    let nearest = durations.into_iter().min_by_key(|ticks| ticks.abs_diff(usual))?;
    u32::try_from(nearest).ok()
}

/// Reads the only edit that plays something, or several ones that go on from each other. When others follow, just the start is taken.
fn read_edit(input: &mut Input<'_>, edits: &BoxPlace, movie_rate: u32, unit: TimeBase) -> Result<Edit> {
    let mut fields = edits.read(input, "the list of edits")?;
    let is_long = fields.array::<FULL_BOX_BYTES>()?.first() == Some(&1);
    let count = fields.u32()? as usize;
    let bytes = if is_long { 20 } else { 12 };
    let movie = TimeBase::of_samples(movie_rate);
    let is_exact = unit.in_unit(1, movie) >= 1 && movie.in_unit(unit.in_unit(1, movie), unit) == 1;
    // Between two edits, one of which was rounded up.
    let tolerance = if is_exact {
        0
    } else {
        2 * movie.in_unit(1, unit).unsigned_abs() + 1
    };
    let mut edit = None::<Edit>;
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
        // The duration is rounded to the ticks of the movie, which often are longer; 0 stands for everything.
        let ticks = i64::try_from(duration).ok().filter(|&duration| duration > 0);
        let end = ticks.map(|ticks| {
            let ticks = movie.in_unit(ticks.saturating_add(i64::from(!is_exact)), unit);
            start.saturating_add(ticks)
        });
        match &mut edit {
            None => edit = Some(Edit { start, end }),
            Some(edit) if edit.end.is_some_and(|end| end.abs_diff(start) <= tolerance) => edit.end = end,
            Some(edit) => {
                edit.end = None;
                break;
            }
        }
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

#[cfg(test)]
mod tests {
    use alloc::boxed::Box;

    use super::*;
    use crate::control::Control;

    const MOVIE_RATE: u32 = 1000;
    const SAMPLE_RATE: u32 = 44_100;

    /// Durations in milliseconds and starts in samples.
    fn edit_of(edits: &[(u32, i32)]) -> (i64, Option<i64>) {
        let mut body = vec![0, 0, 0, 0];
        body.extend((edits.len() as u32).to_be_bytes());
        for (duration, start) in edits {
            body.extend(duration.to_be_bytes());
            body.extend(start.to_be_bytes());
            body.extend([0, 1, 0, 0]);
        }
        let data = [&(body.len() as u32 + 8).to_be_bytes()[..], b"elst", &body].concat();
        let size = data.len() as u64;
        let mut input = Input::new(Box::new(data), Control::default());
        let place = boxes::find(&mut input, &(0..size), &[*b"elst"]).unwrap().unwrap();
        let edit = read_edit(&mut input, &place, MOVIE_RATE, TimeBase::of_samples(SAMPLE_RATE)).unwrap();
        (edit.start, edit.end)
    }

    #[test]
    fn edits_that_go_on_are_one() {
        assert_eq!(edit_of(&[]), (0, None));
        assert_eq!(edit_of(&[(1000, 1024)]), (1024, Some(1024 + 44_144)));
        assert_eq!(edit_of(&[(50, -1), (1000, 1024)]), (1024, Some(1024 + 44_144)));
        assert_eq!(
            edit_of(&[(1000, 1024), (1000, 1024 + 44_100)]),
            (1024, Some(1024 + 44_100 + 44_144))
        );
        assert_eq!(edit_of(&[(1000, 1024), (0, 1024 + 44_100)]), (1024, None));
        assert_eq!(edit_of(&[(1000, 1024), (1000, 50_000)]), (1024, None));
        assert_eq!(edit_of(&[(1000, 1024), (1000, 0)]), (1024, None));
    }
}
