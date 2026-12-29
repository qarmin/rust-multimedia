//! The movie box: tracks, their time lines and their sample tables.

use std::time::Duration;

use super::{
    FIRST_DESCRIPTION,
    boxes::{Mp4Box, kind},
    doubt::correct_count,
    edits::{LastShown, Shifts, apply_edits, join_tiny_ends, length_of_samples, parse_edits},
    runs::Runs,
    sample_entry::{Handler, SampleEntry},
    tables::{ChunkOffsets, Records, SampleSizes, SampleTable, SoundPacking},
};
use crate::{
    error::{Error, Result},
    media::{Orientation, PixelAspect, Rotation, TimeBase, Track, TrackKind},
    reader::ByteReader,
};

const FIXED_ONE: i32 = 1 << 16;
const MATRIX_BYTES_BEFORE_LAST_ROW: usize = 4;

/// Defaults of `trex` for the fragments of one track.
#[derive(Debug, Clone, Copy)]
pub(super) struct FragmentDefaults {
    pub(super) duration: u32,
    pub(super) size: u32,
    pub(super) flags: u32,
    pub(super) description: u32,
}

impl Default for FragmentDefaults {
    fn default() -> Self {
        Self {
            duration: 0,
            size: 0,
            flags: 0,
            description: FIRST_DESCRIPTION,
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct Mp4Track<'a> {
    #[cfg(feature = "rewrite")]
    pub(super) trak: Mp4Box<'a>,
    pub(super) info: Track,
    pub(super) table: Option<SampleTable<'a>>,
    /// Added to every time stamp, so that the presentation starts at zero.
    pub(super) shifts: Shifts,
    pub(super) last_shown: LastShown,
    /// `last_shown` is not meant so.
    #[cfg(feature = "edit")]
    pub(super) shows_end: bool,
    /// The edits leave out nearly all of the sound, so players are silent.
    pub(super) hides_sound: bool,
    /// Taken from decoding times only, see [`SampleTable::composition_lead`].
    pub(super) lead: i64,
    pub(super) defaults: FragmentDefaults,
    /// Descriptions after the first one, which is part of `info`.
    other_entries: Vec<SampleEntry>,
}

#[derive(Debug, Default)]
pub(super) struct Movie<'a> {
    pub(super) duration: Option<Duration>,
    pub(super) time_scale: u32,
    pub(super) tracks: Vec<Mp4Track<'a>>,
    /// Damage that did not prevent reading the rest.
    pub(super) errors: Vec<Error>,
}

impl<'a> Movie<'a> {
    pub(super) fn parse(moov: &Mp4Box<'a>, max_tracks: usize) -> Result<Self> {
        if moov.child(kind::CMOV).is_some() {
            return Err(Error::Unsupported("compressed movie box".to_owned()));
        }
        let mut movie = Self::default();
        if let Some(mvhd) = moov.child(kind::MVHD) {
            let (scale, ticks) = parse_time_scale(&mvhd, "mvhd box")?;
            movie.time_scale = scale;
            movie.duration = duration_of(ticks, scale);
        }
        for child in moov.children() {
            let child = match child {
                Ok(child) => child,
                Err(error) => {
                    movie.errors.push(error);
                    break;
                }
            };
            if child.kind != kind::TRAK || is_empty(&child) {
                continue;
            }
            if movie.tracks.len() >= max_tracks {
                return Err(Error::LimitExceeded {
                    what: "number of tracks",
                    limit: max_tracks as u64,
                });
            }
            match Mp4Track::parse(&child, movie.time_scale, &mut movie.errors) {
                Ok(track) => movie.tracks.push(track),
                Err(error) => movie.errors.push(error),
            }
        }
        if let Some(mvex) = moov.child(kind::MVEX) {
            movie.apply_defaults(&mvex)?;
        }
        Ok(movie)
    }

    fn apply_defaults(&mut self, mvex: &Mp4Box<'_>) -> Result<()> {
        for trex in mvex.children().flatten().filter(|child| child.kind == kind::TREX) {
            let mut reader = ByteReader::new(trex.payload, trex.payload_offset, "trex box");
            reader.skip(4)?;
            let id = reader.u32_be()?;
            let defaults = FragmentDefaults {
                description: reader.u32_be()?,
                duration: reader.u32_be()?,
                size: reader.u32_be()?,
                flags: reader.u32_be()?,
            };
            for track in self.tracks.iter_mut().filter(|track| track.info.id == id) {
                track.defaults = defaults;
            }
        }
        Ok(())
    }
}

pub(super) fn duration_of(ticks: u64, scale: u32) -> Option<Duration> {
    let seconds = ticks as f64 / f64::from(scale);
    (ticks > 0 && scale > 0).then(|| Duration::try_from_secs_f64(seconds).ok())?
}

/// Time scale and duration, laid out the same way in `mvhd` and `mdhd`. An unknown duration (all ones) becomes zero.
fn parse_time_scale(header: &Mp4Box<'_>, what: &'static str) -> Result<(u32, u64)> {
    let mut reader = ByteReader::new(header.payload, header.payload_offset, what);
    let version = reader.u8()?;
    reader.skip(3)?;
    if version == 0 {
        reader.skip(8)?;
        let scale = reader.u32_be()?;
        let ticks = reader.u32_be()?;
        Ok((scale, if ticks == u32::MAX { 0 } else { u64::from(ticks) }))
    } else {
        reader.skip(16)?;
        let scale = reader.u32_be()?;
        let ticks = reader.u64_be()?;
        Ok((scale, if ticks == u64::MAX { 0 } else { ticks }))
    }
}

/// How far the matrix of a track stretches the picture, `None` if evenly.
fn stretch((a, b): (i32, i32), (c, d): (i32, i32)) -> Option<PixelAspect> {
    /// Of the longer side: what rounding of the matrix can make.
    const TOLERANCE: f64 = 0.001;
    let length = |x: i32, y: i32| f64::from(x).hypot(f64::from(y));
    let (across, down) = (length(a, b), length(c, d));
    let is_even = (across - down).abs() <= across.max(down) * TOLERANCE;
    if is_even {
        return None;
    }
    PixelAspect::new(across.round() as u32, down.round() as u32)
}

/// Track number, orientation and the shape of samples if the matrix changes it.
fn parse_track_header(tkhd: &Mp4Box<'_>) -> Result<(u32, Orientation, Option<PixelAspect>)> {
    let mut reader = ByteReader::new(tkhd.payload, tkhd.payload_offset, "tkhd box");
    let version = reader.u8()?;
    reader.skip(if version == 0 { 11 } else { 19 })?;
    let id = reader.u32_be()?;
    reader.skip(if version == 0 { 24 } else { 28 })?;
    let mut row = || -> Result<(i32, i32)> {
        let pair = (reader.i32_be()?, reader.i32_be()?);
        reader.skip(MATRIX_BYTES_BEFORE_LAST_ROW)?;
        Ok(pair)
    };
    let (a, b) = row()?;
    let (c, d) = row()?;
    let orientation = match (
        a.signum() * i32::from(a.abs() >= FIXED_ONE / 2),
        b.signum(),
        c.signum(),
        d.signum(),
    ) {
        (0, 1, -1, 0) => Orientation::turned(Rotation::Clockwise90),
        (-1, 0, 0, -1) => Orientation::turned(Rotation::Half),
        (0, -1, 1, 0) => Orientation::turned(Rotation::Clockwise270),
        (-1, 0, 0, 1) => Orientation::mirrored(Rotation::None),
        (0, -1, -1, 0) => Orientation::mirrored(Rotation::Clockwise90),
        (1, 0, 0, -1) => Orientation::mirrored(Rotation::Half),
        (0, 1, 1, 0) => Orientation::mirrored(Rotation::Clockwise270),
        _ => Orientation::UPRIGHT,
    };
    Ok((id, orientation, stretch((a, b), (c, d))))
}

/// `QuickTime` leaves tracks whose content was moved or deleted in the file, with nothing in their tables.
fn is_empty(trak: &Mp4Box<'_>) -> bool {
    let media = trak.child(kind::MDIA).and_then(|mdia| mdia.child(kind::MINF));
    media
        .and_then(|minf| minf.child(kind::STBL))
        .is_some_and(|stbl| stbl.payload.is_empty())
}

impl<'a> Mp4Track<'a> {
    fn parse(trak: &Mp4Box<'a>, movie_scale: u32, errors: &mut Vec<Error>) -> Result<Self> {
        let missing = |what| Error::Malformed {
            what,
            offset: trak.offset,
        };
        let tkhd = trak
            .child(kind::TKHD)
            .ok_or_else(|| missing("track without tkhd box"))?;
        let (id, orientation, stretched) = parse_track_header(&tkhd)?;
        let mdia = trak
            .child(kind::MDIA)
            .ok_or_else(|| missing("track without mdia box"))?;
        let mdhd = mdia
            .child(kind::MDHD)
            .ok_or_else(|| missing("track without mdhd box"))?;
        let (scale, ticks) = parse_time_scale(&mdhd, "mdhd box")?;
        let handler = mdia
            .child(kind::HDLR)
            .map_or(Ok(Handler::Other), |hdlr| Handler::parse(&hdlr))?;
        let stbl = mdia
            .child(kind::MINF)
            .and_then(|minf| minf.child(kind::STBL))
            .ok_or_else(|| missing("track without stbl box"))?;
        let stsd = stbl
            .child(kind::STSD)
            .ok_or_else(|| missing("track without stsd box"))?;
        let mut entries = SampleEntry::parse_all(&stsd, handler)?.into_iter();
        let mut entry = entries
            .next()
            .ok_or_else(|| missing("track without a sample description"))?;
        if let TrackKind::Video(video) = &mut entry.kind {
            video.orientation = orientation;
            video.pixel_aspect = stretched.or(video.pixel_aspect);
        }
        let is_video = matches!(entry.kind, TrackKind::Video(_));
        let mut edits = trak
            .child(kind::EDTS)
            .and_then(|edts| edts.child(kind::ELST))
            .map(|elst| parse_edits(&elst))
            .transpose()
            .unwrap_or_else(|error| {
                errors.push(error);
                None
            })
            .unwrap_or_default();
        let is_sound = matches!(entry.kind, TrackKind::Audio { .. });
        let hides_sound = is_sound && join_tiny_ends(&mut edits, movie_scale, scale);
        let table = match parse_table(&stbl, &entry) {
            Ok(mut table) => {
                if let Some(table) = &mut table {
                    let offset = stbl.offset;
                    let damaged = table
                        .mend_times(length_of_samples(&edits, movie_scale, scale, ticks), is_sound)
                        .into_iter();
                    errors.extend(damaged.map(|what| Error::Malformed { what, offset }));
                    table.find_steps_back(ticks);
                }
                table
            }
            Err(error) => {
                errors.push(error);
                None
            }
        };
        let (shifts, last_shown) = apply_edits(&edits, movie_scale, scale);
        let ticks = table.as_ref().map_or(ticks, |table| table.time_totals().0);
        let mut track = Self {
            #[cfg(feature = "rewrite")]
            trak: *trak,
            info: Track {
                id,
                kind: entry.kind,
                time_base: TimeBase::new(1, scale),
                duration: duration_of(ticks, scale),
                packet_count: table.as_ref().map(|table| u64::from(table.sizes.count())),
                byte_count: table.as_ref().filter(|_| is_video).map(|table| table.sizes.total()),
                nominal_frame_rate: None,
                codec_config: entry.codec_config,
            },
            lead: table.as_ref().map_or(0, SampleTable::composition_lead),
            table,
            shifts,
            last_shown,
            #[cfg(feature = "edit")]
            shows_end: super::edits::last_as_long(&edits, movie_scale, scale, ticks),
            hides_sound,
            defaults: FragmentDefaults::default(),
            other_entries: entries.collect(),
        };
        track.forget_senseless_edits(i64::try_from(ticks).unwrap_or(i64::MAX));
        Ok(track)
    }

    /// `isomp4mux` and `isofmp4mux` of GStreamer may let sound begin many hours behind its end, so that nothing of it would be shown. A few
    /// packets that are nothing but the delay of their encoder are left alone.
    pub(super) fn forget_senseless_edits(&mut self, end: i64) {
        let second = i64::from(self.info.time_base.denominator);
        let is_sound = matches!(self.info.kind, TrackKind::Audio { .. });
        if is_sound && end > 0 && self.shifts.hide_all_until(end.saturating_add(second)) {
            self.hides_sound = true;
            self.shifts = Shifts::default();
            self.last_shown = LastShown::Everything;
        }
    }

    /// Seconds from the start of the file until nothing of the track is shown any more.
    pub(super) fn shown_length(&self) -> Option<Duration> {
        let whole = self.info.duration?;
        let base = self.info.time_base;
        let seconds = |ticks: i64| Duration::try_from_secs_f64(base.seconds(ticks.max(0))).unwrap_or_default();
        let whole = whole.saturating_add(seconds(self.shifts.last()));
        Some(match self.last_shown {
            LastShown::Until(end) | LastShown::Cut(end) => whole.min(seconds(end)),
            LastShown::Everything | LastShown::SeveralPieces => whole,
        })
    }

    /// Number of the sample description with this configuration.
    #[cfg(feature = "rewrite")]
    pub(super) fn description_of(&self, config: &[u8]) -> u32 {
        let known = [&self.info.codec_config]
            .into_iter()
            .chain(self.other_entries.iter().map(|entry| &entry.codec_config));
        let number = (FIRST_DESCRIPTION..)
            .zip(known)
            .find(|(_, known)| known.as_slice() == config);
        number.map_or(FIRST_DESCRIPTION, |(number, _)| number)
    }

    /// Codec configuration of a sample description, counted from one.
    pub(super) fn config(&self, description: u32) -> Result<Vec<u8>> {
        let index = (description as usize).checked_sub(FIRST_DESCRIPTION as usize + 1);
        // sloppy muxers write a wrong number for tracks with one description
        let Some(entry) = index.and_then(|index| self.other_entries.get(index)) else {
            return Ok(self.info.codec_config.clone());
        };
        let codec = |kind: &TrackKind| match kind {
            TrackKind::Video(video) => Some(video.codec),
            _ => None,
        };
        if codec(&entry.kind) != codec(&self.info.kind) {
            return Err(Error::Unsupported("a track that changes its codec".to_owned()));
        }
        Ok(entry.codec_config.clone())
    }
}

/// `None` for the empty tables of a fragmented file.
fn parse_table<'a>(stbl: &Mp4Box<'a>, entry: &SampleEntry) -> Result<Option<SampleTable<'a>>> {
    fn full_box<'a>(
        stbl: &Mp4Box<'a>,
        kind: super::boxes::FourCc,
        what: &'static str,
    ) -> Result<Option<ByteReader<'a>>> {
        let Some(found) = stbl.child(kind) else { return Ok(None) };
        let mut reader = ByteReader::new(found.payload, found.payload_offset, what);
        reader.skip(4)?;
        Ok(Some(reader))
    }
    let missing = |what| Error::Malformed {
        what,
        offset: stbl.offset,
    };
    let sizes = if let Some(mut reader) = full_box(stbl, kind::STSZ, "stsz box")? {
        SampleSizes::parse_stsz(&mut reader)?
    } else if let Some(mut reader) = full_box(stbl, kind::STZ2, "stz2 box")? {
        SampleSizes::parse_stz2(&mut reader)?
    } else {
        return Err(missing("sample table without stsz box"));
    };
    if sizes.count() == 0 {
        return Ok(None);
    }
    let chunks = if let Some(mut reader) = full_box(stbl, kind::STCO, "stco box")? {
        ChunkOffsets::Bits32(Records::parse(&mut reader)?)
    } else if let Some(mut reader) = full_box(stbl, kind::CO64, "co64 box")? {
        ChunkOffsets::Bits64(Records::parse(&mut reader)?)
    } else {
        return Err(missing("sample table without stco box"));
    };
    let mut time_to_sample =
        full_box(stbl, kind::STTS, "stts box")?.ok_or_else(|| missing("sample table without stts box"))?;
    let mut sample_to_chunk =
        full_box(stbl, kind::STSC, "stsc box")?.ok_or_else(|| missing("sample table without stsc box"))?;
    let packing = match sizes {
        // QuickTime writes size 1 for sound whose real size follows from the sample entry
        SampleSizes::Fixed { size: 1, .. } => entry.packing,
        SampleSizes::Fixed { size, .. } if !entry.has_frames => entry.packing.map(|_| SoundPacking {
            samples_per_packet: 1,
            bytes_per_packet: size,
        }),
        _ => None,
    };
    let mut table = SampleTable {
        time_to_sample: Records::parse(&mut time_to_sample)?.into(),
        composition: full_box(stbl, kind::CTTS, "ctts box")?
            .map(|mut reader| Records::parse(&mut reader))
            .transpose()?
            .map(Runs::from),
        sync: full_box(stbl, kind::STSS, "stss box")?
            .map(|mut reader| Records::parse(&mut reader))
            .transpose()?,
        partial_sync: full_box(stbl, kind::STPS, "stps box")?
            .map(|mut reader| Records::parse(&mut reader))
            .transpose()?,
        sample_to_chunk: Records::parse(&mut sample_to_chunk)?,
        sizes,
        chunks,
        packing,
        has_steps_back: false,
        #[cfg(feature = "repair")]
        keeps_homeless: false,
    };
    correct_count(&mut table);
    Ok(Some(table))
}
