//! MP4, MOV, M4V and 3GP: ISO/IEC 14496-12 and the `QuickTime` File Format.

#[cfg(feature = "convert")]
mod account;
#[cfg(feature = "rewrite")]
mod assembly;
#[cfg(all(
    feature = "repair",
    any(
        feature = "h264",
        feature = "hevc",
        feature = "dnxhd",
        feature = "mjpeg",
        feature = "prores",
        feature = "h263",
        feature = "av1"
    )
))]
pub(crate) mod bare;
mod boxes;
#[cfg(feature = "rewrite")]
mod chapters;
mod doubt;
mod edits;
mod fragments;
#[cfg(feature = "repair")]
mod gaps;
#[cfg(feature = "convert")]
mod keyed;
#[cfg(feature = "repair")]
mod lengths;
mod light;
#[cfg(any(
    feature = "convert",
    all(
        feature = "repair",
        any(
            feature = "h264",
            feature = "hevc",
            feature = "dnxhd",
            feature = "mjpeg",
            feature = "prores",
            feature = "h263",
            feature = "av1"
        )
    )
))]
mod matrix;
#[cfg(feature = "repair")]
mod mend;
mod movie;
#[cfg(feature = "repair")]
mod recovery;
#[cfg(feature = "repair")]
mod relink;
#[cfg(feature = "check")]
mod reorder;
mod runs;
mod sample_entry;
#[cfg(feature = "convert")]
mod skeleton;
#[cfg(any(feature = "convert", feature = "repair"))]
mod stream;
mod tables;
mod tree;
#[cfg(feature = "rewrite")]
mod writer;

use std::borrow::Cow;

use boxes::{Boxes, Mp4Box, kind};
use edits::LastShown;
use fragments::{Entries, RunCursor, Sequence, TrackRuns};
use movie::{Movie, Mp4Track, duration_of};
#[cfg(feature = "convert")]
pub(super) use skeleton::empty_file;
use tables::TableCursor;

use super::Demuxer;
use crate::{
    error::{Error, Result},
    limits::{Cancel, Limits},
    media::{MediaInfo, Packet},
};

/// Samples that a file can tell of for each of its bytes, more than any that is whole has.
const MOST_SAMPLES_PER_BYTE: u64 = 2;
const MAX_TRACKS: usize = 1024;
const FIRST_DESCRIPTION: u32 = 1;
/// The packet has the settings of the ones before it.
#[cfg(feature = "check")]
const NOTHING_NEW: bool = false;

/// Where one sample is, before the time shift of the edit list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Sample {
    offset: u64,
    size: u64,
    dts: i64,
    duration: u32,
    composition: i32,
    key: bool,
    /// Number of the sample description, from one.
    description: u32,
}

#[derive(Debug, Clone)]
struct TrackCursor {
    table: TableCursor,
    runs: RunCursor,
    /// Read ahead, to find the track whose data comes next in the file.
    pending: Option<Sample>,
    enabled: bool,
    /// Samples read so far, which gives each its number.
    #[cfg(feature = "repair")]
    read: usize,
    /// Sample description the decoder knows about.
    description: u32,
}

#[derive(Debug, Clone)]
pub struct Mp4Demuxer<'a> {
    data: &'a [u8],
    limits: Limits,
    cancel: Cancel,
    info: MediaInfo,
    tracks: Vec<Mp4Track<'a>>,
    runs: Vec<TrackRuns<'a>>,
    cursors: Vec<TrackCursor>,
    errors: Vec<Error>,
    #[cfg(feature = "rewrite")]
    moov: Mp4Box<'a>,
    #[cfg(feature = "rewrite")]
    movie_scale: u32,
    /// Corrections of the offsets in the index.
    #[cfg(feature = "repair")]
    shifts: Vec<relink::Shift>,
    /// Samples that the index is wrong about.
    #[cfg(feature = "repair")]
    mended: mend::Mended,
    /// New offsets of composition for those that are lost.
    #[cfg(feature = "check")]
    compositions: reorder::Compositions,
    /// When the sample read last is over.
    #[cfg(feature = "rewrite")]
    last_end: Option<i64>,
    /// Samples that may still be read since the last rewind. A damaged count in an index may tell of billions of samples behind the end.
    left: u64,
    /// How many of `errors` come from opening the file; reading adds its own, which a rewind forgets.
    opening_errors: usize,
}

impl<'a> Mp4Demuxer<'a> {
    pub fn new(data: &'a [u8], limits: Limits, cancel: &Cancel) -> Result<Self> {
        let mut moov = None;
        let mut fragments = Vec::new();
        // Junk behind the last box is common and harmless; samples that are missing are noticed when they are read.
        let mut end = 0;
        // the size of the last box may be what is wrong
        let mut last_payload = 0;
        let mut cut_off = None;
        for found in Boxes::new(data, 0).map_while(Result::ok) {
            if !found.kind.iter().all(|byte| byte.is_ascii_graphic() || *byte == b' ')
                && !fragments::is_fragment(&found)
            {
                break;
            }
            if found.overruns {
                cut_off = Some(found.offset);
            } else {
                end = found.payload_offset as usize + found.payload.len();
                last_payload = found.payload_offset as usize;
            }
            match found.kind {
                kind::MOOV if moov.is_none() => moov = Some(found),
                _ if fragments::is_fragment(&found) => fragments.push(found),
                _ => {}
            }
        }
        let moov = moov.ok_or(Error::Malformed {
            what: "file: no moov box",
            offset: 0,
        })?;
        let is_broken =
            moov.child(kind::MVEX).is_some() && fragments::add_hidden(data, last_payload, end, &mut fragments, cancel);
        let mended = tree::mend(data, &moov);
        let mut demuxer = match (Self::with_movie(data, &moov, &fragments, limits, cancel), &mended) {
            (Err(Error::Cancelled), _) => return Err(Error::Cancelled),
            // the reason why nothing can be read is the damage, and not that something is not supported
            (Err(_), Some(mended)) if !mended.damage.is_empty() => {
                return Err(Error::Malformed {
                    what: mended.damage.first().copied().unwrap_or("moov box"),
                    offset: moov.offset,
                });
            }
            (opened, _) => opened?,
        };
        for what in mended.iter().flat_map(|mended| mended.damage.iter().rev()) {
            let offset = moov.offset;
            demuxer.errors.insert(0, Error::Malformed { what, offset });
            demuxer.opening_errors += 1;
        }
        #[cfg(feature = "check")]
        if demuxer.find_wrong_order()? {
            // it stands as the file has it until somebody repairs it
            demuxer.compositions.clear();
            demuxer.rewind();
            demuxer.errors.insert(
                0,
                Error::Malformed {
                    what: "sample table: composition times that do not fit the pictures",
                    offset: moov.offset,
                },
            );
            demuxer.opening_errors += 1;
        }
        if is_broken {
            let error = Error::Malformed {
                what: "file: boxes do not follow each other",
                offset: end as u64,
            };
            demuxer.errors.insert(0, error);
            demuxer.opening_errors += 1;
        }
        // a program reserves space for the description and writes an empty one first
        if let Some(offset) = cut_off
            && demuxer
                .tracks
                .iter()
                .all(|track| track.info.packet_count.unwrap_or(0) == 0)
        {
            let error = Error::Truncated {
                what: "file without any sample",
                offset,
            };
            demuxer.errors.push(error);
            demuxer.opening_errors += 1;
        }
        Ok(demuxer)
    }

    fn with_movie(
        data: &'a [u8],
        moov: &Mp4Box<'a>,
        fragments: &[Mp4Box<'a>],
        limits: Limits,
        cancel: &Cancel,
    ) -> Result<Self> {
        let mut movie = Movie::parse(moov, MAX_TRACKS)?;
        if moov.overruns {
            movie.errors.push(Error::Truncated {
                what: "moov box",
                offset: moov.offset,
            });
        }
        let mut demuxer = Self {
            data,
            limits,
            cancel: cancel.clone(),
            info: MediaInfo::default(),
            runs: movie.tracks.iter().map(TrackRuns::behind).collect(),
            cursors: Vec::new(),
            tracks: movie.tracks,
            errors: movie.errors,
            #[cfg(feature = "rewrite")]
            moov: *moov,
            #[cfg(feature = "rewrite")]
            movie_scale: movie.time_scale,
            #[cfg(feature = "repair")]
            shifts: Vec::new(),
            #[cfg(feature = "repair")]
            mended: mend::Mended::default(),
            #[cfg(feature = "check")]
            compositions: reorder::Compositions::default(),
            #[cfg(feature = "rewrite")]
            last_end: None,
            left: 0,
            opening_errors: 0,
        };
        if fragments.is_empty() {
            let impossible = doubt::find_impossible(data, moov, &demuxer.tracks);
            demuxer.errors.extend(impossible);
        }
        let mut sequence = Sequence::default();
        let mended = fragments::mend(data, fragments, &demuxer.tracks, cancel);
        for (index, moof) in fragments.iter().enumerate() {
            let (tracks, runs) = (&demuxer.tracks, &mut demuxer.runs);
            let parsed = if let Some(mended) = mended.get(&index) {
                let damage = mended.damage.iter().map(|&what| Error::Malformed {
                    what,
                    offset: moof.offset,
                });
                demuxer.errors.extend(damage);
                fragments::parse_moof(&mended.as_box(), tracks, runs, &mut sequence, Entries::copied)
            } else {
                fragments::parse_moof(moof, tracks, runs, &mut sequence, Entries::Lent)
            };
            demuxer.errors.extend(parsed.err());
        }
        demuxer.finish_info();
        let shown = demuxer.tracks.iter().filter_map(Mp4Track::shown_length).max();
        // the header is only trusted where the tables are damaged
        demuxer.info.duration = if demuxer.errors.is_empty() && shown.is_some() {
            shown
        } else {
            movie.duration.max(shown)
        };
        let silent = demuxer.tracks.iter().filter(|track| track.hides_sound);
        demuxer.errors.extend(silent.map(|_| Error::Malformed {
            what: "file: edits leave out the sound",
            offset: moov.offset,
        }));
        demuxer.opening_errors = demuxer.errors.len();
        demuxer.rewind();
        Ok(demuxer)
    }

    fn finish_info(&mut self) {
        for (track, runs) in self.tracks.iter_mut().zip(&self.runs) {
            let info = &mut track.info;
            if runs.samples > 0 {
                info.packet_count = Some(info.packet_count.unwrap_or(0) + runs.samples);
                if info.video().is_some() {
                    info.byte_count = Some(info.byte_count.unwrap_or(0).saturating_add(runs.bytes));
                }
                let ticks = u64::try_from(runs.end).unwrap_or(0);
                info.duration = info.duration.max(duration_of(ticks, info.time_base.denominator));
                // the edits were written before the fragments and only know what was there then
                track.last_shown = match track.last_shown {
                    LastShown::Everything | LastShown::Until(_) => LastShown::Everything,
                    LastShown::Cut(_) => LastShown::Cut(i64::MAX),
                    LastShown::SeveralPieces => LastShown::SeveralPieces,
                };
                track.forget_senseless_edits(runs.end);
            }
        }
        self.info.tracks = self.tracks.iter().map(|track| track.info.clone()).collect();
    }

    fn advance(&mut self, index: usize) -> Option<Error> {
        let error = self.read_ahead(index);
        #[cfg(feature = "repair")]
        if let Some(cursor) = self.cursors.get_mut(index)
            && let Some(sample) = &mut cursor.pending
        {
            match self.mended.get(&(index, cursor.read)) {
                Some(place) => (sample.offset, sample.size) = (place.start, place.end - place.start),
                None => sample.offset = relink::relocated(&self.shifts, sample.offset),
            }
            if let Some(&composition) = self.compositions.get(&(index, cursor.read)) {
                sample.composition = composition;
            }
            cursor.read += 1;
        }
        error
    }

    fn read_ahead(&mut self, index: usize) -> Option<Error> {
        let (track, cursor) = (self.tracks.get(index)?, self.cursors.get_mut(index)?);
        cursor.pending = None;
        self.left = self.left.checked_sub(1)?;
        if let Some(table) = &track.table {
            match cursor.table.next(table) {
                Some(Ok(sample)) => {
                    cursor.pending = Some(sample);
                    return None;
                }
                Some(Err(error)) => return Some(error),
                None => {}
            }
        }
        let runs = self.runs.get(index)?;
        cursor.pending = cursor.runs.next(&runs.runs);
        None
    }

    /// The sample whose data comes next in the file, and the index of its track.
    fn next_sample(&mut self) -> Option<(usize, Sample)> {
        let next = self
            .cursors
            .iter()
            .enumerate()
            .filter(|(_, cursor)| cursor.enabled)
            .filter_map(|(index, cursor)| cursor.pending.map(|sample| (index, sample)))
            .min_by_key(|(_, sample)| sample.offset);
        if let Some((index, _)) = next
            && let Some(error) = self.advance(index)
        {
            self.errors.push(error);
        }
        next
    }

    fn packet(&self, track: &Mp4Track<'a>, sample: Sample, switches: bool) -> Result<Packet<'a>> {
        let start = usize::try_from(sample.offset).ok();
        let bytes = start
            .and_then(|start| self.data.get(start..start.checked_add(sample.size as usize)?))
            .ok_or(Error::Truncated {
                what: "sample data",
                offset: sample.offset,
            })?;
        if sample.size > self.limits.max_packet_bytes {
            return Err(Error::LimitExceeded {
                what: "sample size in bytes",
                limit: self.limits.max_packet_bytes,
            });
        }
        let new_config = switches.then(|| track.config(sample.description)).transpose()?;
        let shown = sample.dts.saturating_add(i64::from(sample.composition));
        let decoded = sample.dts.saturating_sub(track.lead);
        Ok(Packet {
            track: track.info.id,
            offset: sample.offset,
            pts: Some(shown.saturating_add(track.shifts.at(shown))),
            dts: Some(decoded.saturating_add(track.shifts.at(decoded))),
            key: sample.key,
            new_config,
            data: Cow::Borrowed(bytes),
        })
    }
}

impl<'a> Demuxer<'a> for Mp4Demuxer<'a> {
    fn boxed_clone(&self) -> Box<dyn Demuxer<'a> + Send + 'a> {
        Box::new(self.clone())
    }

    fn info(&self) -> &MediaInfo {
        &self.info
    }

    fn structure_errors(&self) -> &[Error] {
        &self.errors
    }

    fn next_packet(&mut self) -> Result<Option<Packet<'a>>> {
        let Some((index, sample)) = self.next_sample() else {
            return Ok(None);
        };
        let switches = self
            .cursors
            .get_mut(index)
            .is_some_and(|cursor| sample.description != std::mem::replace(&mut cursor.description, sample.description));
        let packet = self.tracks.get(index).map(|track| self.packet(track, sample, switches));
        let packet = packet.transpose()?;
        #[cfg(feature = "rewrite")]
        {
            let pts = packet.as_ref().and_then(|packet| packet.pts);
            self.last_end = pts.map(|pts| pts.saturating_add(i64::from(sample.duration)));
        }
        Ok(packet)
    }

    fn rewind(&mut self) {
        self.errors.truncate(self.opening_errors);
        self.left = MOST_SAMPLES_PER_BYTE * self.data.len() as u64;
        self.cursors = vec![
            TrackCursor {
                table: TableCursor::default(),
                runs: RunCursor::default(),
                pending: None,
                enabled: true,
                #[cfg(feature = "repair")]
                read: 0,
                description: FIRST_DESCRIPTION,
            };
            self.tracks.len()
        ];
        for index in 0..self.tracks.len() {
            if let Some(error) = self.advance(index) {
                self.errors.push(error);
            }
        }
    }

    fn seek(&mut self, track: u32, pts: i64) -> Result<()> {
        self.rewind();
        let index = self
            .tracks
            .iter()
            .position(|candidate| candidate.info.id == track)
            .ok_or(Error::Malformed {
                what: "seek: unknown track",
                offset: 0,
            })?;
        for (other, cursor) in self.cursors.iter_mut().enumerate() {
            cursor.enabled = other == index;
        }
        self.go_to(index, pts)
    }
}

impl Mp4Demuxer<'_> {
    /// Moves a track on to its last key sample shown at or before `pts`.
    fn go_to(&mut self, index: usize, pts: i64) -> Result<()> {
        let mut best = self.cursors.get(index).cloned();
        let moved = |track: &Mp4Track<'_>, time: i64| time.saturating_add(track.shifts.at(time));
        while let (Some(track), Some(cursor)) = (self.tracks.get(index), self.cursors.get(index))
            && let Some(sample) = cursor.pending
            && moved(track, sample.dts) <= pts
        {
            self.cancel.check()?;
            let shown = sample.dts.saturating_add(i64::from(sample.composition));
            if sample.key && moved(track, shown) <= pts {
                best = Some(cursor.clone());
            }
            self.advance(index);
        }
        if let (Some(best), Some(cursor)) = (best, self.cursors.get_mut(index)) {
            *cursor = best;
        }
        Ok(())
    }
}
