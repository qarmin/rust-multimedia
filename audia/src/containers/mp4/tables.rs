//! Where the samples of a track are and when they are played.

mod descriptions;
#[cfg(feature = "mp3")]
mod frames;
mod quirks;
mod steady;

use alloc::{vec, vec::Vec};

pub(crate) use self::descriptions::Units;
use crate::{bytes::ByteReader, control::Cancel, error::Result};

/// Sizes of samples in bytes.
#[derive(Debug, Clone)]
pub(super) enum Sizes {
    Fixed(u32),
    /// The same for all samples of a description.
    PerDescription(Vec<u32>),
    Each(Vec<u32>),
}

/// Samples that follow each other in the file.
#[derive(Debug, Clone, Copy)]
struct Chunk {
    offset: u64,
    first: u64,
    /// Place in the list of different descriptions.
    description: u16,
}

/// The part of a sample that lies in a later chunk than its start.
#[cfg_attr(not(feature = "mp3"), expect(dead_code, reason = "only frames of MP3 are split"))]
#[derive(Debug, Clone, Copy)]
pub(super) struct Rest {
    sample: u64,
    pub(super) offset: u64,
    pub(super) bytes: usize,
}

/// Samples of the same duration.
#[derive(Debug, Clone, Copy)]
struct Run {
    first: u64,
    time: i64,
    duration: u32,
}

#[derive(Debug, Clone)]
pub(crate) struct SampleTable {
    sizes: Sizes,
    chunks: Vec<Chunk>,
    runs: Vec<Run>,
    samples: u64,
    /// Behind the last sample.
    end: i64,
    /// Some samples come earlier than the ones before them, so the times of single samples tell nothing.
    goes_back: bool,
    rests: Vec<Rest>,
    /// For every entry of `stsd` its place in the list of different descriptions, `None` when it cannot be read.
    descriptions: Vec<Option<u16>>,
    /// What the file says when it counts the samples inside of blocks: the size of one, and how many a block has.
    #[cfg(feature = "repair")]
    pub(crate) inner: Option<(u32, u32)>,
}

impl Default for SampleTable {
    fn default() -> Self {
        Self {
            sizes: Sizes::Each(Vec::new()),
            chunks: Vec::new(),
            runs: Vec::new(),
            samples: 0,
            end: 0,
            goes_back: false,
            rests: Vec::new(),
            descriptions: Vec::new(),
            #[cfg(feature = "repair")]
            inner: None,
        }
    }
}

/// The next sample.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Cursor {
    pub(crate) sample: u64,
    chunk: usize,
    run: usize,
    pub(crate) offset: u64,
}

/// Samples in one piece.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Piece {
    pub(crate) offset: u64,
    pub(crate) bytes: u64,
    pub(crate) time: i64,
    pub(crate) duration: u64,
}

/// Entries that are really there, whatever their number says.
fn count_of(reader: &mut ByteReader<'_>, entry_bytes: usize) -> Result<usize> {
    let count = reader.u32()? as usize;
    Ok(count.min(reader.left() / entry_bytes))
}

impl SampleTable {
    /// Reads `stsz` or `stz2`.
    pub(super) fn read_sizes(&mut self, reader: &mut ByteReader<'_>, is_compact: bool, cancel: &Cancel) -> Result<()> {
        reader.u32()?;
        let first = reader.u32()?;
        if !is_compact && first > 0 {
            self.sizes = Sizes::Fixed(first);
            self.samples = u64::from(reader.u32()?);
            return Ok(());
        }
        let sizes: Vec<u32> = if is_compact {
            let bits = first & 0xff;
            let count = reader.u32()? as usize;
            let bytes = reader.bytes(count.saturating_mul(bits as usize).div_ceil(8).min(reader.left()))?;
            match bits {
                4 => bytes
                    .iter()
                    .flat_map(|byte| [byte >> 4, byte & 15])
                    .take(count)
                    .map(u32::from)
                    .collect(),
                8 => bytes.iter().copied().map(u32::from).collect(),
                _ => bytes
                    .as_chunks()
                    .0
                    .iter()
                    .map(|&pair| u32::from(u16::from_be_bytes(pair)))
                    .collect(),
            }
        } else {
            let count = count_of(reader, size_of::<u32>())?;
            let size = |index| cancel.check_step(index).and_then(|()| reader.u32());
            (0..count).map(size).collect::<Result<_>>()?
        };
        self.samples = sizes.len() as u64;
        self.sizes = Sizes::Each(sizes);
        Ok(())
    }

    /// Sets the size of all samples, for sound whose samples the table does not describe well.
    pub(super) fn set_size(&mut self, bytes: u32) {
        self.sizes = Sizes::Fixed(bytes);
    }

    /// Reads `stts`.
    pub(super) fn read_times(&mut self, reader: &mut ByteReader<'_>, cancel: &Cancel) -> Result<()> {
        reader.u32()?;
        let mut first = 0;
        for index in 0..count_of(reader, 8)? {
            cancel.check_step(index)?;
            let count = u64::from(reader.u32()?);
            let duration = reader.u32()?;
            if count == 0 {
                continue;
            }
            // Some programs write negative steps, although the standard has none.
            let step = duration.cast_signed();
            if step < 0 {
                self.goes_back = true;
                self.end = self
                    .end
                    .saturating_sub_unsigned(count.saturating_mul(step.unsigned_abs().into()));
                first += count;
                continue;
            }
            self.add_run(first, duration);
            self.end = self
                .end
                .saturating_add_unsigned(count.saturating_mul(u64::from(duration)));
            first += count;
        }
        Ok(())
    }

    /// When times go back, all samples get the same length, `duration` or what the table tells on average.
    pub(super) fn even_out(&mut self, duration: Option<u32>) {
        if !self.goes_back {
            return;
        }
        let average = || {
            let samples = i64::try_from(self.samples.max(1)).unwrap_or(i64::MAX);
            u32::try_from(self.end / samples).unwrap_or(0)
        };
        let duration = duration.unwrap_or_else(average);
        self.runs = vec![Run {
            first: 0,
            time: 0,
            duration,
        }];
        self.end = i64::try_from(self.samples.saturating_mul(duration.into())).unwrap_or(i64::MAX);
    }

    fn add_run(&mut self, first: u64, duration: u32) {
        let is_same = self.runs.last().is_some_and(|last| {
            let samples = first.saturating_sub(last.first);
            let end = last
                .time
                .saturating_add_unsigned(samples.saturating_mul(u64::from(last.duration)));
            last.duration == duration && end == self.end
        });
        if !is_same {
            self.runs.push(Run {
                first,
                time: self.end,
                duration,
            });
        }
    }

    /// Reads `stsc` with the offsets of the chunks from `stco` or `co64`.
    pub(super) fn read_chunks(&mut self, groups: &mut ByteReader<'_>, offsets: &[u64], cancel: &Cancel) -> Result<()> {
        groups.u32()?;
        let count = count_of(groups, 12)?;
        let mut entries = Vec::with_capacity(count);
        for index in 0..count {
            cancel.check_step(index)?;
            let first_chunk = u64::from(groups.u32()?.saturating_sub(1));
            entries.push((first_chunk, u64::from(groups.u32()?), groups.u32()?));
        }
        let mut entries = entries.into_iter().peekable();
        let mut samples = 0;
        let mut first = 0;
        let mut description = 0;
        for (index, &offset) in (0..).zip(offsets) {
            cancel.check_step(index as usize)?;
            let mut number = None;
            while let Some((_, count, entry)) = entries.next_if(|&(first_chunk, ..)| first_chunk <= index) {
                samples = count;
                number = Some(entry);
            }
            if let Some(number) = number {
                description = self.description_of(number)?;
            }
            if first >= self.samples {
                break;
            }
            if samples > 0 {
                self.chunks.push(Chunk {
                    offset,
                    first,
                    description,
                });
            }
            first += samples;
        }
        // Samples without a chunk cannot be found.
        self.samples = self.samples.min(first);
        Ok(())
    }

    /// Adds samples of a fragment that lie one behind the other.
    pub(super) fn add_fragment(
        &mut self,
        (offset, description): (u64, u16),
        samples: impl Iterator<Item = (u32, u32)>,
        cancel: &Cancel,
    ) -> Result<u64> {
        self.chunks.push(Chunk {
            offset,
            first: self.samples,
            description,
        });
        let mut end = offset;
        for (index, (duration, bytes)) in samples.enumerate() {
            cancel.check_step(index)?;
            if let Sizes::Each(sizes) = &mut self.sizes {
                sizes.push(bytes);
            }
            self.add_run(self.samples, duration);
            self.end = self.end.saturating_add(i64::from(duration));
            self.samples += 1;
            end = end.saturating_add(u64::from(bytes));
        }
        Ok(end)
    }

    /// Prepares the table for fragments, which tell the size of every sample.
    pub(super) fn list_sizes(&mut self) {
        const MOST: usize = 1 << 20;
        if matches!(self.sizes, Sizes::PerDescription(_)) {
            let sizes = self.spans().flat_map(|(chunk, end)| {
                let bytes = self.size_in(chunk).unwrap_or(0);
                core::iter::repeat_n(bytes, end.saturating_sub(chunk.first) as usize)
            });
            let sizes: Vec<_> = sizes.take(MOST).collect();
            self.samples = sizes.len() as u64;
            self.sizes = Sizes::Each(sizes);
        }
        if let Sizes::Fixed(size) = self.sizes {
            let count = if self.chunks.is_empty() {
                0
            } else {
                self.samples as usize
            };
            self.sizes = Sizes::Each(vec![size; count.min(MOST)]);
            self.samples = count.min(MOST) as u64;
        }
        self.agree_on_samples();
    }

    /// Tables may tell sizes and times of more samples than can be found, or times of fewer, which would mix with those of the fragments.
    fn agree_on_samples(&mut self) {
        if let Sizes::Each(sizes) = &mut self.sizes {
            sizes.truncate(usize::try_from(self.samples).unwrap_or(usize::MAX));
        }
        let found = self.runs.partition_point(|run| run.first < self.samples);
        let first_missing = self.runs.get(found).map(|run| run.time);
        self.runs.truncate(found);
        if self.runs.is_empty() && self.samples > 0 {
            self.runs.push(Run {
                first: 0,
                time: 0,
                duration: 0,
            });
        }
        let end = self.runs.last().map(|run| {
            let samples = self.samples - run.first;
            run.time
                .saturating_add_unsigned(samples.saturating_mul(run.duration.into()))
        });
        if let Some(end) = end.or(first_missing) {
            self.end = end;
        }
    }

    /// Continues at a later time, as fragments tell.
    pub(super) fn go_to_time(&mut self, time: i64) {
        self.end = self.end.max(time);
    }

    pub(crate) const fn samples(&self) -> u64 {
        self.samples
    }

    pub(super) const fn has_one_size(&self) -> bool {
        !matches!(self.sizes, Sizes::Each(_))
    }

    /// Whether parts of a sample lie in several places.
    #[cfg(feature = "repair")]
    pub(crate) const fn has_split_samples(&self) -> bool {
        !self.rests.is_empty()
    }

    /// What belongs to a sample besides the bytes at its place.
    pub(super) fn rests_of(&self, sample: u64) -> &[Rest] {
        let start = self.rests.partition_point(|rest| rest.sample < sample);
        let end = self.rests.partition_point(|rest| rest.sample <= sample);
        self.rests.get(start..end).unwrap_or_default()
    }

    /// When the first sample begins, which is later than zero only in recordings of streams.
    pub(crate) fn start(&self) -> i64 {
        self.runs.first().map_or(0, |run| run.time.max(0))
    }

    pub(crate) const fn end(&self) -> i64 {
        self.end
    }

    /// The chunks, each with the first sample behind it.
    fn spans(&self) -> impl Iterator<Item = (&Chunk, u64)> {
        let ends = self.chunks.iter().skip(1).map(|chunk| chunk.first);
        self.chunks.iter().zip(ends.chain([self.samples]))
    }

    /// The size of all samples in a chunk, `None` when they differ.
    fn size_in(&self, chunk: &Chunk) -> Option<u32> {
        match &self.sizes {
            Sizes::Fixed(size) => Some(*size),
            Sizes::PerDescription(sizes) => Some(sizes.get(usize::from(chunk.description)).copied().unwrap_or(0)),
            Sizes::Each(_) => None,
        }
    }

    /// Bytes from the start of a chunk to a sample in it, or to its end.
    fn bytes_up_to(&self, chunk: &Chunk, end: u64) -> u64 {
        match (&self.sizes, self.size_in(chunk)) {
            (Sizes::Each(sizes), _) => {
                let sizes = sizes.get(chunk.first as usize..end.max(chunk.first) as usize);
                sizes.unwrap_or_default().iter().map(|&size| u64::from(size)).sum()
            }
            (_, size) => end.saturating_sub(chunk.first).saturating_mul(size.unwrap_or(0).into()),
        }
    }

    /// Bytes of all samples.
    pub(super) fn bytes(&self) -> u64 {
        match &self.sizes {
            Sizes::Fixed(size) => u64::from(*size).saturating_mul(self.samples),
            Sizes::PerDescription(_) => self
                .spans()
                .map(|(chunk, end)| self.bytes_up_to(chunk, end))
                .fold(0, u64::saturating_add),
            Sizes::Each(sizes) => {
                let rests: u64 = self.rests.iter().map(|rest| rest.bytes as u64).sum();
                sizes.iter().map(|&size| u64::from(size)).sum::<u64>() + rests
            }
        }
    }

    /// Behind the last byte of the sample that lies furthest in the file.
    pub(crate) fn reach(&self) -> u64 {
        let ends = self
            .spans()
            .map(|(chunk, end)| chunk.offset.saturating_add(self.bytes_up_to(chunk, end)));
        ends.max().unwrap_or(0)
    }

    /// The first byte when all samples lie one behind the other in their order.
    #[cfg(feature = "repair")]
    pub(crate) fn only_start(&self) -> Option<u64> {
        let first = self.chunks.first()?.offset;
        let is_next = |&[before, chunk]: &[Chunk; 2]| {
            before.offset.saturating_add(self.bytes_up_to(&before, chunk.first)) == chunk.offset
        };
        self.chunks.array_windows().all(is_next).then_some(first)
    }

    pub(crate) fn at(&self, sample: u64) -> Cursor {
        let chunk = self
            .chunks
            .partition_point(|chunk| chunk.first <= sample)
            .saturating_sub(1);
        let run = self.runs.partition_point(|run| run.first <= sample).saturating_sub(1);
        let offset = self.chunks.get(chunk).map_or(0, |chunk| {
            let end = sample.min(self.samples);
            chunk.offset.saturating_add(self.bytes_up_to(chunk, end))
        });
        Cursor {
            sample,
            chunk,
            run,
            offset,
        }
    }

    /// The last sample that starts at or before a time.
    pub(super) fn sample_at(&self, time: i64) -> u64 {
        let index = self.runs.partition_point(|run| run.time <= time).saturating_sub(1);
        let sample = self.runs.get(index).map_or(0, |run| {
            let ticks = u64::try_from(time.saturating_sub(run.time)).unwrap_or(0);
            let next = self.runs.get(index + 1).map_or(u64::MAX, |next| next.first);
            let samples = ticks.checked_div(u64::from(run.duration)).unwrap_or(0);
            run.first.saturating_add(samples).min(next.saturating_sub(1))
        });
        sample.min(self.samples.saturating_sub(1))
    }

    /// Takes up to `most` samples that lie together, `None` at the end.
    /// Leaves out the rest of a chunk that leads behind `size`, `false` when all others do too.
    pub(super) fn go_to_next_chunk(&self, cursor: &mut Cursor, size: u64) -> bool {
        let is_at_start = |chunk: &Chunk| chunk.first == cursor.sample;
        let is_next = self.chunks.get(cursor.chunk).is_some_and(is_at_start);
        let later = self.chunks.get(cursor.chunk + usize::from(!is_next)..);
        let later = later.unwrap_or_default();
        let next = later.iter().find(|chunk| chunk.offset < size);
        cursor.sample = next.map_or(self.samples, |chunk| chunk.first);
        if let Some(chunk) = next {
            *cursor = self.at(chunk.first);
        }
        next.is_some()
    }

    pub(crate) fn next(&self, cursor: &mut Cursor, most: u64) -> Option<Piece> {
        if cursor.sample >= self.samples {
            return None;
        }
        let run = self.runs.get(cursor.run).copied().unwrap_or(Run {
            first: 0,
            time: 0,
            duration: 0,
        });
        let chunk_end = self
            .chunks
            .get(cursor.chunk + 1)
            .map_or(self.samples, |next| next.first);
        let run_end = self.runs.get(cursor.run + 1).map_or(u64::MAX, |next| next.first);
        let count = most
            .min(chunk_end.min(run_end).saturating_sub(cursor.sample))
            .min(self.samples - cursor.sample)
            .max(1);
        let duration = u64::from(run.duration);
        let size = match &self.sizes {
            Sizes::Each(sizes) => sizes.get(cursor.sample as usize).copied(),
            Sizes::Fixed(size) => Some(*size),
            Sizes::PerDescription(_) => self.chunks.get(cursor.chunk).and_then(|chunk| self.size_in(chunk)),
        };
        let piece = Piece {
            offset: cursor.offset,
            bytes: count.saturating_mul(size.unwrap_or(0).into()),
            time: run
                .time
                .saturating_add_unsigned((cursor.sample - run.first).saturating_mul(duration)),
            duration: count.saturating_mul(duration),
        };
        cursor.sample += count;
        cursor.offset = cursor.offset.saturating_add(piece.bytes);
        if cursor.sample >= run_end {
            cursor.run += 1;
        }
        if cursor.sample >= chunk_end {
            cursor.chunk += 1;
            cursor.offset = self
                .chunks
                .get(cursor.chunk)
                .map_or(cursor.offset, |chunk| chunk.offset);
        }
        Some(piece)
    }
}
