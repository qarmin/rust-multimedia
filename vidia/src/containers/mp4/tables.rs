//! Sample tables of `stbl`, read lazily from the file: a table is never copied, so its claimed size costs nothing.

use super::{
    FIRST_DESCRIPTION, Sample,
    runs::{Runs, is_damaged_list},
};
#[cfg(feature = "rewrite")]
use crate::containers::rewrite::Grain;
use crate::{
    error::{Error, Result},
    reader::ByteReader,
};

/// Fixed width big endian records of a full box, cut to what the box really holds.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Records<'a, const N: usize>(&'a [[u8; N]]);

impl<'a, const N: usize> Records<'a, N> {
    /// Reads the entry count and lends the entries.
    pub(super) fn parse(reader: &mut ByteReader<'a>) -> Result<Self> {
        let count = reader.u32_be()? as usize;
        let available = reader.remaining() / N;
        if count > available {
            return Err(reader.malformed());
        }
        let (records, _) = reader.bytes(count * N)?.as_chunks::<N>();
        Ok(Self(records))
    }

    pub(super) const fn len(&self) -> usize {
        self.0.len()
    }

    pub(super) fn field(&self, index: usize, at: usize) -> Option<u32> {
        let bytes = self.0.get(index)?.get(at..)?.first_chunk::<4>()?;
        Some(u32::from_be_bytes(*bytes))
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) enum SampleSizes<'a> {
    Fixed {
        size: u32,
        count: u32,
    },
    Bits32(Records<'a, 4>),
    Bits16(Records<'a, 2>),
    Bits8(Records<'a, 1>),
    /// Two samples in a byte.
    Bits4 {
        data: &'a [u8],
        count: u32,
    },
}

const COMPACT_SIZES: [u8; 3] = [4, 8, 16];

impl<'a> SampleSizes<'a> {
    pub(super) fn parse_stsz(reader: &mut ByteReader<'a>) -> Result<Self> {
        let size = reader.u32_be()?;
        if size == 0 {
            return Records::parse(reader).map(Self::Bits32);
        }
        Ok(Self::Fixed {
            size,
            count: reader.u32_be()?,
        })
    }

    pub(super) fn parse_stz2(reader: &mut ByteReader<'a>) -> Result<Self> {
        let field_bits = reader.u32_be()? as u8;
        match COMPACT_SIZES.iter().position(|&bits| bits == field_bits) {
            Some(0) => {
                let count = reader.u32_be()?;
                Ok(Self::Bits4 {
                    data: reader.bytes(count.div_ceil(2) as usize)?,
                    count,
                })
            }
            Some(1) => Records::parse(reader).map(Self::Bits8),
            Some(_) => Records::parse(reader).map(Self::Bits16),
            None => Err(reader.malformed()),
        }
    }

    pub(super) const fn count(&self) -> u32 {
        match self {
            Self::Fixed { count, .. } | Self::Bits4 { count, .. } => *count,
            Self::Bits32(records) => records.len() as u32,
            Self::Bits16(records) => records.len() as u32,
            Self::Bits8(records) => records.len() as u32,
        }
    }

    /// Bytes of all samples.
    pub(super) fn total(&self) -> u64 {
        if let Self::Fixed { size, count } = self {
            return u64::from(*size) * u64::from(*count);
        }
        (0..self.count())
            .filter_map(|sample| self.get(sample))
            .map(u64::from)
            .sum()
    }

    pub(super) fn get(&self, sample: u32) -> Option<u32> {
        let index = sample as usize;
        match self {
            Self::Fixed { size, count } => (sample < *count).then_some(*size),
            Self::Bits32(records) => records.field(index, 0),
            Self::Bits16(records) => records.0.get(index).map(|bytes| u32::from(u16::from_be_bytes(*bytes))),
            Self::Bits8(records) => records.0.get(index).map(|[size]| u32::from(*size)),
            Self::Bits4 { data, count } => {
                let byte = *data.get(index / 2).filter(|_| sample < *count)?;
                Some(u32::from(if sample.is_multiple_of(2) {
                    byte >> 4
                } else {
                    byte & 0x0F
                }))
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) enum ChunkOffsets<'a> {
    Bits32(Records<'a, 4>),
    Bits64(Records<'a, 8>),
}

impl ChunkOffsets<'_> {
    pub(super) const fn count(&self) -> u32 {
        match self {
            Self::Bits32(records) => records.len() as u32,
            Self::Bits64(records) => records.len() as u32,
        }
    }

    pub(super) fn get(&self, chunk: usize) -> Option<u64> {
        match self {
            Self::Bits32(records) => records.field(chunk, 0).map(u64::from),
            Self::Bits64(records) => records.0.get(chunk).map(|bytes| u64::from_be_bytes(*bytes)),
        }
    }
}

/// Bytes taken by a run of samples whose table size is not the real size, as in uncompressed `QuickTime` sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SoundPacking {
    pub(super) samples_per_packet: u32,
    pub(super) bytes_per_packet: u32,
}

#[cfg(feature = "rewrite")]
impl SoundPacking {
    /// Every sample lies there on its own.
    pub(super) const fn is_plain(self) -> bool {
        self.samples_per_packet == 1
    }

    pub(super) const fn packets(self, size: u32) -> u32 {
        size / if self.bytes_per_packet == 0 {
            1
        } else {
            self.bytes_per_packet
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct SampleTable<'a> {
    pub(super) time_to_sample: Runs<'a>,
    pub(super) composition: Option<Runs<'a>>,
    /// `None` means that every sample is a sync sample.
    pub(super) sync: Option<Records<'a, 4>>,
    /// More key pictures, which `QuickTime` keeps apart because pictures behind them refer to earlier ones.
    pub(super) partial_sync: Option<Records<'a, 4>>,
    pub(super) sample_to_chunk: Records<'a, 12>,
    pub(super) sizes: SampleSizes<'a>,
    pub(super) chunks: ChunkOffsets<'a>,
    /// Hands out whole chunks: uncompressed sound has a table entry for every single audio sample.
    pub(super) packing: Option<SoundPacking>,
    /// Durations are signed numbers against the standard, as some recorders write them when their clock is set back.
    pub(super) has_steps_back: bool,
    /// Samples that no chunk holds are handed out all the same, at [`NOWHERE`].
    #[cfg(feature = "repair")]
    pub(super) keeps_homeless: bool,
}

/// Behind the end of every file.
#[cfg(feature = "repair")]
pub(super) const NOWHERE: u64 = i64::MAX as u64;

impl SampleTable<'_> {
    /// Total duration in ticks and number of samples of the time table.
    pub(super) fn time_totals(&self) -> (u64, u64) {
        let add = |(ticks, samples): (i64, u64), (count, delta)| {
            let ticks = ticks.saturating_add(self.ticks_of(count, delta));
            (ticks, samples + u64::from(count))
        };
        let (ticks, samples) = self.time_to_sample.iter().fold((0, 0), add);
        (u64::try_from(ticks).unwrap_or(0), samples)
    }

    fn ticks_of(&self, count: u32, delta: u32) -> i64 {
        let delta = if self.has_steps_back {
            i64::from(delta.cast_signed())
        } else {
            i64::from(delta)
        };
        i64::from(count).saturating_mul(delta)
    }

    /// Looks for damage in the tables that tell when samples are shown and which are key pictures, and puts likely times in the place of those
    /// that are lost. Returns what is damaged.
    pub(super) fn mend_times(&mut self, announced: u64, is_sound: bool) -> Vec<&'static str> {
        let samples = self.sizes.count();
        let mut damaged = Vec::new();
        if self.time_to_sample.mend_durations(samples, announced, is_sound) {
            damaged.push("sample table: durations of other samples than there are");
        }
        let offsets = self.composition.as_mut();
        if offsets.is_some_and(|offsets| offsets.mend_offsets(samples, announced)) {
            damaged.push("sample table: composition times of other samples than there are");
        }
        if self.sync.is_some_and(|sync| is_damaged_list(&sync, samples)) {
            damaged.push("sample table: key samples out of order");
        }
        damaged
    }

    /// Finds out from the duration in the header of the track whether times step back.
    pub(super) fn find_steps_back(&mut self, announced: u64) {
        let has_large = self.time_to_sample.iter().any(|(_, delta)| delta.cast_signed() < 0);
        if has_large && announced > 0 {
            let forward = self.time_totals().0.abs_diff(announced);
            self.has_steps_back = true;
            self.has_steps_back = self.time_totals().0.abs_diff(announced) < forward;
        }
    }
}

impl SampleTable<'_> {
    /// The smallest pieces of sound that is read by whole chunks, when all of them take the same time.
    #[cfg(feature = "rewrite")]
    pub(super) fn grain(&self) -> Option<Grain> {
        let packing = self.packing.filter(|packing| packing.bytes_per_packet > 0)?;
        let (_, ticks) = self.time_to_sample.get(0).filter(|_| self.time_to_sample.len() == 1)?;
        Some(Grain {
            ticks: i64::from(ticks) * i64::from(packing.samples_per_packet),
            bytes: packing.bytes_per_packet as usize,
        })
        .filter(|grain| grain.ticks > 0)
    }

    /// How far decoding times have to move back, so that no sample is shown before it is decoded.
    pub(super) fn composition_lead(&self) -> i64 {
        let Some(records) = &self.composition else { return 0 };
        records
            .iter()
            .map(|(_, offset)| -i64::from(offset.cast_signed()))
            .max()
            .unwrap_or(0)
            .max(0)
    }
}

/// A position inside run length coded records of `(count, value)`.
#[derive(Debug, Clone, Copy, Default)]
struct RunPosition {
    run: usize,
    used: u32,
}

impl RunPosition {
    /// Moves on by `samples`, which may not cross more than the runs that exist. Tells how many samples have which value.
    fn pass(&mut self, runs: &Runs<'_>, samples: u32, mut each: impl FnMut(u32, u32)) {
        let mut left = samples;
        while left > 0 {
            let Some((count, value)) = runs.get(self.run) else {
                break;
            };
            let step = count.saturating_sub(self.used).min(left);
            if step > 0 {
                each(step, value);
                self.used += step;
                left -= step;
            }
            if self.used >= count {
                self.run += 1;
                self.used = 0;
            }
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct TableCursor {
    sample: u32,
    chunk: usize,
    chunk_run: usize,
    left_in_chunk: u32,
    offset: u64,
    dts: i64,
    times: RunPosition,
    compositions: RunPosition,
    sync: usize,
    partial_sync: usize,
}

/// Whether the ascending list has the number, which is at most `last`; the place in it only moves on.
fn is_listed(place: &mut usize, list: &Records<'_, 4>, number: u32, last: u32) -> bool {
    while list
        .field(*place, 0)
        .is_some_and(|entry| entry < number || entry > last)
    {
        *place += 1;
    }
    list.field(*place, 0) == Some(number)
}

impl TableCursor {
    /// Enters the next chunk that holds samples.
    fn enter_chunk(&mut self, table: &SampleTable<'_>) -> Result<()> {
        while self.left_in_chunk == 0 {
            let missing = Error::Malformed {
                what: "sample table: more samples than the chunks hold",
                offset: self.offset,
            };
            let offset = table.chunks.get(self.chunk).ok_or(missing)?;
            // first_chunk of the next run, counted from one
            let next_run = table.sample_to_chunk.field(self.chunk_run + 1, 0);
            if next_run.is_some_and(|first| first as usize == self.chunk + 1) {
                self.chunk_run += 1;
            }
            self.left_in_chunk = table.sample_to_chunk.field(self.chunk_run, 4).unwrap_or(0);
            self.offset = offset;
            self.chunk += 1;
        }
        Ok(())
    }

    fn is_sync(&mut self, table: &SampleTable<'_>) -> bool {
        let Some(sync) = &table.sync else { return true };
        let number = self.sample + 1;
        let last = table.sizes.count();
        let is_partial = table.partial_sync.as_ref();
        is_listed(&mut self.sync, sync, number, last)
            || is_partial.is_some_and(|list| is_listed(&mut self.partial_sync, list, number, last))
    }

    pub(super) fn next(&mut self, table: &SampleTable<'_>) -> Option<Result<Sample>> {
        if self.sample >= table.sizes.count() {
            return None;
        }
        let entered = self.enter_chunk(table);
        #[cfg(feature = "repair")]
        let entered = entered.or_else(|error| {
            if !table.keeps_homeless {
                return Err(error);
            }
            (self.offset, self.left_in_chunk) = (NOWHERE, u32::MAX);
            Ok(())
        });
        if let Err(error) = entered {
            self.sample = u32::MAX;
            return Some(Err(error));
        }
        let (samples, size) = match table.packing {
            Some(packing) => {
                let samples = self.left_in_chunk.min(table.sizes.count() - self.sample);
                let packets = u64::from(samples.div_ceil(packing.samples_per_packet.max(1)));
                (samples, packets * u64::from(packing.bytes_per_packet))
            }
            None => (1, u64::from(table.sizes.get(self.sample)?)),
        };
        let key = self.is_sync(table);
        let mut duration = 0_i64;
        self.times.pass(&table.time_to_sample, samples, |count, delta| {
            duration = duration.saturating_add(table.ticks_of(count, delta));
        });
        let mut composition = None;
        if let Some(records) = &table.composition {
            self.compositions.pass(records, samples, |_, offset| {
                composition.get_or_insert(offset.cast_signed());
            });
        }
        let sample = Sample {
            offset: self.offset,
            size,
            dts: self.dts,
            duration: u32::try_from(duration).unwrap_or(0),
            composition: composition.unwrap_or(0),
            key,
            description: table
                .sample_to_chunk
                .field(self.chunk_run, 8)
                .unwrap_or(FIRST_DESCRIPTION),
        };
        self.sample += samples;
        self.left_in_chunk -= samples;
        self.offset = self.offset.saturating_add(size);
        self.dts = self.dts.saturating_add(duration);
        Some(Ok(sample))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(values: &[u32]) -> Vec<u8> {
        values.iter().flat_map(|value| value.to_be_bytes()).collect()
    }

    fn records<const N: usize>(data: &[u8]) -> Records<'_, N> {
        Records::parse(&mut ByteReader::new(data, 0, "test")).unwrap()
    }

    #[test]
    fn samples_follow_chunks_times_and_sync_entries() {
        let times = words(&[2, 2, 10, 3, 20]);
        let chunks = words(&[3, 1000, 2000, 3000]);
        let sample_to_chunk = words(&[2, 1, 2, 1, 3, 1, 1]);
        let sizes = words(&[0, 5, 1, 2, 3, 4, 5]);
        let sync = words(&[2, 1, 4]);
        let table = SampleTable {
            time_to_sample: records(&times).into(),
            composition: None,
            sync: Some(records(&sync)),
            partial_sync: None,
            sample_to_chunk: records(&sample_to_chunk),
            sizes: SampleSizes::parse_stsz(&mut ByteReader::new(&sizes, 0, "test")).unwrap(),
            chunks: ChunkOffsets::Bits32(records(&chunks)),
            packing: None,
            has_steps_back: false,
            #[cfg(feature = "repair")]
            keeps_homeless: false,
        };
        let mut cursor = TableCursor::default();
        let samples: Vec<_> = std::iter::from_fn(|| cursor.next(&table))
            .map(Result::unwrap)
            .map(|sample| (sample.offset, sample.size, sample.dts, sample.key))
            .collect();
        assert_eq!(
            samples,
            [
                (1000, 1, 0, true),
                (1001, 2, 10, false),
                (2000, 3, 20, false),
                (2003, 4, 40, true),
                (3000, 5, 60, false)
            ]
        );
        assert_eq!(table.time_totals(), (80, 5));
    }

    #[test]
    fn times_step_back_where_the_header_agrees() {
        let times = words(&[3, 1, 100, 1, 50_u32.wrapping_neg(), 1, 30]);
        let chunks = words(&[1, 0]);
        let sample_to_chunk = words(&[1, 1, 3, 1]);
        let mut table = SampleTable {
            time_to_sample: records(&times).into(),
            composition: None,
            sync: None,
            partial_sync: None,
            sample_to_chunk: records(&sample_to_chunk),
            sizes: SampleSizes::Fixed { size: 7, count: 3 },
            chunks: ChunkOffsets::Bits32(records(&chunks)),
            packing: None,
            has_steps_back: false,
            #[cfg(feature = "repair")]
            keeps_homeless: false,
        };
        let forward = table.time_totals().0;
        for (announced, total) in [(0, forward), (forward, forward), (80, 80)] {
            table.find_steps_back(announced);
            assert_eq!(table.time_totals(), (total, 3));
        }
        let mut cursor = TableCursor::default();
        let samples = std::iter::from_fn(|| cursor.next(&table)).map(|sample| sample.unwrap().dts);
        assert_eq!(samples.collect::<Vec<_>>(), [0, 100, 50]);
    }

    #[test]
    fn missing_chunks_are_one_error_not_an_endless_list() {
        let times = words(&[1, 1000, 1]);
        let chunks = words(&[1, 0]);
        let sample_to_chunk = words(&[1, 1, 1, 1]);
        let table = SampleTable {
            time_to_sample: records(&times).into(),
            composition: None,
            sync: None,
            partial_sync: None,
            sample_to_chunk: records(&sample_to_chunk),
            sizes: SampleSizes::Fixed { size: 7, count: 1000 },
            chunks: ChunkOffsets::Bits32(records(&chunks)),
            packing: None,
            has_steps_back: false,
            #[cfg(feature = "repair")]
            keeps_homeless: false,
        };
        let mut cursor = TableCursor::default();
        cursor.next(&table).unwrap().unwrap();
        cursor.next(&table).unwrap().unwrap_err();
        assert!(cursor.next(&table).is_none());
    }

    #[test]
    fn compact_sizes_unpack_nibbles() {
        let data = [0, 0, 0, 4, 0, 0, 0, 3, 0x12, 0x30];
        let sizes = SampleSizes::parse_stz2(&mut ByteReader::new(&data, 0, "test")).unwrap();
        assert_eq!(
            (0..4).map(|sample| sizes.get(sample)).collect::<Vec<_>>(),
            [Some(1), Some(2), Some(3), None]
        );
    }
}
