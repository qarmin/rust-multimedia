//! Movie fragments (`moof`): runs of samples that follow or replace the tables of the movie box.

mod mend;
mod walk;

use std::sync::Arc;

pub(super) use mend::mend;

use super::{
    Sample,
    boxes::{Boxes, FourCc, HEADER, Mp4Box, kind},
    movie::{FragmentDefaults, Mp4Track},
};
use crate::{
    error::{Error, Result},
    limits::Cancel,
    reader::ByteReader,
    search::occurrences,
};

mod track_flag {
    pub(super) const BASE_DATA_OFFSET: u32 = 0x1;
    pub(super) const DESCRIPTION_INDEX: u32 = 0x2;
    pub(super) const DEFAULT_DURATION: u32 = 0x8;
    pub(super) const DEFAULT_SIZE: u32 = 0x10;
    pub(super) const DEFAULT_FLAGS: u32 = 0x20;
    pub(super) const BASE_IS_MOOF: u32 = 0x2_0000;
}

mod run_flag {
    pub(super) const DATA_OFFSET: u32 = 0x1;
    pub(super) const FIRST_SAMPLE_FLAGS: u32 = 0x4;
    pub(super) const DURATION: u32 = 0x100;
    pub(super) const SIZE: u32 = 0x200;
    pub(super) const FLAGS: u32 = 0x400;
    pub(super) const COMPOSITION: u32 = 0x800;
}

const SAMPLE_IS_NON_SYNC: u32 = 0x1_0000;

/// What a run tells of every sample.
#[derive(Debug, Clone)]
pub(super) enum Entries<'a> {
    Lent(&'a [u8]),
    /// Out of a fragment that was corrected.
    Own(Arc<[u8]>),
}

impl Entries<'_> {
    pub(super) fn copied(bytes: &[u8]) -> Self {
        Self::Own(bytes.into())
    }

    fn bytes(&self) -> &[u8] {
        match self {
            Self::Lent(bytes) => bytes,
            Self::Own(bytes) => bytes,
        }
    }
}

/// One `trun`, its samples still undecoded.
#[derive(Debug, Clone)]
pub(super) struct Run<'a> {
    count: u32,
    flags: u32,
    first_sample_flags: Option<u32>,
    defaults: FragmentDefaults,
    entries: Entries<'a>,
    offset: u64,
    dts: i64,
}

#[derive(Debug, Default, Clone)]
pub(super) struct TrackRuns<'a> {
    pub(super) runs: Vec<Run<'a>>,
    pub(super) samples: u64,
    pub(super) bytes: u64,
    /// Decoding time after the last run.
    pub(super) end: i64,
    /// Value of `Sequence::jumps` at the last run.
    jumps: u32,
}

/// Follows the numbers of the fragments.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct Sequence {
    last: Option<u32>,
    /// How many times a number was left out.
    jumps: u32,
}

impl Sequence {
    fn update(&mut self, moof: &Mp4Box<'_>) {
        let number = moof.child(kind::MFHD).and_then(|mfhd| {
            let mut reader = ByteReader::new(mfhd.payload, mfhd.payload_offset, "mfhd box");
            reader.skip(size_of::<u32>()).ok()?;
            reader.u32_be().ok()
        });
        if let (Some(last), Some(number)) = (self.last, number)
            && number > last.saturating_add(1)
        {
            self.jumps += 1;
        }
        self.last = number;
    }
}

fn moof_error(moof: &Mp4Box<'_>, what: &'static str) -> Error {
    Error::Malformed {
        what,
        offset: moof.offset,
    }
}

/// Movie fragments anywhere behind `from`, for files whose boxes do not lead to them.
pub(super) fn find<'a>(data: &'a [u8], from: usize, cancel: &Cancel) -> Vec<Mp4Box<'a>> {
    let named = occurrences(data, from, &kind::MOOF, cancel).filter_map(|name| {
        let start = name.checked_sub(size_of::<FourCc>()).filter(|&start| start >= from)?;
        let found = Boxes::new(data.get(start..)?, start as u64).next()?.ok()?;
        found.child(kind::TRAF).filter(|_| !found.overruns)?;
        Some(found)
    });
    named.collect()
}

/// Adds the fragments that the boxes do not lead to: those behind `end`, where the boxes stop to make sense, and then also those in the last
/// box, which may have a wrong size. Returns whether there were any.
pub(super) fn add_hidden<'a>(
    data: &'a [u8],
    last_payload: usize,
    end: usize,
    fragments: &mut Vec<Mp4Box<'a>>,
    cancel: &Cancel,
) -> bool {
    let is_whole = data
        .get(end..)
        .unwrap_or_default()
        .iter()
        .take(HEADER)
        .all(|&byte| byte == 0);
    let from = if is_whole { end } else { last_payload.min(end) };
    let hidden = below_movie(data, end).into_iter().chain(find(data, from, cancel));
    let hidden: Vec<_> = hidden
        .filter(|found| fragments.iter().all(|known| known.offset != found.offset))
        .collect();
    let is_broken = !hidden.is_empty();
    fragments.extend(hidden);
    fragments.sort_by_key(|found| found.offset);
    is_broken
}

/// The first fragment when the end of a `moov` that got longer, as `mp4mux` of `GStreamer` makes it for AC-3, was written over its
/// header.
fn below_movie(data: &[u8], movie_end: usize) -> Option<Mp4Box<'_>> {
    const NAME: usize = size_of::<FourCc>();
    /// The header of the fragment, and the size in front of the name of its first box.
    const MOST_OVERLAP: usize = HEADER + NAME;
    let from = movie_end.checked_sub(MOST_OVERLAP)?;
    let near = data.get(from..movie_end + MOST_OVERLAP)?;
    let name = near.windows(NAME).position(|name| name == kind::MFHD)?;
    let body = (from + name).checked_sub(NAME)?;
    let rest = data.get(body..)?;
    let parts = Boxes::new(rest, 0).map_while(Result::ok);
    let parts = parts.take_while(|part| [kind::MFHD, kind::TRAF].contains(&part.kind) && !part.overruns);
    let last = parts.last().filter(|part| part.kind == kind::TRAF)?;
    let size = last.payload_offset as usize + last.payload.len();
    Some(Mp4Box {
        kind: kind::MOOF,
        offset: body.checked_sub(HEADER)? as u64,
        payload_offset: body as u64,
        payload: rest.get(..size)?,
        overruns: false,
    })
}

/// A box that is a fragment by what is in it, whatever its name.
pub(super) fn is_fragment(found: &Mp4Box<'_>) -> bool {
    found.kind == kind::MOOF
        || found
            .child(kind::TRAF)
            .is_some_and(|track| track.child(kind::TFHD).is_some())
}

/// Adds the runs of one fragment to `runs`, which is parallel to `tracks`.
///
/// A gap in the times alone is no error, as recordings of live streams have them, nor is one in the numbers alone, as
/// some programs count the fragments of every track or skip numbers; both together mean that fragments were lost.
pub(super) fn parse_moof<'a, 'b>(
    moof: &Mp4Box<'b>,
    tracks: &[Mp4Track<'_>],
    runs: &mut [TrackRuns<'a>],
    sequence: &mut Sequence,
    keep: fn(&'b [u8]) -> Entries<'a>,
) -> Result<()> {
    sequence.update(moof);
    let mut is_after_gap = false;
    let mut without_size = None;
    // Without an explicit base the data of a track follows that of the previous one.
    let mut implicit_base = moof.offset;
    for traf in moof.children() {
        let traf = traf?;
        if traf.kind != kind::TRAF {
            continue;
        }
        let tfhd = traf
            .child(kind::TFHD)
            .ok_or_else(|| moof_error(moof, "track fragment without tfhd box"))?;
        let mut reader = ByteReader::new(tfhd.payload, tfhd.payload_offset, "tfhd box");
        let flags = reader.u32_be()?;
        let id = reader.u32_be()?;
        let Some((track, runs)) = tracks
            .iter()
            .zip(runs.iter_mut())
            .find(|(track, _)| track.info.id == id)
        else {
            return Err(moof_error(moof, "fragment of an unknown track"));
        };
        let mut base = if flags & track_flag::BASE_DATA_OFFSET != 0 {
            reader.u64_be()?
        } else if flags & track_flag::BASE_IS_MOOF != 0 {
            moof.offset
        } else {
            implicit_base
        };
        let mut defaults = track.defaults;
        if flags & track_flag::DESCRIPTION_INDEX != 0 {
            defaults.description = reader.u32_be()?;
        }
        for (flag, value) in [
            (track_flag::DEFAULT_DURATION, &mut defaults.duration),
            (track_flag::DEFAULT_SIZE, &mut defaults.size),
            (track_flag::DEFAULT_FLAGS, &mut defaults.flags),
        ] {
            if flags & flag != 0 {
                *value = reader.u32_be()?;
            }
        }
        if let Some(tfdt) = traf.child(kind::TFDT) {
            let start = parse_decode_time(&tfdt)?;
            is_after_gap |= runs.samples > 0 && start > runs.end && sequence.jumps > runs.jumps;
            runs.end = start;
        }
        runs.jumps = sequence.jumps;
        let run_base = base;
        let mut first = None::<Entry>;
        for trun in traf.children() {
            let trun = trun?;
            if trun.kind == kind::TRUN {
                if let Some(first) = &first
                    && defaults.complete(&trun, first)
                {
                    without_size.get_or_insert(trun.offset);
                }
                base = runs.push(&trun, run_base, base, defaults, keep)?;
                first = first.or_else(|| runs.runs.last()?.entry(0));
            }
        }
        implicit_base = base;
    }
    if let Some(offset) = without_size {
        return Err(Error::Malformed {
            what: "file: a run of samples without their size",
            offset,
        });
    }
    if is_after_gap {
        return Err(moof_error(moof, "file: movie fragments are missing"));
    }
    Ok(())
}

impl FragmentDefaults {
    /// `mp4mux` of `GStreamer` leaves out the size and the duration of samples that are like the first one of the fragment, but does not
    /// tell that these are the usual ones. Returns whether there was no size.
    fn complete(&mut self, trun: &Mp4Box<'_>, first: &Entry) -> bool {
        let flags = trun.payload.first_chunk().map_or(0, |&flags| u32::from_be_bytes(flags));
        if flags & run_flag::DURATION == 0 && self.duration == 0 {
            self.duration = first.duration;
        }
        let is_untold = flags & run_flag::SIZE == 0 && self.size == 0;
        if is_untold {
            self.size = first.size;
        }
        is_untold && first.size > 0
    }
}

fn parse_decode_time(tfdt: &Mp4Box<'_>) -> Result<i64> {
    let mut reader = ByteReader::new(tfdt.payload, tfdt.payload_offset, "tfdt box");
    let version = reader.u8()?;
    reader.skip(3)?;
    let time = if version == 0 {
        u64::from(reader.u32_be()?)
    } else {
        reader.u64_be()?
    };
    i64::try_from(time).map_err(|_| reader.malformed())
}

impl<'a> TrackRuns<'a> {
    /// Without times of their own the fragments go on where the tables of the movie box end.
    pub(super) fn behind(track: &Mp4Track<'_>) -> Self {
        let ticks = track.table.as_ref().map_or(0, |table| table.time_totals().0);
        Self {
            end: i64::try_from(ticks).unwrap_or(0),
            ..Self::default()
        }
    }

    /// Returns the offset behind the data of the run.
    fn push<'b>(
        &mut self,
        trun: &Mp4Box<'b>,
        base: u64,
        previous_end: u64,
        defaults: FragmentDefaults,
        keep: fn(&'b [u8]) -> Entries<'a>,
    ) -> Result<u64> {
        let mut reader = ByteReader::new(trun.payload, trun.payload_offset, "trun box");
        let flags = reader.u32_be()?;
        let count = reader.u32_be()?;
        let offset = if flags & run_flag::DATA_OFFSET != 0 {
            base.saturating_add_signed(i64::from(reader.i32_be()?))
        } else {
            previous_end
        };
        let first_sample_flags = (flags & run_flag::FIRST_SAMPLE_FLAGS != 0)
            .then(|| reader.u32_be())
            .transpose()?;
        let length = (count as usize).saturating_mul(entry_size(flags));
        let run = Run {
            count,
            flags,
            first_sample_flags,
            defaults,
            entries: keep(reader.bytes(length)?),
            offset,
            dts: self.end,
        };
        if run.entries.bytes().is_empty() && count > 0 && defaults.size == 0 {
            return Err(reader.malformed());
        }
        let (bytes, ticks) = run.totals();
        self.samples += u64::from(count);
        self.bytes = self.bytes.saturating_add(bytes);
        self.end = self.end.saturating_add_unsigned(ticks);
        self.runs.push(run);
        Ok(offset.saturating_add(bytes))
    }
}

const fn entry_size(flags: u32) -> usize {
    let fields = flags & (run_flag::DURATION | run_flag::SIZE | run_flag::FLAGS | run_flag::COMPOSITION);
    fields.count_ones() as usize * size_of::<u32>()
}

struct Entry {
    duration: u32,
    size: u32,
    flags: u32,
    composition: i32,
}

impl Run<'_> {
    fn entry(&self, index: u32) -> Option<Entry> {
        if index >= self.count {
            return None;
        }
        let width = entry_size(self.flags);
        let start = index as usize * width;
        let mut fields = self
            .entries
            .bytes()
            .get(start..start + width)?
            .as_chunks::<4>()
            .0
            .iter();
        let mut field = |flag: u32| {
            (self.flags & flag != 0)
                .then(|| fields.next().map(|bytes| u32::from_be_bytes(*bytes)))
                .flatten()
        };
        let duration = field(run_flag::DURATION).unwrap_or(self.defaults.duration);
        let size = field(run_flag::SIZE).unwrap_or(self.defaults.size);
        let flags = field(run_flag::FLAGS);
        let composition = field(run_flag::COMPOSITION).unwrap_or(0).cast_signed();
        let flags = match self.first_sample_flags {
            Some(first) if index == 0 => first,
            _ => flags.unwrap_or(self.defaults.flags),
        };
        Some(Entry {
            duration,
            size,
            flags,
            composition,
        })
    }

    /// Bytes and ticks of all samples.
    fn totals(&self) -> (u64, u64) {
        if self.flags & (run_flag::DURATION | run_flag::SIZE) == 0 {
            let count = u64::from(self.count);
            return (
                count * u64::from(self.defaults.size),
                count * u64::from(self.defaults.duration),
            );
        }
        (0..self.count)
            .map_while(|index| self.entry(index))
            .fold((0, 0), |(bytes, ticks), entry| {
                (bytes + u64::from(entry.size), ticks + u64::from(entry.duration))
            })
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct RunCursor {
    run: usize,
    sample: u32,
    offset: u64,
    dts: i64,
}

impl RunCursor {
    pub(super) fn next(&mut self, runs: &[Run<'_>]) -> Option<Sample> {
        loop {
            let run = runs.get(self.run)?;
            if self.sample == 0 {
                self.offset = run.offset;
                self.dts = run.dts;
            }
            let Some(entry) = run.entry(self.sample) else {
                self.run += 1;
                self.sample = 0;
                continue;
            };
            let sample = Sample {
                offset: self.offset,
                size: u64::from(entry.size),
                dts: self.dts,
                duration: entry.duration,
                composition: entry.composition,
                key: entry.flags & SAMPLE_IS_NON_SYNC == 0,
                description: run.defaults.description,
            };
            self.sample += 1;
            self.offset = self.offset.saturating_add(sample.size);
            self.dts = self.dts.saturating_add(i64::from(entry.duration));
            return Some(sample);
        }
    }
}
