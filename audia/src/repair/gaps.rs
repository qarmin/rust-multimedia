//! How many frames were lost between the good ones of a file that is nothing but frames.

use crate::{
    containers::{
        Demuxer,
        framed::{FramedDemuxer, Syntax},
    },
    error::Result,
};

/// Frames of a steady bit rate differ by so many bytes at most.
const PADDING_BYTES: usize = 4;
/// What a gap may differ from whole frames when no byte is missing in it.
const TOLERANCE_BYTES: u64 = 8;

struct Gap {
    /// At first those that the unreadable bytes would hold.
    frames: u64,
    bytes: u64,
}

/// What a walk over the whole file finds.
struct Survey {
    gaps: Vec<Gap>,
    /// Good frames and their bytes.
    frames: u64,
    bytes: u64,
    /// Bytes from the first frame to the end, with those that the container misses.
    all_bytes: u64,
    is_steady: bool,
    /// The last frame is complete, so nothing is missing behind it.
    is_whole: bool,
}

/// Frames lost in each gap between good ones, from the last gap to the first. The length of a gap only tells what became unreadable; the number of frames that the file announces and the bytes that a container around the frames misses also tell what is gone. When more is said to be missing than there is, the number is taken for a wrong one.
pub(super) fn lost_frames<S: Syntax>(demuxer: &mut FramedDemuxer<'_, S>, announced: Option<u64>) -> Result<Vec<u64>> {
    let missing = demuxer.input().missing_bytes;
    let mut survey = survey(demuxer, missing)?;
    if let Some(announced) = announced.filter(|_| survey.is_whole) {
        correct(survey.gaps.iter_mut(), announced.saturating_sub(survey.frames));
    } else if (1..=survey.bytes).contains(&missing) {
        survey.share_out_missing_bytes();
    }
    Ok(survey.gaps.iter().rev().map(|gap| gap.frames).collect())
}

fn survey<S: Syntax>(demuxer: &mut FramedDemuxer<'_, S>, missing: u64) -> Result<Survey> {
    let size = demuxer.source_size();
    let mut survey = Survey {
        gaps: Vec::new(),
        frames: 0,
        bytes: 0,
        all_bytes: 0,
        is_steady: true,
        is_whole: false,
    };
    let mut lengths: Option<(usize, usize)> = None;
    let mut gap: Option<i64> = None;
    let mut end = None;
    let mut expected = demuxer.next_time();
    survey.is_whole = loop {
        match demuxer.next_packet() {
            Ok(Some(packet)) => {
                let time = packet.time.unwrap_or_default();
                let duration = packet.duration.unwrap_or_default().cast_signed().max(1);
                let (offset, bytes) = (packet.offset, packet.data.len());
                if end.is_none() {
                    survey.all_bytes = size.saturating_sub(offset).saturating_add(missing);
                }
                if let Some(start) = gap.take() {
                    survey.gaps.push(Gap {
                        frames: (time.saturating_sub(start) / duration).unsigned_abs(),
                        bytes: offset - end.unwrap_or(offset),
                    });
                }
                end = Some(offset + bytes as u64);
                expected = time.saturating_add(duration);
                survey.frames += 1;
                survey.bytes += bytes as u64;
                if bytes < demuxer.last_bytes() {
                    break false;
                }
                let (shortest, longest) = lengths.unwrap_or((bytes, bytes));
                lengths = Some((shortest.min(bytes), longest.max(bytes)));
            }
            Ok(None) => break gap.is_none(),
            Err(error) if error.is_damage() => {
                gap.get_or_insert(expected);
            }
            Err(error) => return Err(error),
        }
    };
    survey.is_steady = lengths.is_none_or(|(shortest, longest)| longest - shortest <= PADDING_BYTES);
    demuxer.seek(demuxer.track().id, i64::MIN)?;
    Ok(survey)
}

impl Survey {
    fn share_out_missing_bytes(&mut self) {
        let (frames, bytes) = (u128::from(self.frames), u128::from(self.bytes.max(1)));
        let frames_of = |lost: u64| ((u128::from(lost) * frames + bytes / 2) / bytes) as u64;
        let bytes_of = |count: u64| (u128::from(count) * bytes / frames.max(1)) as u64;
        let is_torn = |gap: &Gap| {
            if self.is_steady {
                bytes_of(frames_of(gap.bytes)).abs_diff(gap.bytes) > TOLERANCE_BYTES
            } else {
                self.is_whole
            }
        };
        let (torn, whole): (Vec<_>, Vec<_>) = self.gaps.iter_mut().partition(|gap| is_torn(gap));
        let lost = frames_of(self.all_bytes.saturating_sub(self.bytes));
        let known = whole.iter().map(|gap| gap.frames).sum();
        correct(torn.into_iter(), lost.saturating_sub(known));
    }
}

/// Changes the numbers so that their sum is `total`.
fn correct<'a>(gaps: impl ExactSizeIterator<Item = &'a mut Gap>, total: u64) {
    let gaps: Vec<_> = gaps.collect();
    let estimated: u64 = gaps.iter().map(|gap| gap.frames).sum();
    let count = gaps.len() as u64;
    let missing = total.saturating_sub(estimated);
    let mut unwanted = estimated.saturating_sub(total);
    for (index, gap) in (0..).zip(gaps) {
        gap.frames += missing / count + u64::from(index < missing % count);
        let less = unwanted.min(gap.frames);
        gap.frames -= less;
        unwanted -= less;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gaps(list: &[(u64, u64)]) -> Vec<Gap> {
        list.iter().map(|&(frames, bytes)| Gap { frames, bytes }).collect()
    }

    fn frames(gaps: &[Gap]) -> Vec<u64> {
        gaps.iter().map(|gap| gap.frames).collect()
    }

    #[test]
    fn the_announced_number_of_frames_corrects_all_gaps() {
        for (old, total, expected) in [
            (vec![1], 5, vec![5]),
            (vec![1, 2], 6, vec![3, 3]),
            (vec![2, 2], 5, vec![3, 2]),
            (vec![1, 2], 1, vec![0, 1]),
            (vec![], 3, vec![]),
        ] {
            let mut gaps = gaps(&old.iter().map(|&frames| (frames, 0)).collect::<Vec<_>>());
            correct(gaps.iter_mut(), total);
            assert_eq!(frames(&gaps), expected);
        }
    }

    #[test]
    fn missing_bytes_belong_to_gaps_that_hold_no_whole_frames() {
        let survey = |list: &[(u64, u64)], is_whole| Survey {
            gaps: gaps(list),
            frames: 90,
            bytes: 90 * 400,
            all_bytes: 100 * 400,
            is_steady: true,
            is_whole,
        };
        for (list, is_whole, expected) in [
            (&[(1, 250)][..], true, vec![10]),
            (&[(1, 250)], false, vec![10]),
            (&[(2, 800), (1, 250)], true, vec![2, 8]),
            (&[(2, 801)], true, vec![2]),
            (&[], true, vec![]),
        ] {
            let mut survey = survey(list, is_whole);
            survey.share_out_missing_bytes();
            assert_eq!(frames(&survey.gaps), expected);
        }
    }
}
