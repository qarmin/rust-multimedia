//! Places of the frames of Monkey's Audio, as far as the table of their offsets makes sense.

use alloc::{borrow::ToOwned, format, vec::Vec};

use super::header::{Header, OFFSET_BYTES, WHAT};
use crate::{
    error::{Error, Result},
    input::Input,
    problem::{Problem, Problems},
};

/// A frame with its place in the stream of words.
#[derive(Debug, Clone, Copy)]
pub(super) struct Frame {
    pub(super) start: u64,
    pub(super) bytes: u32,
    /// In samples, as the duration.
    pub(super) time: u64,
    pub(super) duration: u32,
}

/// Frames in the order of the file. When two do not follow each other, the next one tells which of them is wrong, so that one offset that is too high does not take all frames behind it with it.
#[derive(Debug, Default)]
struct FrameList {
    frames: Vec<Frame>,
    /// Starts in front of the last one, but not in front of the one before that.
    doubtful: Option<Frame>,
    /// Time of the first frame with a wrong offset.
    wrong: Option<u64>,
}

impl FrameList {
    fn mark(&mut self, frame: &Frame) {
        self.wrong = Some(self.wrong.map_or(frame.time, |time| time.min(frame.time)));
    }

    fn follows(&self, frame: &Frame) -> bool {
        self.frames.last().is_none_or(|last| last.start <= frame.start)
    }

    /// Tells whether the frame was taken at once.
    fn add(&mut self, frame: Frame, may_wait: bool) -> bool {
        if let Some(doubtful) = self.doubtful.take() {
            if !self.follows(&frame) && doubtful.start <= frame.start {
                if let Some(too_high) = self.frames.pop() {
                    self.mark(&too_high);
                }
                self.frames.push(doubtful);
            } else {
                self.mark(&doubtful);
            }
        }
        if self.follows(&frame) {
            self.frames.push(frame);
            return true;
        }
        let before = self.frames.iter().nth_back(1);
        if may_wait && before.is_some_and(|before| before.start <= frame.start) {
            self.doubtful = Some(frame);
        } else {
            self.mark(&frame);
        }
        false
    }

    /// The frames and the time of the first one with a wrong offset.
    fn finish(mut self) -> (Vec<Frame>, Option<u64>) {
        if let Some(doubtful) = self.doubtful.take() {
            self.mark(&doubtful);
        }
        (self.frames, self.wrong)
    }
}

/// Reads the table of offsets. A frame whose own offset is wrong is left out, unless it is the first one, and the one before it goes up to the next right one.
pub(super) fn find_frames(
    input: &mut Input<'_>,
    header: &Header,
    start: u64,
    sound_end: u64,
    file_end: u64,
    problems: &mut Problems,
) -> Result<Vec<Frame>> {
    const PIECE_BYTES: usize = 1 << 16;
    let cancel = input.control().cancel.clone();
    let max_packet_bytes = input.control().limits.max_packet_bytes;
    let table_bytes = u64::from(header.frames) * OFFSET_BYTES as u64;
    if table_bytes > header.table.end - header.table.start {
        return Err(Error::damaged(
            "the offsets of the frames are missing",
            header.table.start,
        ));
    }
    if header.table.start + table_bytes > file_end {
        return Err(Error::truncated("the file ends in the offsets of the frames", file_end));
    }

    let mut list = FrameList::default();
    // Offsets have 32 bits, so they begin anew every 4 GiB.
    let has_wraps = sound_end - start > u64::from(u32::MAX);
    let (mut last, mut wraps) = (0_u32, 0_u64);
    let mut first_missing = None;
    for place in (0..table_bytes).step_by(PIECE_BYTES) {
        cancel.check()?;
        let len = (table_bytes - place).min(PIECE_BYTES as u64) as usize;
        let piece = input.exactly(header.table.start + place, len, WHAT)?;
        for (index, offset) in (place / OFFSET_BYTES as u64..).zip(piece.as_chunks::<OFFSET_BYTES>().0) {
            let offset = u32::from_le_bytes(*offset);
            let has_wrapped = offset < last && sound_end - start > (wraps + 1) << 32;
            let frame_start = start + (((wraps + u64::from(has_wrapped)) << 32) | u64::from(offset));
            let is_last = index + 1 == u64::from(header.frames);
            let mut frame = Frame {
                start: frame_start,
                bytes: 0,
                time: index * u64::from(header.frame_samples),
                duration: if is_last {
                    header.last_frame_samples
                } else {
                    header.frame_samples
                },
            };
            // The place of the first one is known without the table.
            if index == 0 && frame_start != header.sound_start {
                list.mark(&frame);
                frame.start = header.sound_start;
            }
            // Older files do not tell where the sound ends.
            if header.sound_bytes.is_none() && frame.start >= sound_end {
                first_missing.get_or_insert(index);
                continue;
            }
            if frame.start < header.sound_start || frame.start >= sound_end {
                list.mark(&frame);
                continue;
            }
            if frame.start >= file_end {
                first_missing.get_or_insert(index);
                continue;
            }
            if list.add(frame, !has_wraps) {
                wraps += u64::from(has_wrapped);
                last = offset;
            }
        }
    }
    let (mut frames, wrong) = list.finish();

    let mut end = sound_end.min(file_end);
    for frame in frames.iter_mut().rev() {
        frame.bytes = u32::try_from(end - frame.start).unwrap_or(u32::MAX);
        end = frame.start;
    }
    if frames.iter().any(|frame| frame.bytes as usize > max_packet_bytes) {
        return Err(Error::limit("the size of a frame", max_packet_bytes));
    }
    if let Some(time) = wrong {
        let place = header.table.start + time / u64::from(header.frame_samples) * OFFSET_BYTES as u64;
        problems.push(Problem::of_container(&Error::damaged(
            "the offset of a frame is wrong",
            place,
        )));
    }
    if sound_end > file_end || first_missing.is_some() {
        let missing = match first_missing {
            Some(index) => format!(
                "{} of {} frames are missing",
                u64::from(header.frames) - index,
                header.frames
            ),
            None => "the file ends inside of its last frame".to_owned(),
        };
        problems.push(Problem::of_container(&Error::truncated(missing, file_end)));
    }
    Ok(frames)
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    fn kept(starts: &[u64]) -> (Vec<u64>, Option<u64>) {
        let mut list = FrameList::default();
        for (time, &start) in (0..).zip(starts) {
            let frame = Frame {
                start,
                bytes: 0,
                time,
                duration: 1,
            };
            list.add(frame, true);
        }
        let (frames, wrong) = list.finish();
        (frames.iter().map(|frame| frame.time).collect(), wrong)
    }

    #[test]
    fn one_wrong_offset_costs_one_frame() {
        assert_eq!(kept(&[10, 20, 30, 40]), (vec![0, 1, 2, 3], None));
        assert_eq!(kept(&[10, 90, 30, 40, 50]), (vec![0, 2, 3, 4], Some(1)));
        assert_eq!(kept(&[10, 20, 90, 40, 50]), (vec![0, 1, 3, 4], Some(2)));
        assert_eq!(kept(&[10, 20, 30, 25, 50]), (vec![0, 1, 2, 4], Some(3)));
        assert_eq!(kept(&[10, 20, 30, 12, 50]), (vec![0, 1, 2, 4], Some(3)));
        assert_eq!(kept(&[10, 20, 30, 25]), (vec![0, 1, 2], Some(3)));
        assert_eq!(kept(&[10, 90, 30, 80, 50, 60]), (vec![0, 2, 4, 5], Some(1)));
    }
}
