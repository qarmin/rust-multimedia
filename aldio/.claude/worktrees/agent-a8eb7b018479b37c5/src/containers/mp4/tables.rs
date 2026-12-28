//! Where the samples of a track are and when they are played.

use crate::{bytes::ByteReader, control::Cancel, error::Result};

/// Sizes of samples in bytes.
#[derive(Debug, Clone)]
pub(super) enum Sizes {
    Fixed(u32),
    Each(Vec<u32>),
}

/// Samples that follow each other in the file.
#[derive(Debug, Clone, Copy)]
struct Chunk {
    offset: u64,
    first: u64,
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
            self.add_run(first, duration);
            self.end = self
                .end
                .saturating_add_unsigned(count.saturating_mul(u64::from(duration)));
            first += count;
        }
        Ok(())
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
            entries.push((first_chunk, u64::from(groups.u32()?)));
            groups.u32()?;
        }
        let mut entries = entries.into_iter().peekable();
        let mut samples = 0;
        let mut first = 0;
        for (index, &offset) in (0..).zip(offsets) {
            cancel.check_step(index as usize)?;
            while let Some((_, count)) = entries.next_if(|&(first_chunk, _)| first_chunk <= index) {
                samples = count;
            }
            if first >= self.samples {
                break;
            }
            if samples > 0 {
                self.chunks.push(Chunk { offset, first });
            }
            first += samples;
        }
        // Samples without a chunk cannot be found.
        self.samples = self.samples.min(first);
        Ok(())
    }

    /// Makes one sample of every block of a codec, when the table counts the samples inside of the blocks.
    pub(super) fn group(&mut self, block_bytes: u32, block_samples: u32) {
        if !matches!(self.sizes, Sizes::Fixed(size) if size < block_bytes) || block_samples == 0 {
            return;
        }
        #[cfg(feature = "repair")]
        if let Sizes::Fixed(size) = self.sizes {
            self.inner = Some((size, block_samples));
        }
        let mut blocks = 0;
        let ends: Vec<_> = self
            .chunks
            .iter()
            .skip(1)
            .map(|chunk| chunk.first)
            .chain([self.samples])
            .collect();
        for (chunk, end) in self.chunks.iter_mut().zip(ends) {
            let samples = end.saturating_sub(chunk.first);
            chunk.first = blocks;
            blocks += samples.div_ceil(u64::from(block_samples));
        }
        self.samples = blocks;
        self.sizes = Sizes::Fixed(block_bytes);
        // The first duration counts for all: blocks have the same length.
        self.runs.truncate(1);
        if let Some(run) = self.runs.first_mut() {
            run.duration = run.duration.saturating_mul(block_samples);
        }
    }

    /// Adds samples of a fragment that lie one behind the other.
    pub(super) fn add_fragment(
        &mut self,
        offset: u64,
        samples: impl Iterator<Item = (u32, u32)>,
        cancel: &Cancel,
    ) -> Result<u64> {
        self.chunks.push(Chunk {
            offset,
            first: self.samples,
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
        if let Sizes::Fixed(size) = self.sizes {
            let count = if self.chunks.is_empty() {
                0
            } else {
                self.samples as usize
            };
            self.sizes = Sizes::Each(vec![size; count.min(1 << 20)]);
            self.samples = count.min(1 << 20) as u64;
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
        matches!(self.sizes, Sizes::Fixed(_))
    }

    pub(crate) const fn end(&self) -> i64 {
        self.end
    }

    fn bytes_of(&self, sample: u64) -> u64 {
        match &self.sizes {
            Sizes::Fixed(size) => u64::from(*size),
            Sizes::Each(sizes) => sizes.get(sample as usize).copied().map_or(0, u64::from),
        }
    }

    /// Bytes of all samples.
    pub(super) fn bytes(&self) -> u64 {
        match &self.sizes {
            Sizes::Fixed(size) => u64::from(*size).saturating_mul(self.samples),
            Sizes::Each(sizes) => sizes.iter().map(|&size| u64::from(size)).sum(),
        }
    }

    /// Behind the last byte of the sample that lies furthest in the file.
    pub(crate) fn reach(&self) -> u64 {
        let ends = self
            .chunks
            .iter()
            .skip(1)
            .map(|chunk| chunk.first)
            .chain([self.samples]);
        let ends = self.chunks.iter().zip(ends).map(|(chunk, end)| {
            let bytes = match &self.sizes {
                Sizes::Fixed(size) => end.saturating_sub(chunk.first).saturating_mul(u64::from(*size)),
                Sizes::Each(sizes) => {
                    let sizes = sizes.get(chunk.first as usize..end as usize).unwrap_or_default();
                    sizes.iter().map(|&size| u64::from(size)).sum()
                }
            };
            chunk.offset.saturating_add(bytes)
        });
        ends.max().unwrap_or(0)
    }

    /// The first byte when all samples lie one behind the other in their order.
    #[cfg(feature = "repair")]
    pub(crate) fn only_start(&self) -> Option<u64> {
        let first = self.chunks.first()?.offset;
        let is_next = |&[before, chunk]: &[Chunk; 2]| {
            let bytes = (before.first..chunk.first).map(|sample| self.bytes_of(sample));
            let bytes = match &self.sizes {
                Sizes::Fixed(size) => (chunk.first - before.first).saturating_mul(u64::from(*size)),
                Sizes::Each(_) => bytes.sum(),
            };
            before.offset.saturating_add(bytes) == chunk.offset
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
            let before = match &self.sizes {
                Sizes::Fixed(size) => (sample - chunk.first).saturating_mul(u64::from(*size)),
                Sizes::Each(_) => (chunk.first..sample.min(self.samples))
                    .map(|sample| self.bytes_of(sample))
                    .sum(),
            };
            chunk.offset.saturating_add(before)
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
            run.first.saturating_add(samples).min(next - 1)
        });
        sample.min(self.samples.saturating_sub(1))
    }

    /// Takes up to `most` samples that lie together, `None` at the end.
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
        let piece = Piece {
            offset: cursor.offset,
            bytes: count.saturating_mul(self.bytes_of(cursor.sample)),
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
