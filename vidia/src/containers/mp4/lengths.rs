//! Finding the ends of samples of sound whose sizes in the index are lost, by reading their frames: every one begins where the one before
//! it ends.

use std::{borrow::Cow, ops::Range};

use crate::{
    codecs::sound::SoundChecker,
    error::Result,
    limits::Cancel,
    media::{Packet, Track},
};

/// Bytes, more than any frame of AAC with two channels has. Those of FLAC may be longer, and trying all of their lengths would take too long.
const LONGEST: u64 = 4096;
/// Bytes read in search of ends, so that a file made to be slow is given up.
const MOST_READ: u64 = 1 << 30;

/// Reads frames of sound.
pub(super) struct Frames<'a> {
    data: &'a [u8],
    checker: SoundChecker,
    track: u32,
    left: u64,
}

impl<'a> Frames<'a> {
    /// `None` for codecs whose frames do not tell where they end.
    pub(super) fn new(data: &'a [u8], track: &Track) -> Option<Self> {
        let checker = SoundChecker::new(track).filter(SoundChecker::finds_ends)?;
        Some(Self {
            data,
            checker,
            track: track.id,
            left: MOST_READ,
        })
    }

    pub(super) fn is_frame(&mut self, place: Range<u64>) -> bool {
        let data = self.data.get(place.start as usize..place.end as usize);
        self.left = self.left.saturating_sub(data.map_or(0, <[u8]>::len) as u64);
        data.filter(|_| self.left > 0).is_some_and(|data| {
            let packet = Packet {
                track: self.track,
                offset: place.start,
                pts: None,
                dts: None,
                key: true,
                new_config: None,
                data: Cow::Borrowed(data),
            };
            !data.is_empty() && self.checker.check(&packet).is_ok()
        })
    }

    /// Of the frame that begins here, where a frame of this size may lie in front of `limit`.
    fn end(&mut self, start: u64, size: u64, limit: u64) -> Option<u64> {
        let listed = start.checked_add(size).filter(|&end| end <= limit);
        if let Some(end) = listed.filter(|&end| self.is_frame(start..end)) {
            return Some(end);
        }
        // a part of a frame is never taken for a whole one, so the first end that fits is the right one
        (start + 1..=limit.min(start.saturating_add(LONGEST))).find(|&end| self.is_frame(start..end))
    }
}

/// Places of all samples, if as many frames as there are samples fill the free data without a rest. `None` also when the sizes that
/// are listed do so.
pub(super) fn split(
    data: &[u8],
    track: &Track,
    listed: &[Range<u64>],
    free: &[Range<u64>],
    cancel: &Cancel,
) -> Result<Option<Vec<Range<u64>>>> {
    let bytes = |places: &[Range<u64>]| {
        let sizes = places.iter().map(|place| place.end.saturating_sub(place.start));
        sizes.fold(0, u64::saturating_add)
    };
    if bytes(listed) == bytes(free) {
        return Ok(None);
    }
    let Some(mut reader) = Frames::new(data, track) else {
        return Ok(None);
    };
    let mut places = Vec::with_capacity(listed.len());
    for range in free {
        let mut start = range.start;
        while start < range.end {
            cancel.check()?;
            let Some(sample) = listed.get(places.len()) else {
                return Ok(None);
            };
            let size = sample.end.saturating_sub(sample.start);
            let Some(end) = reader.end(start, size, range.end) else {
                return Ok(None);
            };
            places.push(start..end);
            start = end;
        }
    }
    Ok(Some(places).filter(|places| places.len() == listed.len()))
}

#[cfg(all(test, feature = "sound"))]
mod tests {
    use super::*;
    use crate::media::{AudioCodec, TimeBase, TrackKind};

    /// A frame of AAC with one channel and nothing to hear.
    const SILENCE: [u8; 4] = [0, 0, 0, 0b0000_0111];
    const SIZE: u64 = SILENCE.len() as u64;

    fn split_silence(frames: usize, listed: &[Range<u64>], free: &[(u64, u64)]) -> Option<Vec<Range<u64>>> {
        let free: Vec<_> = free.iter().map(|&(start, end)| start..end).collect();
        let track = Track {
            id: 1,
            kind: TrackKind::Audio {
                codec: AudioCodec::Aac,
                sample_rate: 44100,
                channels: 1,
            },
            time_base: TimeBase {
                numerator: 1,
                denominator: 44100,
            },
            duration: None,
            packet_count: None,
            byte_count: None,
            nominal_frame_rate: None,
            codec_config: vec![0x12, 0x08],
        };
        split(&SILENCE.repeat(frames), &track, listed, &free, &Cancel::default())
            .ok()
            .flatten()
    }

    #[test]
    fn frames_have_to_fill_the_data_and_be_as_many_as_samples() {
        let right: Vec<_> = (0..5).map(|frame| frame * SIZE..(frame + 1) * SIZE).collect();
        let mut listed = right.clone();
        listed[1].end = u64::MAX;
        listed[3].end = listed[3].start;
        let all = [(0, 5 * SIZE)];
        assert_eq!(split_silence(5, &listed, &all), Some(right.clone()));
        let apart = [(0, 2 * SIZE), (3 * SIZE, 5 * SIZE)];
        assert_eq!(split_silence(5, &listed[..4], &apart).unwrap()[2], right[3]);
        assert_eq!(split_silence(5, &listed[..4], &all), None);
        assert_eq!(split_silence(5, &listed, &apart), None);
        assert_eq!(split_silence(5, &listed, &[(0, 5 * SIZE - 1)]), None);
        assert_eq!(split_silence(5, &right, &all), None, "nothing is wrong");
    }
}
