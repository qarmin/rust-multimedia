//! Puts silent packets in the place of damaged ones. They take the same number of bytes, so nothing else in the file changes. For containers whose tables could not follow a change.

use std::{borrow::Cow, collections::BTreeMap, ops::Range};

use super::{Change, ChangeKind, Changes, DamagedSound, RepairOptions};
use crate::{
    codecs::{self, Decoder},
    containers::{self, ContainerFormat, Demuxer},
    error::{Error, ErrorKind, Result},
    input::Input,
    media::{AdpcmKind, Codec, Packet, Track},
    output::Output,
    samples::AudioBuffer,
};

/// Bytes that replace others, by their place.
#[derive(Default)]
struct Patches(BTreeMap<u64, Vec<u8>>);

impl Patches {
    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn is_free(&self, place: &Range<u64>) -> bool {
        self.0
            .range(..place.end)
            .next_back()
            .is_none_or(|(offset, data)| offset + data.len() as u64 <= place.start)
    }

    /// Adds the checksums of clusters that do not fit what will be there. Returns whether there are any, `None` when the structure of the file is damaged.
    #[cfg(feature = "matroska")]
    fn correct_checksums(&mut self, input: &mut Input<'_>, start: u64) -> Result<Option<bool>> {
        const PIECE_BYTES: u64 = 1 << 16;
        let clusters = containers::matroska::checksums::Clusters::find(input, start)?;
        if !clusters.are_all {
            return Ok(None);
        }
        let mut has_changes = false;
        for (place, covers) in clusters.checksums {
            let mut hasher = crc32fast::Hasher::new();
            let mut hash = |input: &mut Input<'_>, part: Range<u64>| {
                let mut position = part.start;
                while position < part.end {
                    let len = (part.end - position).min(PIECE_BYTES);
                    hasher.update(input.exactly(position, len as usize, "a cluster")?);
                    position += len;
                }
                Ok::<_, Error>(())
            };
            let mut position = covers.start;
            for (&offset, data) in self.0.range(covers.clone()) {
                hash(input, position..offset)?;
                let mut patch = Input::new(Box::new(data.as_slice()), input.control().clone());
                hash(&mut patch, 0..data.len() as u64)?;
                position = offset + data.len() as u64;
            }
            hash(input, position..covers.end)?;
            let right = hasher.finalize().to_le_bytes();
            if input.exactly(place, right.len(), "a checksum")? != right {
                has_changes = true;
                self.0.insert(place, right.to_vec());
            }
        }
        Ok(Some(has_changes))
    }

    /// Copies a part of a source with the patches in it.
    fn copy(self, input: &mut Input<'_>, part: Range<u64>, out: &mut Output<'_>) -> Result<()> {
        let mut end = part.start;
        for (offset, data) in self.0 {
            out.copy(input, end..offset)?;
            out.write(&data)?;
            end = offset + data.len() as u64;
        }
        out.copy(input, end..part.end)
    }

    /// Writes the patches over a copy in which everything lies `moved` bytes further.
    #[cfg(any(feature = "adx", feature = "wav", feature = "aiff"))]
    fn overwrite(self, moved: i64, out: &mut Output<'_>) -> Result<()> {
        for (offset, data) in self.0 {
            out.overwrite(offset.saturating_add_signed(moved), &data)?;
        }
        Ok(())
    }
}

/// Writes silent packets for a track.
enum Silencer {
    #[cfg(feature = "aac")]
    Aac(Box<codecs::aac::AacDecoder>),
    /// With the last good packet, empty at the start.
    #[cfg(feature = "ac3")]
    Ac3(Vec<u8>),
    #[cfg(feature = "alac")]
    Alac(codecs::alac::AlacConfig),
    /// Zeros are a silent block in all kinds of ADPCM that have blocks.
    Zeros(AdpcmKind),
}

impl Silencer {
    fn new(track: &Track) -> Option<Self> {
        match track.codec {
            #[cfg(feature = "aac")]
            Codec::Aac => codecs::aac::AacDecoder::new(track)
                .ok()
                .map(|decoder| Self::Aac(Box::new(decoder))),
            #[cfg(feature = "ac3")]
            Codec::Ac3 | Codec::Eac3 => Some(Self::Ac3(Vec::new())),
            #[cfg(feature = "alac")]
            Codec::Alac => codecs::alac::AlacConfig::parse(&track.codec_config)
                .ok()
                .map(Self::Alac),
            Codec::Adpcm(kind) if !kind.is_stream() => Some(Self::Zeros(kind)),
            _ => None,
        }
    }

    /// Takes note of a good packet.
    #[cfg_attr(
        not(any(feature = "aac", feature = "ac3")),
        expect(
            clippy::unused_self,
            clippy::needless_pass_by_ref_mut,
            unused_variables,
            reason = "only HE-AAC and AC-3 need it"
        )
    )]
    fn went_on(&mut self, packet: &Packet<'_>) {
        #[cfg(feature = "ac3")]
        if let Self::Ac3(good) = self {
            good.clear();
            good.extend_from_slice(&packet.data);
        }
        #[cfg(feature = "aac")]
        if let Self::Aac(decoder) = self
            && decoder.has_high_bands()
        {
            // The other decoder has already found the packet to be right.
            drop(decoder.decode(packet, &mut AudioBuffer::default()));
        }
    }

    fn silence(&self, track: &Track, packet: &Packet<'_>) -> Option<Vec<u8>> {
        let len = packet.data.len();
        match self {
            #[cfg(feature = "aac")]
            Self::Aac(decoder) => decoder.silent_frame(len),
            #[cfg(feature = "ac3")]
            Self::Ac3(good) => {
                // The header of the damaged packet may be wrong.
                let model = if good.len() == len { good } else { &*packet.data };
                codecs::ac3::rewrite::silent_packet(model)
            }
            #[cfg(feature = "alac")]
            Self::Alac(config) => {
                let ticks = i64::try_from(packet.duration?).ok()?;
                let samples = track.time_base.to_samples(ticks, track.sample_rate);
                codecs::alac::rewrite::silent_packet(*config, u32::try_from(samples).ok()?, Some(len))
            }
            Self::Zeros(kind) => {
                let has_header = kind.samples_in(len as u64, track.channels.count()) > 0;
                has_header.then(|| vec![0; len])
            }
        }
    }
}

struct Stream {
    track: Track,
    decoder: Box<dyn Decoder>,
    /// `None` for codecs whose damaged packets stay as they are.
    silencer: Option<Silencer>,
}

/// Writes a file whose container needs no new tables, but maybe other sizes.
#[cfg(any(feature = "adx", feature = "wav", feature = "aiff"))]
pub(super) fn write(
    format: ContainerFormat,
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
    let (patches, _) = find(&mut *demuxer, &media, options, &mut patches_changes)?;
    drop(demuxer);
    #[cfg(any(feature = "adx", feature = "wav", feature = "aiff"))]
    if has_wrong_structure {
        let new_start = out.position()?;
        let sound = containers::correct_sizes(format, input, start, &mut out)?;
        changes.push(Change::new(ChangeKind::SizesCorrected, Some(sound)));
        changes.append(patches_changes);
        patches.overwrite(new_start.cast_signed() - start.cast_signed(), &mut out)?;
        return out.flush();
    }
    if patches.is_empty() && options.damaged_sound != DamagedSound::Keep {
        return Err(Error::unsupported(format!("repairing this kind of damage in {format}")));
    }
    changes.append(patches_changes);
    let size = input.size();
    patches.copy(input, start..size, &mut out)?;
    out.flush()
}

/// Like [`write`] for containers whose tables can be written anew. Returns `false` when that is needed, before anything is written.
#[cfg(any(feature = "mp4", feature = "caf", feature = "matroska"))]
pub(super) fn write_if_enough(
    format: ContainerFormat,
    input: &mut Input<'_>,
    start: u64,
    out: &mut Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<bool> {
    let is_plain = options.damaged_sound != DamagedSound::Remove && !options.trim_start && !options.trim_end;
    let mut found = Changes::default();
    let patches = containers::open_with_media(format, input.lend(), start).and_then(|(mut demuxer, media)| {
        if demuxer.take_problems().has_damage() {
            return Ok(None);
        }
        find(&mut *demuxer, &media, options, &mut found).map(Some)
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

/// Decodes everything and finds silence for what is damaged. `media` are the places that hold nothing but sound. Also tells whether one of the last packets was good.
fn find(
    demuxer: &mut dyn Demuxer,
    media: &[Range<u64>],
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<(Patches, bool)> {
    let size = demuxer.source_size();
    let is_matroska = demuxer.format() == ContainerFormat::Matroska;
    let mut streams = Vec::new();
    for track in demuxer.tracks() {
        if matches!(track.codec, Codec::Pcm(_)) {
            // It cannot be told from damage.
            streams.push(None);
            continue;
        }
        // What cannot be decoded is copied.
        let decoder = match codecs::open(track, &options.control) {
            Ok(decoder) => Some(decoder),
            Err(error) if error.is_damage() || error.kind() == ErrorKind::Unsupported => None,
            Err(error) => return Err(error),
        };
        streams.push(decoder.map(|decoder| Stream {
            track: track.clone(),
            decoder,
            silencer: Silencer::new(track),
        }));
    }
    let mut patches = Patches::default();
    // Reading Matroska also tells whether its structure is whole.
    if streams.iter().all(Option::is_none) && !is_matroska {
        return Ok((patches, true));
    }
    /// Damaged packets one behind the other that are no accident.
    const MANY: usize = 4;
    let mut damaged = 0;
    let mut samples = AudioBuffer::default();
    let is_media = |place: &Range<u64>| {
        media
            .iter()
            .any(|media| media.start <= place.start && place.end <= media.end)
    };
    loop {
        let packet = match demuxer.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => return Ok((patches, damaged < MANY)),
            Err(error) => return Err(error),
        };
        options.control.report(packet.offset, size);
        let Some(Some(stream)) = streams.get_mut(packet.track as usize) else {
            continue;
        };
        match stream.decoder.decode(&packet, &mut samples) {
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
            // The file holds only a part of such a packet.
            _ if matches!(packet.data, Cow::Owned(_)) => None,
            DamagedSound::Silence | DamagedSound::Remove => {
                let silencer = stream.silencer.as_ref();
                silencer.and_then(|silencer| silencer.silence(&stream.track, &packet))
            }
        };
        let (offset, time, duration) = (packet.offset, packet.time, packet.duration);
        // Wrong tables lead anywhere.
        let place = offset..offset + packet.data.len() as u64;
        let silence = silence.filter(|_| patches.is_free(&place) && is_media(&place));
        let (unit, rate) = (stream.track.time_base, stream.track.sample_rate);
        let ticks = |duration: u64| i64::try_from(duration).unwrap_or(i64::MAX);
        let kind = if silence.is_some() {
            ChangeKind::Silenced
        } else {
            ChangeKind::Kept
        };
        changes.push(Change {
            time: time.map(|time| unit.to_time(time, rate)),
            duration: duration.map(|duration| unit.to_time(ticks(duration), rate)),
            ..Change::new(kind, Some(offset))
        });
        if let Some(data) = silence {
            patches.0.insert(offset, data);
        }
    }
}
