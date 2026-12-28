//! Puts silent packets in the place of damaged ones. They take the same number of bytes, so nothing else in the file changes. For containers whose tables could not follow a change.

mod patches;

use std::{borrow::Cow, ops::Range};

#[cfg(any(feature = "avi", feature = "mpegps", feature = "wav"))]
use self::patches::Patched;
use self::patches::Patches;
use super::{Change, ChangeKind, Changes, DamagedSound, RepairOptions, silencer::Silencer};
use crate::{
    codecs::{self, Decoder},
    containers::{self, ContainerFormat, Demuxer},
    error::{Error, ErrorKind, Result},
    input::Input,
    media::{Codec, Track},
    output::Output,
    samples::AudioBuffer,
};

/// How the places with sound in a file belong together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Parts {
    /// A packet lies in one of them.
    Apart,
    /// All are parts of one stream, whose packets may go on in the next one.
    Joined,
}

/// Where the bytes of a packet that begins at `start` are, `None` when not all of them are in `media`.
fn places_of(media: &[Range<u64>], start: u64, bytes: u64, parts: Parts) -> Option<Vec<Range<u64>>> {
    let behind = media.partition_point(|media| media.start <= start);
    let mut places = Vec::new();
    let mut left = bytes;
    for media in media.get(behind.checked_sub(1)?..)? {
        let from = start.max(media.start);
        let len = left.min(media.end.saturating_sub(from));
        if len == 0 {
            return None;
        }
        places.push(from..from + len);
        left -= len;
        if left == 0 {
            return Some(places);
        }
        if parts == Parts::Apart {
            return None;
        }
    }
    None
}

/// Finds silence for damaged packets of a file that is written anew afterwards. The result reads like the file with it.
#[cfg(any(feature = "avi", feature = "mpegps"))]
pub(super) fn patched<'a>(
    (format, parts): (ContainerFormat, Parts),
    mut input: Input<'a>,
    start: u64,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<Input<'a>> {
    if options.damaged_sound == DamagedSound::Keep {
        return Ok(input);
    }
    let first = options.pass(&mut input, 0, 2);
    let mut found = Changes::default();
    let patches = containers::open_with_media(format, input.lend(), start)
        .and_then(|(mut demuxer, media)| find(&mut *demuxer, (&media, parts), &first, &mut found));
    let patches = match patches {
        Ok((patches, true)) => patches,
        // When everything up to the end looks damaged, the packets lie elsewhere.
        Ok((_, false)) => Patches::default(),
        Err(error) if error.is_damage() || error.kind() == ErrorKind::Unsupported => Patches::default(),
        Err(error) => return Err(error),
    };
    let control = options.pass(&mut input, 1, 2).control;
    if patches.is_empty() {
        return Ok(input);
    }
    changes.append(found.only(ChangeKind::Silenced, patches.0.len() as u64));
    let source = Patched {
        input,
        patches,
        buffer: Vec::new(),
    };
    Ok(Input::new(Box::new(source), control))
}

struct Stream {
    track: Track,
    decoder: Box<dyn Decoder>,
    /// `None` for codecs whose damaged packets stay as they are.
    silencer: Option<Silencer>,
}

impl Stream {
    /// `None` for what cannot be decoded, which is copied, and for PCM, which cannot be told from damage.
    fn open(track: &Track, format: ContainerFormat, options: &RepairOptions) -> Result<Option<Self>> {
        if matches!(track.codec, Codec::Pcm(_)) {
            return Ok(None);
        }
        let decoder = match codecs::open(track, &options.control) {
            Ok(decoder) => decoder,
            Err(error) if error.is_damage() || error.kind() == ErrorKind::Unsupported => return Ok(None),
            Err(error) => return Err(error),
        };
        Ok(Some(Self {
            track: track.clone(),
            decoder,
            silencer: Silencer::new(track, format),
        }))
    }
}

/// Like [`write`] for WAV. Of sound that is packed for a digital output the distance of the bursts and their first bytes are put right before.
#[cfg(feature = "wav")]
pub(super) fn write_wav(
    (format, parts): (ContainerFormat, Parts),
    mut input: Input<'_>,
    start: u64,
    out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    let Some((file, packed, bursts)) = containers::wav::read_packed(&mut input, start)? else {
        return write((format, parts), input, start, out, options, changes);
    };
    // Its places are those of the new file.
    let mut found = Changes::default();
    let regular = packed.regular(&mut input, file, &bursts)?;
    let now = if let Some(regular) = &regular {
        input = Patched::input(regular.view(input), regular.sizes.iter().cloned());
        for (places, kind) in [
            (&regular.filled, ChangeKind::TablesRewritten),
            (&regular.shortened, ChangeKind::ForeignBytesRemoved),
        ] {
            for &place in places {
                found.push(Change::new(kind, Some(place)));
            }
        }
        containers::wav::read_packed(&mut input, start)?.map(|(_, packed, bursts)| (packed, bursts))
    } else {
        Some((packed, bursts))
    };
    let starts = match now {
        Some((packed, bursts)) => packed.lost_starts(&mut input, &bursts)?,
        None => Vec::new(),
    };
    for &(place, _) in &starts {
        found.push(Change::new(ChangeKind::TablesRewritten, Some(place)));
    }
    input = Patched::input(input, starts);
    write((format, parts), input, start, out, options, &mut found)?;
    changes.append_moved(found, |place| {
        regular.as_ref().map_or(place, |regular| regular.old_place(place))
    });
    Ok(())
}

/// Writes a file whose container needs no new tables, but maybe other sizes.
#[cfg(any(
    feature = "adx",
    feature = "au",
    feature = "dsd",
    feature = "gsm",
    feature = "wav",
    feature = "aiff"
))]
pub(super) fn write(
    (format, parts): (ContainerFormat, Parts),
    mut input: Input<'_>,
    start: u64,
    mut out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    let input = &mut input;
    let (mut demuxer, media) = containers::open_with_media(format, input.lend(), start)?;
    let has_wrong_structure = demuxer.take_problems().has_damage();
    if has_wrong_structure && !containers::has_sizes(format) {
        return Err(Error::unsupported(format!("repairing the structure of {format}")));
    }
    let mut patches_changes = Changes::default();
    #[cfg_attr(
        not(feature = "wav"),
        allow(
            unused_mut,
            clippy::allow_attributes,
            reason = "only words of WAV have another order"
        )
    )]
    let (mut patches, _) = find(&mut *demuxer, (&media, parts), options, &mut patches_changes)?;
    drop(demuxer);
    #[cfg(feature = "wav")]
    if matches!(format, ContainerFormat::Wav | ContainerFormat::Wave64)
        && !patches.is_empty()
        && let Some((_, packed, _)) = containers::wav::read_packed(input, start)?
    {
        patches.swap(input, &packed.sound())?;
    }
    #[cfg(any(
        feature = "adx",
        feature = "au",
        feature = "dsd",
        feature = "gsm",
        feature = "wav",
        feature = "aiff"
    ))]
    if has_wrong_structure {
        let new_start = out.position()?;
        let sound = containers::correct_sizes(format, input, start, &mut out)?;
        changes.push(Change::new(ChangeKind::SizesCorrected, Some(sound)));
        changes.append(patches_changes);
        patches.overwrite(new_start.cast_signed() - start.cast_signed(), &mut out)?;
        return out.flush();
    }
    // A program stream without its start is better when it begins with a whole pack, and WAV may have got starts of bursts.
    let is_better = matches!(
        format,
        ContainerFormat::MpegPs | ContainerFormat::Wav | ContainerFormat::Wave64
    ) && changes.count() > 0;
    if patches.is_empty() && options.damaged_sound != DamagedSound::Keep && !is_better {
        return Err(Error::unsupported(format!("repairing this kind of damage in {format}")));
    }
    changes.append(patches_changes);
    let size = input.size();
    patches.copy(input, start..size, &mut out)?;
    out.flush()
}

/// Like [`write`] for containers whose tables can be written anew. Returns `false` when that is needed, before anything is written.
#[cfg(any(
    feature = "mp4",
    feature = "avi",
    feature = "caf",
    feature = "matroska",
    feature = "mpegps"
))]
pub(super) fn write_if_enough(
    format: ContainerFormat,
    input: &mut Input<'_>,
    start: u64,
    out: &mut Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<bool> {
    let is_plain = options.damaged_sound != DamagedSound::Remove && !options.trim_start && !options.trim_end;
    let parts = if matches!(format, ContainerFormat::MpegPs | ContainerFormat::Avi) {
        Parts::Joined
    } else {
        Parts::Apart
    };
    let mut found = Changes::default();
    let patches = containers::open_with_media(format, input.lend(), start).and_then(|(mut demuxer, media)| {
        if demuxer.take_problems().has_damage() {
            return Ok(None);
        }
        find(&mut *demuxer, (&media, parts), options, &mut found).map(Some)
    });
    #[cfg_attr(
        not(feature = "matroska"),
        allow(unused_mut, clippy::allow_attributes, reason = "only Matroska adds more")
    )]
    let (mut patches, is_end_good) = match patches {
        Ok(Some(patches)) => patches,
        Ok(None) => return Ok(false),
        // Of the structure.
        Err(error) if error.is_damage() => return Ok(false),
        Err(error) => return Err(error),
    };
    #[cfg(feature = "matroska")]
    if format == ContainerFormat::Matroska {
        match patches.correct_checksums(input, start)? {
            None => return Ok(false),
            Some(true) => found.push(Change::new(ChangeKind::ChecksumsCorrected, None)),
            Some(false) => {}
        }
    }
    // When packets do not lie where the tables say, all of them up to the end look damaged.
    let is_enough = is_plain && is_end_good && (!patches.is_empty() || options.damaged_sound == DamagedSound::Keep);
    let has_kept = found.listed().iter().any(|change| change.kind == ChangeKind::Kept);
    if !is_enough || has_kept && options.damaged_sound != DamagedSound::Keep {
        return Ok(false);
    }
    changes.append(found);
    let size = input.size();
    patches.copy(input, start..size, out)?;
    out.flush()?;
    Ok(true)
}

/// Decodes everything and finds silence for what is damaged. `media` are the places that hold nothing but sound, in their order. Also tells whether one of the last packets was good.
fn find(
    demuxer: &mut dyn Demuxer,
    (media, parts): (&[Range<u64>], Parts),
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<(Patches, bool)> {
    let size = demuxer.source_size();
    let format = demuxer.format();
    let mut streams = Vec::new();
    for track in demuxer.tracks() {
        streams.push(Stream::open(track, format, options)?);
    }
    let mut patches = Patches::default();
    // Reading Matroska also tells whether its structure is whole.
    if streams.iter().all(Option::is_none) && !matches!(format, ContainerFormat::Matroska | ContainerFormat::Mp4) {
        return Ok((patches, true));
    }
    /// Damaged packets one behind the other that are no accident.
    const MANY: usize = 4;
    let mut damaged = 0;
    let mut samples = AudioBuffer::default();
    loop {
        let packet = match demuxer.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => return Ok((patches, damaged < MANY)),
            // The next frame behind a broken header is found again.
            Err(error)
                if error.is_damage()
                    && matches!(
                        format,
                        ContainerFormat::Avi | ContainerFormat::MpegPs | ContainerFormat::Wav | ContainerFormat::Wave64
                    ) =>
            {
                changes.push(Change::new(ChangeKind::Kept, error.offset()));
                continue;
            }
            Err(error) => return Err(error),
        };
        options.control.report(packet.offset, size);
        if let Some(track) = &packet.new_track
            && let Some(stream) = streams.get_mut(packet.track as usize)
        {
            *stream = Stream::open(track, format, options)?;
        }
        let Some(Some(stream)) = streams.get_mut(packet.track as usize) else {
            continue;
        };
        match stream.decoder.verify(&packet, &mut samples) {
            Ok(()) => {
                damaged = 0;
                if let Some(silencer) = &mut stream.silencer {
                    silencer.went_on(&packet);
                }
                continue;
            }
            Err(error) if error.is_damage() => damaged += 1,
            Err(error) => return Err(error),
        }
        let silence = match options.damaged_sound {
            DamagedSound::Keep => None,
            // The file holds only a part of such a packet. In AVI and program streams the packets of several streams are copies, and `media` tells the parts.
            _ if matches!(packet.data, Cow::Owned(_))
                && !matches!(format, ContainerFormat::Avi | ContainerFormat::MpegPs) =>
            {
                None
            }
            DamagedSound::Silence | DamagedSound::Remove => {
                let silencer = stream.silencer.as_ref();
                silencer.and_then(|silencer| {
                    let whole = || silencer.silence(&stream.track, &packet).map(|silence| (silence, 0));
                    silencer.save_start(&packet).or_else(whole)
                })
            }
        };
        let (offset, time, duration) = (packet.offset, packet.time, packet.duration);
        let bytes = packet.data.len() as u64;
        // Wrong tables lead anywhere.
        let silence = silence
            .filter(|(silence, _)| silence.len() as u64 == bytes)
            .and_then(|(silence, kept)| {
                let places = places_of(media, offset, bytes, parts)?;
                places
                    .iter()
                    .all(|place| patches.is_free(place))
                    .then_some((silence, kept, places))
            });
        let (unit, rate) = (stream.track.time_base, stream.track.sample_rate);
        let ticks = |duration: u64| i64::try_from(duration).unwrap_or(i64::MAX);
        let kind = if silence.is_some() {
            ChangeKind::Silenced
        } else {
            ChangeKind::Kept
        };
        let kept = silence.as_ref().map_or(0, |&(_, kept, _)| kept);
        changes.push(Change {
            time: time.map(|time| unit.to_time(time.saturating_add(kept), rate)),
            duration: duration.map(|duration| unit.to_time(ticks(duration) - kept, rate)),
            ..Change::new(kind, Some(offset))
        });
        if let Some((silence, _, places)) = silence {
            let mut rest = silence.as_slice();
            for place in places {
                let (part, others) = rest.split_at(rest.len().min((place.end - place.start) as usize));
                patches.0.insert(place.start, part.to_vec());
                rest = others;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_go_on_in_the_next_part_of_their_stream() {
        let media = [10..20, 28..30, 38..50];
        let places = |start, bytes, parts| places_of(&media, start, bytes, parts);
        let single = |place: Range<u64>| Some(std::iter::once(place).collect::<Vec<_>>());
        assert_eq!(places(10, 10, Parts::Apart), single(10..20));
        assert_eq!(places(15, 6, Parts::Apart), None);
        assert_eq!(places(15, 6, Parts::Joined), Some(vec![15..20, 28..29]));
        assert_eq!(places(15, 10, Parts::Joined), Some(vec![15..20, 28..30, 38..41]));
        for (start, bytes) in [(5, 2), (22, 2), (49, 2)] {
            assert_eq!(places(start, bytes, Parts::Joined), None);
        }
    }
}
