//! The boxes of an MP4 file written again: everything about the tracks is copied, only the sample tables and the times
//! are new.

use super::{
    boxes::{FourCc, Mp4Box, kind},
    tables::SoundPacking,
};
use crate::containers::output::Output;

pub(super) const FTYP: FourCc = *b"ftyp";
pub(super) const DEFAULT_FTYP: &[u8] = b"isom\0\0\x02\0isomiso2mp41";
/// Few enough that a player finds any sample quickly.
const MAX_CHUNK_SAMPLES: u32 = 64;
const LARGE_HEADER: u64 = 16;
const EMPTY_EDIT: i64 = -1;

/// A sample of the new file, its data already placed.
#[derive(Debug, Clone, Copy)]
pub(super) struct Placed {
    /// Offset inside the media data of the new file.
    pub(super) position: u64,
    pub(super) size: u32,
    pub(super) dts: i64,
    pub(super) composition: i32,
    pub(super) key: bool,
    pub(super) description: u32,
    /// The data does not follow that of the sample before, or it is time for a new chunk.
    pub(super) starts_chunk: bool,
}

/// Track of the new file.
pub(super) struct NewTrack<'t> {
    pub(super) trak: Mp4Box<'t>,
    pub(super) samples: Vec<Placed>,
    pub(super) media_scale: u32,
    /// Added to a decoding time of [`Placed`] to get the time in the presentation.
    pub(super) shift: i64,
    /// End of the last sample, when it is known.
    pub(super) end: Option<i64>,
    pub(super) packing: Option<SoundPacking>,
    /// Time in the presentation where it stops, whatever comes behind it.
    pub(super) limit: Option<i64>,
    pub(super) described: Option<Described>,
}

/// A video that is encoded in another way than the old one.
pub(super) struct Described {
    /// The only entry of `stsd`.
    pub(super) entry: Vec<u8>,
    /// Width and height that players show.
    pub(super) screen: (u32, u32),
}

pub(super) fn write_box(out: &mut Vec<u8>, kind: FourCc, fill: impl FnOnce(&mut Vec<u8>)) {
    let start = out.len();
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&kind);
    fill(out);
    let size = (out.len() - start) as u32;
    if let Some(field) = out.get_mut(start..start + 4) {
        field.copy_from_slice(&size.to_be_bytes());
    }
}

/// Puts something behind the content of a finished box.
pub(super) fn add_to_box(mut whole: Vec<u8>, content: &[u8]) -> Vec<u8> {
    whole.extend_from_slice(content);
    let size = (whole.len() as u32).to_be_bytes();
    if let Some(field) = whole.first_chunk_mut() {
        *field = size;
    }
    whole
}

pub(super) fn write_full_box(out: &mut Vec<u8>, kind: FourCc, version: u8, fill: impl FnOnce(&mut Vec<u8>)) {
    write_box(out, kind, |out| {
        out.extend_from_slice(&[version, 0, 0, 0]);
        fill(out);
    });
}

pub(super) fn put(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_be_bytes());
}

pub(super) fn copy_box(out: &mut Vec<u8>, source: &Mp4Box<'_>) {
    write_box(out, source.kind, |out| out.extend_from_slice(source.payload));
}

/// The content of a header box of version 0 as version 1, whose two dates and duration have 64 bits.
fn with_wide_times(payload: &[u8], duration_at: usize, duration: u64) -> Option<Vec<u8>> {
    const WIDE_VERSION: u8 = 1;
    let (flags, rest) = payload.get(1..)?.split_first_chunk::<3>()?;
    let (created, rest) = rest.split_first_chunk::<4>()?;
    let (modified, _) = rest.split_first_chunk::<4>()?;
    let mut wide = vec![WIDE_VERSION];
    wide.extend_from_slice(flags);
    for date in [created, modified] {
        wide.extend_from_slice(&u64::from(u32::from_be_bytes(*date)).to_be_bytes());
    }
    wide.extend_from_slice(payload.get(12..duration_at)?);
    wide.extend_from_slice(&duration.to_be_bytes());
    wide.extend_from_slice(payload.get(duration_at + 4..)?);
    Some(wide)
}

/// Copies a header box and replaces its duration, which lies at a place that depends on the version.
fn copy_with_duration(out: &mut Vec<u8>, source: &Mp4Box<'_>, at: [usize; 2], duration: u64) {
    let mut payload = source.payload.to_vec();
    let [short, long] = at;
    if payload.first() == Some(&0) {
        if let Ok(duration) = u32::try_from(duration) {
            if let Some(field) = payload.get_mut(short..short + 4) {
                field.copy_from_slice(&duration.to_be_bytes());
            }
        } else if let Some(wide) = with_wide_times(&payload, short, duration) {
            payload = wide;
        }
    } else if let Some(field) = payload.get_mut(long..long + 8) {
        field.copy_from_slice(&duration.to_be_bytes());
    }
    write_box(out, source.kind, |out| out.extend_from_slice(&payload));
}

/// Joins equal neighbours into records of a count and a value.
fn write_runs(out: &mut Vec<u8>, values: impl Iterator<Item = (u32, u32)>) {
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for (count, value) in values {
        match runs.last_mut() {
            Some((known, last)) if *last == value => *known += count,
            _ => runs.push((count, value)),
        }
    }
    put(out, runs.len() as u32);
    for (count, value) in runs {
        put(out, count);
        put(out, value);
    }
}

impl NewTrack<'_> {
    const fn rescale(ticks: u64, from: u32, to: u32) -> u64 {
        let from = if from == 0 { 1 } else { from };
        (ticks as u128 * to as u128 / from as u128) as u64
    }

    /// Table entries of one packet: more than one for uncompressed sound, which is read by whole chunks.
    fn entries(&self, sample: &Placed) -> u32 {
        self.packing
            .map_or(1, |packing| packing.packets(sample.size) * packing.samples_per_packet)
    }

    fn duration(&self) -> u64 {
        let (Some(first), Some(last)) = (self.samples.first(), self.samples.last()) else {
            return 0;
        };
        let step = self
            .samples
            .iter()
            .rev()
            .nth(1)
            .map_or(1, |before| last.dts.saturating_sub(before.dts).max(1));
        let end = self
            .end
            .filter(|&end| end > last.dts)
            .unwrap_or(last.dts.saturating_add(step));
        u64::try_from(end.saturating_sub(first.dts)).unwrap_or(0)
    }

    /// When the last picture disappears or the presentation stops, counted from the decoding time of the first one.
    fn shown_until(&self) -> i64 {
        let end = self.last_end();
        self.limit
            .map_or(end, |limit| end.min(limit.saturating_sub(self.start())))
    }

    /// When the last picture is over, counted in the same way.
    fn last_end(&self) -> i64 {
        let first = self.samples.first().map_or(0, |sample| sample.dts);
        let delays = self.samples.iter().map(|sample| i64::from(sample.composition));
        let last = self.samples.iter().map(|sample| sample.dts).zip(delays);
        let last = last
            .map(|(dts, delay)| dts.saturating_add(delay))
            .max()
            .unwrap_or(first);
        let step = self.samples.last().map_or(0, |sample| {
            first
                .saturating_add_unsigned(self.duration())
                .saturating_sub(sample.dts)
        });
        last.saturating_add(step).saturating_sub(first)
    }

    /// Length in the presentation, with a late start.
    fn movie_duration(&self, movie_scale: u32) -> u64 {
        let shown = self.start().saturating_add(self.shown_until());
        Self::rescale(u64::try_from(shown).unwrap_or(0), self.media_scale, movie_scale)
    }

    /// When the first sample is decoded, in the presentation.
    fn start(&self) -> i64 {
        let first = self.samples.first().map_or(0, |sample| sample.dts);
        first.saturating_add(self.shift)
    }

    fn write(&self, out: &mut Vec<u8>, movie_scale: u32, base: u64, large: bool) {
        write_box(out, kind::TRAK, |out| {
            for child in self.trak.children().flatten() {
                match child.kind {
                    kind::TKHD => {
                        let start = out.len();
                        copy_with_duration(out, &child, [20, 28], self.movie_duration(movie_scale));
                        self.change_screen(out, start);
                        self.write_edits(out, movie_scale);
                    }
                    kind::EDTS => {}
                    kind::MDIA => write_box(out, kind::MDIA, |out| self.write_media(out, &child, base, large)),
                    _ => copy_box(out, &child),
                }
            }
        });
    }

    /// Puts the size of a new video into the copy of `tkhd` that begins at `start`, which has it at its end.
    fn change_screen(&self, out: &mut [u8], start: usize) {
        const FRACTION_BITS: u32 = 16;
        const SIZE_FIELDS: usize = 8;
        let Some(described) = &self.described else { return };
        let (width, height) = described.screen;
        let field = out
            .get_mut(start..)
            .and_then(|copy| copy.last_chunk_mut::<SIZE_FIELDS>());
        if let Some(field) = field {
            let size = u64::from(width << FRACTION_BITS) << 32 | u64::from(height << FRACTION_BITS);
            *field = size.to_be_bytes();
        }
    }

    fn write_description(&self, out: &mut Vec<u8>, stbl: &Mp4Box<'_>) {
        if let Some(described) = &self.described {
            write_full_box(out, kind::STSD, 0, |out| {
                put(out, 1);
                out.extend_from_slice(&described.entry);
            });
            return;
        }
        if let Some(stsd) = stbl.child(kind::STSD) {
            copy_box(out, &stsd);
        }
    }

    fn write_edits(&self, out: &mut Vec<u8>, movie_scale: u32) {
        let start = self.start();
        let first = self
            .samples
            .iter()
            .map(|sample| sample.dts.saturating_add(i64::from(sample.composition)));
        // when the first picture is shown, in the presentation and counted from the decoding time of the first one
        let shown = first.min().map_or(start, |shown| shown.saturating_add(self.shift));
        if start == 0 && self.shown_until() == self.last_end() {
            return;
        }
        let delay = u64::try_from(shown).unwrap_or(0);
        let mut edits = Vec::new();
        if delay > 0 {
            edits.push((Self::rescale(delay, self.media_scale, movie_scale), EMPTY_EDIT));
        }
        let skipped = shown.max(0).saturating_sub(start);
        let length = u64::try_from(self.shown_until().saturating_sub(skipped)).unwrap_or(0);
        edits.push((Self::rescale(length, self.media_scale, movie_scale), skipped));
        write_box(out, kind::EDTS, |out| {
            write_full_box(out, kind::ELST, 1, |out| {
                put(out, edits.len() as u32);
                for (duration, media_time) in edits {
                    out.extend_from_slice(&duration.to_be_bytes());
                    out.extend_from_slice(&media_time.to_be_bytes());
                    put(out, 1 << 16);
                }
            });
        });
    }

    fn write_media(&self, out: &mut Vec<u8>, mdia: &Mp4Box<'_>, base: u64, large: bool) {
        for child in mdia.children().flatten() {
            match child.kind {
                kind::MDHD => copy_with_duration(out, &child, [16, 24], self.duration()),
                kind::MINF => write_box(out, kind::MINF, |out| {
                    for part in child.children().flatten() {
                        if part.kind == kind::STBL {
                            write_box(out, kind::STBL, |out| {
                                self.write_description(out, &part);
                                self.write_tables(out, base, large);
                            });
                        } else {
                            copy_box(out, &part);
                        }
                    }
                }),
                _ => copy_box(out, &child),
            }
        }
    }

    fn write_tables(&self, out: &mut Vec<u8>, base: u64, large: bool) {
        let samples = &self.samples;
        write_full_box(out, kind::STTS, 0, |out| {
            let end = samples
                .first()
                .map_or(0, |first| first.dts.saturating_add_unsigned(self.duration()));
            let next = samples.iter().skip(1).map(|sample| sample.dts).chain([end]);
            write_runs(
                out,
                samples.iter().zip(next).map(|(sample, next)| {
                    let entries = self.entries(sample).max(1);
                    let ticks = u32::try_from(next.saturating_sub(sample.dts)).unwrap_or(0);
                    (entries, ticks / entries)
                }),
            );
        });
        if samples.iter().any(|sample| sample.composition != 0) {
            let version = u8::from(samples.iter().any(|sample| sample.composition < 0));
            write_full_box(out, kind::CTTS, version, |out| {
                write_runs(
                    out,
                    samples.iter().map(|sample| (1, sample.composition.cast_unsigned())),
                );
            });
        }
        if samples.iter().any(|sample| !sample.key) {
            write_full_box(out, kind::STSS, 0, |out| {
                let keys = samples.iter().zip(1_u32..).filter(|(sample, _)| sample.key);
                let keys: Vec<_> = keys.map(|(_, number)| number).collect();
                put(out, keys.len() as u32);
                for number in keys {
                    put(out, number);
                }
            });
        }
        self.write_chunks(out, base, large);
        write_full_box(out, kind::STSZ, 0, |out| {
            if let Some(packing) = self.packing {
                let is_plain = packing.is_plain();
                put(out, if is_plain { packing.bytes_per_packet } else { 1 });
                put(out, samples.iter().map(|sample| self.entries(sample)).sum());
            } else {
                put(out, 0);
                put(out, samples.len() as u32);
                for sample in samples {
                    put(out, sample.size);
                }
            }
        });
    }

    fn write_chunks(&self, out: &mut Vec<u8>, base: u64, large: bool) {
        // position, entries and description of each chunk
        let mut chunks: Vec<(u64, u32, u32)> = Vec::new();
        for sample in &self.samples {
            let entries = self.entries(sample);
            match chunks.last_mut() {
                Some((_, count, description)) if !sample.starts_chunk && *description == sample.description => {
                    *count += entries;
                }
                _ => chunks.push((sample.position, entries, sample.description)),
            }
        }
        write_full_box(out, kind::STSC, 0, |out| {
            let mut runs: Vec<(u32, u32, u32)> = Vec::new();
            for (number, &(_, count, description)) in (1..).zip(&chunks) {
                if runs.last().is_none_or(|run| (run.1, run.2) != (count, description)) {
                    runs.push((number, count, description));
                }
            }
            put(out, runs.len() as u32);
            for (first, count, description) in runs {
                put(out, first);
                put(out, count);
                put(out, description);
            }
        });
        write_full_box(out, if large { kind::CO64 } else { kind::STCO }, 0, |out| {
            put(out, chunks.len() as u32);
            for (position, ..) in chunks {
                let offset = base + position;
                if large {
                    out.extend_from_slice(&offset.to_be_bytes());
                } else {
                    put(out, offset as u32);
                }
            }
        });
    }
}

/// Puts a file together: `media` is the content of `mdat`, `others` are more boxes of `moov`.
pub(super) fn assemble<'a>(
    input: &'a [u8],
    ftyp: Option<Mp4Box<'_>>,
    mvhd: &Mp4Box<'_>,
    movie_scale: u32,
    tracks: &[NewTrack<'_>],
    others: &[u8],
    media: Output<'a>,
) -> Output<'a> {
    let mut head = Vec::new();
    write_box(&mut head, FTYP, |out| {
        out.extend_from_slice(ftyp.map_or(DEFAULT_FTYP, |ftyp| ftyp.payload));
    });
    let duration = tracks.iter().map(|track| track.movie_duration(movie_scale)).max();
    let movie = |base: u64, large: bool| {
        let mut out = Vec::new();
        write_box(&mut out, kind::MOOV, |out| {
            copy_with_duration(out, mvhd, [16, 24], duration.unwrap_or(0));
            for track in tracks.iter().filter(|track| !track.samples.is_empty()) {
                track.write(out, movie_scale, base, large);
            }
            out.extend_from_slice(others);
        });
        out
    };
    // The size of the movie box does not depend on the offsets in it, only on their width.
    let head_size = head.len() as u64 + LARGE_HEADER;
    let small_size = head_size + movie(0, false).len() as u64;
    let is_large = small_size + media.len() > u64::from(u32::MAX);
    let base = head_size + movie(0, is_large).len() as u64;
    head.extend(movie(base, is_large));
    put(&mut head, 1);
    head.extend_from_slice(&kind::MDAT);
    head.extend_from_slice(&(media.len() + LARGE_HEADER).to_be_bytes());
    let mut output = Output::new(input);
    output.push(&head);
    output.append(media);
    output
}

/// Collects media data and tells where each packet goes.
pub(super) struct MediaData<'a> {
    pub(super) output: Output<'a>,
    /// Track of the last packet and how many samples its chunk has.
    last: Option<(usize, u32)>,
}

impl<'a> MediaData<'a> {
    pub(super) const fn new(input: &'a [u8]) -> Self {
        Self {
            output: Output::new(input),
            last: None,
        }
    }

    /// Returns the position of a packet that is added next, and whether it starts a chunk.
    pub(super) fn place(&mut self, track: usize) -> (u64, bool) {
        let count = match self.last {
            Some((last, count)) if last == track && count < MAX_CHUNK_SAMPLES => count + 1,
            _ => 1,
        };
        self.last = Some((track, count));
        (self.output.len(), count == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TIME_SCALE: u32 = 1_000_000_000;
    const LANGUAGE: [u8; 4] = [0x55, 0xC4, 0, 0];

    #[test]
    fn a_long_duration_makes_the_header_wide() {
        let mut payload = Vec::new();
        for value in [0, 1, 2, TIME_SCALE, 0] {
            put(&mut payload, value);
        }
        payload.extend_from_slice(&LANGUAGE);
        let header = Mp4Box {
            kind: kind::MDHD,
            offset: 0,
            payload_offset: 0,
            payload: &payload,
            overruns: false,
        };
        let duration = 12 * u64::from(TIME_SCALE);
        let mut out = Vec::new();
        copy_with_duration(&mut out, &header, [16, 24], duration);
        let mut wide = vec![0, 0, 0, 44];
        wide.extend_from_slice(b"mdhd");
        wide.extend_from_slice(&[1, 0, 0, 0]);
        wide.extend_from_slice(&1_u64.to_be_bytes());
        wide.extend_from_slice(&2_u64.to_be_bytes());
        put(&mut wide, TIME_SCALE);
        wide.extend_from_slice(&duration.to_be_bytes());
        wide.extend_from_slice(&LANGUAGE);
        assert_eq!(out, wide);
        out.clear();
        copy_with_duration(&mut out, &header, [16, 24], 7);
        assert_eq!(out[8..12], [0; 4]);
        assert_eq!(out[24..28], 7_u32.to_be_bytes());
    }
}
