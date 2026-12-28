//! Writes an MP4 whose tables lead to the sound that is there.

use std::{collections::BTreeMap, ops::Range};

use super::{
    Content, Expected, Found, Sound, copy_blocks, copy_content, find,
    guess::{Guess, guess},
    hear, settle, walk,
};
use crate::{
    containers::mp4::{
        Edit, Remains, SoundTrack,
        writer::{self, Blocks, Description, Layout, NewSound, Place},
    },
    error::{Error, Result},
    input::Input,
    media::{Codec, Track},
    output::Output,
    repair::{Change, ChangeKind, Changes, RepairOptions},
};

/// A track before the places in the new file are known.
struct Rebuilt {
    place: u64,
    time_rate: u32,
    edit: Option<Edit>,
    config: Option<(Vec<u8>, Vec<u8>)>,
    entry: Option<Vec<u8>>,
    body: Body,
}

enum Body {
    Sound(Sound),
    /// Places are those of the old file.
    Blocks(Blocks, Box<Track>),
}

pub(in crate::repair) fn write(
    mut input: Input<'_>,
    start: u64,
    mut out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    let input = &mut input;
    let mut remains = Remains::read(input, start)?;
    let movie = remains.movie.clone();
    let mut inner = Changes::default();
    let mut shifts = BTreeMap::new();
    let mut described = None;
    let mut sounds = Vec::new();
    let tracks = std::mem::take(&mut remains.sounds);
    let is_alone = remains.tracks <= 1;
    if let Some(movie) = movie.as_ref().filter(|_| !tracks.is_empty()) {
        if remains.has_fragments && remains.tracks > tracks.len() {
            return Err(Error::unsupported("repairing fragments with other tracks than sound"));
        }
        for track in tracks {
            let rebuilt = rebuild(
                input,
                &remains,
                movie,
                track,
                is_alone,
                options,
                (&mut inner, &mut shifts),
            )?;
            sounds.push(rebuilt);
        }
    } else {
        let guess = match &options.reference {
            Some(reference) => Some(Guess::of_reference(reference)),
            None => guess(input, &remains.region)?,
        };
        let Some(guess) = guess else {
            let message = "the description of the sound (moov) is lost, and the sound does not tell how it is coded";
            return Err(Error::damaged(message, input.size()));
        };
        let found = walk(input, &guess.track, remains.region.clone())?;
        let track = hear(input, &guess.track, &found)?;
        let sound = settle(input, &track, &found, guess.start, options, &mut inner)?;
        sounds.push(Rebuilt {
            place: 0,
            time_rate: guess.description.time_rate,
            edit: Some(Edit {
                start: if sound.is_start_dropped { 0 } else { guess.start },
                end: None,
            }),
            config: None,
            entry: None,
            body: Body::Sound(sound),
        });
        described = Some(Description {
            entry: entry_of(&track).unwrap_or(guess.description.entry),
            ..guess.description
        });
    }
    changes.push(Change::new(
        ChangeKind::TablesRewritten,
        movie.as_ref().map(|movie| movie.start),
    ));
    changes.append(inner);

    match &remains.file_type {
        Some(place) => out.copy(input, place.clone())?,
        None => out.write(&writer::file_type())?,
    }
    let mut places = Vec::new();
    let mut moved = 0;
    let body_start = if let (
        true,
        [
            Rebuilt {
                body: Body::Sound(sound),
                ..
            },
        ],
    ) = (is_alone, &sounds[..])
    {
        // Nothing else is worth to be kept.
        let bytes: u64 = sound
            .packets
            .iter()
            .map(|packet| u64::from(packet.content.bytes()))
            .sum();
        out.write(&writer::header(*b"mdat", bytes))?;
        let mut offset = out.position()?;
        let mut own = Vec::with_capacity(sound.packets.len());
        for packet in &sound.packets {
            copy_content(&packet.content, input, &mut out)?;
            let bytes = packet.content.bytes();
            own.push(Place {
                offset,
                bytes,
                duration: packet.duration,
            });
            offset += u64::from(bytes);
        }
        places.push(own);
        None
    } else if let [
        Rebuilt {
            body: Body::Blocks(blocks, track),
            ..
        },
    ] = &sounds[..]
    {
        let bytes = blocks.count * u64::from(blocks.bytes);
        out.write(&writer::header(*b"mdat", bytes))?;
        let body_start = out.position()?;
        moved = body_start.cast_signed() - blocks.offset.cast_signed();
        let sound = blocks.offset..blocks.offset + bytes;
        copy_blocks(input, track, sound, blocks.bytes, (&mut out, options, changes))?;
        places.push(Vec::new());
        None
    } else {
        let region = remains.region.clone();
        let new_bytes: u64 = sounds.iter().map(Rebuilt::new_bytes).sum();
        out.write(&writer::header(*b"mdat", region.end - region.start + new_bytes))?;
        let body_start = out.position()?;
        moved = body_start.cast_signed() - region.start.cast_signed();
        out.copy(input, region.clone())?;
        let mut end = body_start + (region.end - region.start);
        for sound in &sounds {
            places.push(sound.write_new(moved, &mut end, &mut out)?);
        }
        Some(body_start)
    };
    let sounds = sounds.into_iter().zip(places).map(|(sound, places)| NewSound {
        place: sound.place,
        layout: match sound.body {
            Body::Sound(_) => Layout::Places(places),
            Body::Blocks(blocks, _) => Layout::Blocks(Blocks {
                offset: blocks.offset.saturating_add_signed(moved),
                ..blocks
            }),
        },
        time_rate: sound.time_rate,
        edit: sound.edit,
        config: sound.config,
        entry: sound.entry,
    });
    let sounds: Vec<_> = sounds.collect();
    let new_place = |old: u64| {
        let shift = shifts.range(..=old).next_back().map_or(0, |(_, &shift)| shift);
        old.saturating_add_signed(shift)
            .saturating_add_signed(moved)
            .max(body_start.unwrap_or(0))
    };
    let new_movie = match (&movie, &described, &sounds[..]) {
        (_, Some(description), [sound]) => writer::new_movie(description, sound, &input.control().cancel)?,
        (Some(movie), ..) => writer::rewrite_movie(input, movie, &sounds, Some(&new_place))?,
        _ => return Err(Error::damaged("no sound was found in the file", start)),
    };
    out.write(&new_movie)?;
    out.flush()
}

impl Rebuilt {
    fn new_bytes(&self) -> u64 {
        let Body::Sound(sound) = &self.body else {
            return 0;
        };
        let new = sound
            .packets
            .iter()
            .filter(|packet| matches!(packet.content, Content::New(_)));
        new.map(|packet| u64::from(packet.content.bytes())).sum()
    }

    /// Appends the packets that were made anew and tells where all of them are.
    fn write_new(&self, moved: i64, end: &mut u64, out: &mut Output<'_>) -> Result<Vec<Place>> {
        let Body::Sound(sound) = &self.body else {
            return Ok(Vec::new());
        };
        let mut places = Vec::with_capacity(sound.packets.len());
        for packet in &sound.packets {
            let bytes = packet.content.bytes();
            let offset = match &packet.content {
                Content::File { offset, .. } => offset.saturating_add_signed(moved),
                Content::New(data) => {
                    out.write(data)?;
                    *end += u64::from(bytes);
                    *end - u64::from(bytes)
                }
            };
            places.push(Place {
                offset,
                bytes,
                duration: packet.duration,
            });
        }
        Ok(places)
    }
}

/// `None` when the old description of the codec is right.
#[cfg(feature = "aac")]
fn entry_of(track: &Track) -> Option<Vec<u8>> {
    super::guess::entry_of_replicated(track)
}

#[cfg(not(feature = "aac"))]
const fn entry_of(_track: &Track) -> Option<Vec<u8>> {
    None
}

/// Finds the sound of a track that is described.
fn rebuild(
    input: &mut Input<'_>,
    remains: &Remains,
    movie: &Range<u64>,
    sound: SoundTrack,
    is_alone: bool,
    options: &RepairOptions,
    (changes, shifts): (&mut Changes, &mut BTreeMap<u64, i64>),
) -> Result<Rebuilt> {
    let place = sound.place;
    let edit = sound.edit;
    let table = sound.table.clone();
    let track = sound.describe();
    let time_rate = track.time_base.denominator();
    if matches!(track.codec, Codec::Pcm(_) | Codec::Adpcm(_)) {
        let (blocks, is_cut) = find_blocks(input, remains, &table, &track, is_alone)?;
        return Ok(Rebuilt {
            place,
            time_rate,
            edit: is_cut.then_some(Edit {
                start: edit.start,
                end: None,
            }),
            config: None,
            entry: None,
            body: Body::Blocks(blocks, Box::new(track)),
        });
    }
    let mut expected = Vec::new();
    let mut cursor = table.at(0);
    let mut bytes = 0;
    let reach = table.reach();
    while let Some(piece) = table.next(&mut cursor, 1) {
        input.control().cancel.check_step(expected.len())?;
        bytes += piece.bytes.max(1);
        if bytes > 2 * input.size() + reach {
            return Err(Error::damaged(
                "the tables have more packets than the file",
                movie.start,
            ));
        }
        expected.push(Expected {
            offset: piece.offset,
            bytes: u32::try_from(piece.bytes).unwrap_or(u32::MAX),
            duration: u32::try_from(piece.duration).unwrap_or(u32::MAX),
        });
    }
    // The description may stand in front of the sound or directly behind it.
    let old_ends = [remains.declared_end, Some(reach)].into_iter().flatten();
    let mut likely = Vec::new();
    for old_end in old_ends {
        let shift = remains.region.end.cast_signed().wrapping_sub(old_end.cast_signed());
        if shift != 0 && !likely.contains(&shift) {
            likely.push(shift);
        }
    }
    let first = expected.iter().map(|packet| packet.offset).min().unwrap_or(0);
    let region = first.min(remains.region.start)..remains.region.end;
    let found: Found = find(input, &track, (region, likely), &expected, is_alone)?;
    let track = hear(input, &track, &found)?;
    let is_same_length = found.pieces.len() == expected.len();
    shifts.extend(&found.shifts);
    let sound = settle(input, &track, &found, edit.start, options, changes)?;
    let old_config = track.codec_config.clone();
    let new_edit = if is_same_length && sound.duration() == table.end().unsigned_abs() {
        None
    } else {
        let end = sound.duration().cast_signed();
        Some(Edit {
            start: if sound.is_start_dropped { 0 } else { edit.start },
            end: edit.end.map(|old| old.min(end)),
        })
    };
    Ok(Rebuilt {
        place,
        time_rate,
        edit: new_edit,
        config: (!sound.is_whole || !is_same_length)
            .then(|| super::forget_checksum(&track))
            .flatten()
            .map(|new| (old_config, new)),
        entry: entry_of(&track),
        body: Body::Sound(sound),
    })
}

/// Sound without packets: nothing tells where bytes are missing, so all of them are played one after the other. Also tells whether some are missing.
fn find_blocks(
    input: &Input<'_>,
    remains: &Remains,
    table: &crate::containers::mp4::SampleTable,
    track: &Track,
    is_alone: bool,
) -> Result<(Blocks, bool)> {
    let mut cursor = table.at(0);
    let first = table.next(&mut cursor, 1);
    let (Some(offset), Some(first), true) = (table.only_start(), first, is_alone) else {
        return Err(Error::unsupported(format!(
            "repairing {} between other tracks",
            track.codec
        )));
    };
    let bytes = u32::try_from(first.bytes).ok().filter(|&bytes| bytes > 0);
    let bytes = bytes.ok_or_else(|| Error::damaged("the blocks have no size", offset))?;
    let duration = u32::try_from(first.duration).unwrap_or(u32::MAX);
    let end = remains.region.end.min(input.size());
    let count = end.saturating_sub(offset) / u64::from(bytes);
    if count == 0 {
        return Err(Error::truncated("no sound is left", end));
    }
    let (sample_bytes, samples) = table.inner.unwrap_or((bytes, 1));
    let blocks = Blocks {
        offset,
        count: count.min(table.samples()),
        bytes,
        sample_bytes,
        samples,
        sample_duration: duration / samples.max(1),
    };
    Ok((blocks, count < table.samples()))
}
