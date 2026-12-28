//! Copies the good frames of TTA. What is silent cannot be written, because nobody knows how these frames are coded, so damaged ones are left out.

use super::{Change, ChangeKind, Changes, DamagedSound, RepairOptions, run::Run};
use crate::{
    containers::{
        foreign_tags,
        tta::{Header, open, sizes_of, verify},
    },
    error::{Error, ErrorKind, Result},
    input::Input,
    output::Output,
};

/// The CRC of anything that ends with its own CRC.
const WHOLE: u32 = 0x2144_df1c;
const CHECKSUM_BYTES: u64 = 4;
/// A frame often begins with many ones, and these are eight bytes that end with their own CRC.
const ONES: [u8; 8] = [0xff; 8];
const SEARCH_BYTES: usize = 1 << 16;
/// All searches together look at no more than so many times the size of the file.
const SEARCHES: u64 = 4;

struct Frame {
    offset: u64,
    bytes: u32,
    samples: u32,
}

/// The header, with a single wrong byte put right.
fn read_header(input: &mut Input<'_>, start: u64, changes: &mut Changes) -> Result<Header> {
    let mut data = input.take(start, Header::BYTES, "the header of TTA")?;
    if verify(&data, start).is_err() {
        for place in 0..data.len() {
            let Some(old) = data.get(place).copied() else { break };
            for new in 0..=u8::MAX {
                if let Some(byte) = data.get_mut(place) {
                    *byte = new;
                }
                if verify(&data, start).is_ok() {
                    changes.push(Change::new(ChangeKind::ByteCorrected, Some(start + place as u64)));
                    return Header::parse(&data, start);
                }
            }
            if let Some(byte) = data.get_mut(place) {
                *byte = old;
            }
        }
        changes.push(Change::new(ChangeKind::ChecksumsCorrected, Some(start)));
    }
    Header::parse(&data, start)
}

/// Where frames are, when the file is not as its table says.
struct Search {
    end: u64,
    /// By how much the frames behind missing or foreign bytes lie at another place than the table tells.
    shift: i64,
    is_table_right: bool,
    /// Bytes that may still be searched.
    left: u64,
}

impl Search {
    /// Place and length of a whole frame that should be at a place.
    fn find(&mut self, input: &mut Input<'_>, offset: u64, told: u32) -> Result<Option<(u64, u32)>> {
        if self.is_whole(input, offset, told)? {
            return Ok(Some((offset, told)));
        }
        if self.shift != 0
            && let Some(moved) = offset.checked_add_signed(self.shift)
            && self.is_whole(input, moved, told)?
        {
            self.shift = 0;
            return Ok(Some((moved, told)));
        }
        if self.is_table_right {
            return Ok(None);
        }
        Ok(self.length_at(input, offset)?.map(|bytes| (offset, bytes)))
    }

    fn is_whole(&self, input: &mut Input<'_>, offset: u64, bytes: u32) -> Result<bool> {
        let is_possible = u64::from(bytes) > CHECKSUM_BYTES
            && u64::from(bytes) <= self.end.saturating_sub(offset)
            && bytes as usize <= input.control().limits.max_packet_bytes;
        Ok(is_possible && verify(input.exactly(offset, bytes as usize, "a frame of TTA")?, offset).is_ok())
    }

    /// Of the shortest piece from a place on that ends with its checksum.
    fn length_at(&mut self, input: &mut Input<'_>, start: u64) -> Result<Option<u32>> {
        let most = (input.control().limits.max_packet_bytes as u64)
            .min(self.end.saturating_sub(start))
            .min(self.left)
            .min(u32::MAX.into());
        let mut hasher = crc32fast::Hasher::new();
        let begins_with_ones = input.up_to(start, ONES.len())? == ONES;
        let mut done = 0;
        while done < most {
            let len = (most - done).min(SEARCH_BYTES as u64) as usize;
            let data = input.exactly(start + done, len, "a frame of TTA")?;
            self.left = self.left.saturating_sub(len as u64);
            for (&byte, len) in data.iter().zip(done + 1..) {
                hasher.update(&[byte]);
                let is_misleading = begins_with_ones && len == ONES.len() as u64;
                if len > CHECKSUM_BYTES && !is_misleading && hasher.clone().finalize() == WHOLE {
                    return Ok(Some(len as u32));
                }
            }
            done += len as u64;
        }
        Ok(None)
    }
}

pub(super) fn write(
    mut input: Input<'_>,
    start: u64,
    mut out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    let first_pass = options.pass(&mut input, 0, 2);
    let (size, end) = (input.size(), foreign_tags::trailing_start(&mut input)?.max(start));
    let header = read_header(&mut input, start, changes)?;
    let table_start = start + Header::BYTES as u64;
    let sound_start = table_start + header.table_bytes();
    if sound_start > end {
        return Err(Error::truncated("the file ends in the sizes of the frames", end));
    }
    let table = input.take(table_start, header.table_bytes() as usize, "the sizes of the frames")?;
    let is_table_right = verify(&table, table_start).is_ok();
    let told_end = sound_start + sizes_of(&table).map(u64::from).sum::<u64>();
    let mut search = Search {
        end,
        shift: if is_table_right {
            end.cast_signed().saturating_sub_unsigned(told_end)
        } else {
            0
        },
        is_table_right,
        left: (end - start).saturating_mul(SEARCHES),
    };
    // Only its description of the sound is needed, which no damage of the frames changes.
    let track = open(input.lend(), start).ok().map(|demuxer| demuxer.tracks[0].clone());

    let mut frames = Vec::new();
    let mut run = Run::default();
    let mut end_run = |run: &mut Run, kind: ChangeKind| {
        let run = std::mem::take(run);
        if !run.is_empty() {
            let place = Change::new(kind, Some(run.offset_or(start)));
            changes.push(track.as_ref().map_or(place, |track| run.change(kind, track)));
        }
    };
    let (mut offset, mut has_good_frame) = (sound_start, false);
    for (index, told) in (0..header.frames()).zip(sizes_of(&table)) {
        first_pass.control.cancel.check_step(index as usize)?;
        first_pass.control.report(offset.min(size), size);
        let time = index * header.frame_samples();
        let samples = header.samples_from(time);
        if let Some((place, bytes)) = search.find(&mut input, offset, told)? {
            end_run(&mut run, ChangeKind::Removed);
            frames.push(Frame {
                offset: place,
                bytes,
                samples,
            });
            has_good_frame = true;
            offset = place + u64::from(bytes);
            continue;
        }
        let is_there = u64::from(told) > CHECKSUM_BYTES && u64::from(told) <= end.saturating_sub(offset);
        if options.damaged_sound == DamagedSound::Keep && is_there {
            end_run(&mut run, ChangeKind::Removed);
            run.add(offset, time.cast_signed(), samples.into(), &[]);
            end_run(&mut run, ChangeKind::Kept);
            frames.push(Frame {
                offset,
                bytes: told,
                samples,
            });
        } else {
            run.add(offset.min(end), time.cast_signed(), samples.into(), &[]);
        }
        offset = offset.saturating_add(told.into());
    }
    end_run(&mut run, ChangeKind::Removed);
    if !has_good_frame {
        return Err(Error::new(ErrorKind::Damaged, "no frame of the file is whole"));
    }
    if !is_table_right {
        changes.push(Change::new(ChangeKind::TablesRewritten, Some(table_start)));
    } else if changes.count() == 0 {
        changes.push(Change::new(ChangeKind::SizesCorrected, Some(start)));
    }

    drop(options.pass(&mut input, 1, 2));
    // Never more than the old header counts.
    let samples = frames.iter().map(|frame| frame.samples).sum();
    out.write(&header.render(samples, frames.iter().map(|frame| frame.bytes)))?;
    for frame in &frames {
        out.copy(&mut input, frame.offset..frame.offset + u64::from(frame.bytes))?;
    }
    out.copy(&mut input, end..size)?;
    out.flush()
}
