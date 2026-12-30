//! What damage took away from the middle of a file: chunks whose headers cannot be read any more, but which the index still knows.

use super::{
    AviDemuxer,
    chunk::{Chunk, FourCc},
    index::{is_packet, stream_of},
    is_auxiliary, is_chunk_with_data,
};
use crate::{media::TrackKind, search::only_difference};

impl AviDemuxer<'_> {
    /// The chunk at this place as the index has it, when either the name or the size in its header is damaged. With both
    /// of them wrong its data is hardly any better.
    pub(super) fn hidden_chunk(&self, offset: usize) -> Option<Chunk> {
        const START: usize = 8;
        let entry = self.index.entries_from(offset as u64).first()?;
        if entry.offset != offset as u64 || !entry.is_packet {
            return None;
        }
        let stream = usize::from(entry.stream);
        let size = entry.size as usize;
        let id: FourCc = *self.data.get(offset..)?.first_chunk()?;
        let own_size = u32::from_le_bytes(*self.data.get(offset + id.len()..)?.first_chunk()?);
        let is_of_stream = stream_of(id) == Some(stream);
        let is_named = is_of_stream && is_chunk_with_data(id) && is_packet(id) && !self.is_misnamed(id);
        if is_named == (own_size == entry.size) {
            return None;
        }
        let is_damaged = if is_named {
            !self.leads_on(self.behind(&Chunk::of_size(offset, own_size as usize)))
        } else {
            !is_auxiliary(id)
                && (stream_of(id).is_none_or(|stream| stream >= self.streams.len()) || self.is_misnamed(id))
        };
        let next = self.behind(&Chunk::of_size(offset, size));
        let is_whole = next >= self.data.len() || self.is_believable(next);
        let start = offset + START;
        if !is_damaged || !is_whole || start + size > self.data.len() {
            return None;
        }
        let [kind, format] = match self.streams.get(stream)?.track.kind {
            TrackKind::Video(_) => *b"dc",
            _ => *b"wb",
        };
        Some(Chunk {
            id: [b'0' + entry.stream / 10, b'0' + entry.stream % 10, kind, format],
            list: None,
            offset,
            start,
            end: start + size,
        })
    }

    /// Whether the letters of a chunk are those of another kind of stream than its number, or nearly those of its own.
    fn is_misnamed(&self, id: FourCc) -> bool {
        const PICTURES: [&[u8]; 2] = [b"dc", b"db"];
        const SOUND: &[u8] = b"wb";
        let [_, _, letters @ ..] = &id;
        let Some(stream) = stream_of(id).and_then(|stream| self.streams.get(stream)) else {
            return false;
        };
        let is_near = |right: &[u8]| only_difference(right, letters).is_some();
        let is_of_pictures = PICTURES.contains(&letters.as_slice());
        match stream.track.kind {
            TrackKind::Video(_) => !is_of_pictures && (letters == SOUND || PICTURES.into_iter().any(is_near)),
            TrackKind::Audio { .. } => is_of_pictures || is_near(SOUND),
            TrackKind::Other => false,
        }
    }

    /// Whether a chunk may end here: in front of another one, of zeros that fill the file up, or at the end of the file.
    fn leads_on(&self, next: usize) -> bool {
        const NAME: usize = 4;
        match self.data.get(next..) {
            Some(rest) if !rest.is_empty() => self.is_believable(next) || rest.iter().take(NAME).all(|&byte| byte == 0),
            _ => next == self.data.len(),
        }
    }

    /// Counts the chunks between the place of damage and the one where reading goes on, so that everything behind them keeps
    /// its time. Only an index that is right about what follows is believed.
    pub(super) fn count_lost(&mut self, damage: usize) {
        let index = self.index.clone();
        let last = self.cursor.last_chunk.take();
        let until = self.cursor.position as u64;
        let is_right = index.entries_from(until).first().is_some_and(|entry| {
            let chunk = Chunk::read(self.data, entry.offset as usize);
            chunk.is_ok_and(|chunk| {
                chunk.len() == entry.size as usize && stream_of(chunk.id) == Some(usize::from(entry.stream))
            })
        });
        if !is_right {
            return;
        }
        let mut free = damage as u64;
        // the size of the chunk before may be what is wrong, and hide others
        if let Some((offset, size)) = last
            && let Some(entry) = index.entries_from(offset as u64).first()
            && entry.offset == offset as u64
        {
            free = free.min(self.behind(&Chunk::of_size(offset, entry.size as usize)) as u64);
            self.correct(entry.stream.into(), size, entry.size as usize);
        }
        for entry in index.entries_from(free) {
            if entry.offset >= until {
                break;
            }
            let end = self.behind(&Chunk::of_size(entry.offset as usize, entry.size as usize)) as u64;
            if entry.offset < free || end > until || !entry.is_packet {
                continue;
            }
            free = end;
            let stream = usize::from(entry.stream);
            let before = self.cursor.ticks.get(stream).copied();
            self.count(stream, entry.size as usize);
            let after = self.cursor.ticks.get(stream).copied();
            if let (Some(before), Some(after), Some(lost)) = (before, after, self.cursor.lost.get_mut(stream)) {
                *lost += after - before;
            }
        }
    }

    /// Counts a chunk again whose size was wrong.
    fn correct(&mut self, stream: usize, wrong: usize, right: usize) {
        let sample = self.streams.get(stream).map_or(0, |stream| stream.sample_size as usize);
        let ticks_of = |size: usize| size.checked_div(sample).unwrap_or(0) as i64;
        if let Some(ticks) = self.cursor.ticks.get_mut(stream) {
            *ticks += ticks_of(right) - ticks_of(wrong);
        }
    }
}

#[cfg(feature = "rewrite")]
pub(super) use silence::silence;

#[cfg(feature = "rewrite")]
mod silence {
    use crate::{containers::avi::Stream, media::TrackKind};

    /// Chunks that take as many ticks as were lost in front of a chunk with this data and in which nothing is to be heard,
    /// none when that is not known for the sound.
    pub(in crate::containers::avi) fn silence(stream: &Stream, ticks: i64, next: &[u8]) -> Vec<Vec<u8>> {
        const LEAST_BYTES: usize = 4096;
        let is_sound = matches!(stream.track.kind, TrackKind::Audio { .. });
        let Some(ticks) = usize::try_from(ticks).ok().filter(|&ticks| is_sound && ticks > 0) else {
            return Vec::new();
        };
        let sample = stream.sample_size as usize;
        if sample == 0 {
            return silent_frame(next).map_or_else(Vec::new, |frame| vec![frame; ticks]);
        }
        let most = (next.len().max(LEAST_BYTES) / sample).max(1);
        let mut chunks = Vec::new();
        let mut left = ticks;
        while left > 0 {
            let count = left.min(most);
            chunks.push(vec![stream.silence; count * sample]);
            left -= count;
        }
        chunks
    }

    /// A frame of MP3 like this one with nothing in it: all lengths and gains that follow the header are zero.
    fn silent_frame(frame: &[u8]) -> Option<Vec<u8>> {
        const SYNC: u8 = 0xE0;
        const LAYER: u8 = 0x06;
        const LAYER_3: u8 = 0x02;
        const HAS_NO_CHECKSUM: u8 = 1;
        let &[0xFF, second, third, fourth, ..] = frame else {
            return None;
        };
        if second & (SYNC | LAYER) != SYNC | LAYER_3 {
            return None;
        }
        let mut silent = vec![0; frame.len()];
        *silent.first_chunk_mut()? = [0xFF, second | HAS_NO_CHECKSUM, third, fourth];
        Some(silent)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_silent_frame_keeps_the_header() {
            assert_eq!(
                silent_frame(&[0xFF, 0xFA, 0x90, 0x64, 1, 2, 3]),
                Some(vec![0xFF, 0xFB, 0x90, 0x64, 0, 0, 0])
            );
            // AAC, and MP2
            assert_eq!(silent_frame(&[0xFF, 0xF1, 0x90, 0x64, 1]), None);
            assert_eq!(silent_frame(&[0xFF, 0xFD, 0x90, 0x64, 1]), None);
            assert_eq!(silent_frame(&[0xFF, 0xFB, 0x90]), None);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::{
        containers::Demuxer,
        error::Error,
        limits::{Cancel, Limits},
    };

    /// Times of the readable packets by their places.
    fn times(data: &[u8]) -> (BTreeMap<u64, (u32, Option<i64>)>, usize) {
        let mut demuxer = AviDemuxer::new(data, Limits::default(), &Cancel::default()).unwrap();
        let (mut found, mut errors) = (BTreeMap::new(), 0);
        loop {
            match demuxer.next_packet() {
                Ok(Some(packet)) => {
                    found.insert(packet.offset, (packet.track, packet.pts));
                }
                Ok(None) => return (found, errors),
                Err(Error::Cancelled) => panic!("cancelled"),
                Err(_) => errors += 1,
            }
        }
    }

    #[test]
    fn half_a_header_is_enough_where_the_index_has_the_rest() {
        let data = include_bytes!("../../../tests/corpus/avi/audio_mp3.avi");
        let (healthy, _) = times(data);
        for start in healthy.keys().map(|&start| start as usize) {
            let mut renamed = data.to_vec();
            renamed[start - 7] = 0xFF;
            let mut resized = data.to_vec();
            resized[start - 1] = 0x7F;
            for damaged in [renamed, resized] {
                assert_eq!(times(&damaged), (healthy.clone(), 1), "{start}");
            }
        }
    }

    #[test]
    fn packets_behind_damage_keep_their_times() {
        const LOST: usize = 5;
        for data in [
            &include_bytes!("../../../tests/corpus/avi/audio_mp3.avi")[..],
            include_bytes!("../../../tests/corpus/avi/audio_pcm.avi"),
        ] {
            let (healthy, errors) = times(data);
            assert_eq!(errors, 0);
            let places: Vec<usize> = healthy.keys().map(|&start| start as usize - 8).collect();
            let middle = places.len() / 2;
            // headers that nobody can read, and a size that is so wrong that it leads into nothing
            let mut wiped = data.to_vec();
            for &place in &places[middle..middle + LOST] {
                wiped[place..place + 8].fill(0xFF);
            }
            let mut swallowed = data.to_vec();
            let size = (places[middle + 2] - places[middle] + 1) as u32;
            swallowed[places[middle] + 4..places[middle] + 8].copy_from_slice(&size.to_le_bytes());
            for damaged in [wiped, swallowed] {
                let (left, errors) = times(&damaged);
                assert!(errors > 0);
                assert!(left.len() >= healthy.len() - LOST);
                for (place, packet) in &left {
                    assert_eq!(healthy.get(place), Some(packet));
                }
            }
        }
    }

    #[cfg(feature = "rewrite")]
    #[test]
    fn a_new_file_has_silence_where_sound_is_lost() {
        use crate::containers::rewrite::{Changes, Choice, Kept, Rewrite};

        for data in [
            &include_bytes!("../../../tests/corpus/avi/audio_mp3.avi")[..],
            include_bytes!("../../../tests/corpus/avi/audio_pcm.avi"),
        ] {
            let (healthy, _) = times(data);
            let sound: Vec<u64> = healthy
                .iter()
                .filter(|(_, (track, _))| *track == 1)
                .map(|(&start, _)| start)
                .collect();
            let lost = sound[sound.len() / 2] as usize;
            let mut damaged = data.to_vec();
            damaged[lost - 8..lost].fill(0xFF);
            let mut demuxer = AviDemuxer::new(&damaged, Limits::default(), &Cancel::default()).unwrap();
            let mut file = Vec::new();
            let keep_all = &mut |packet: &crate::media::Packet<'_>| {
                Choice::Keep(Kept {
                    key: packet.key,
                    ..Kept::default()
                })
            };
            let mut sink = |part: crate::containers::output::Output<'_>| {
                file.extend_from_slice(&part.to_bytes());
                Ok(())
            };
            demuxer.rewrite(keep_all, &Changes::default(), &mut sink).unwrap();
            let last_of = |packets: &BTreeMap<u64, (u32, Option<i64>)>, wanted: u32| {
                let of_track = packets.values().filter(|(track, _)| *track == wanted);
                of_track.map(|&(_, time)| time).max()
            };
            let (new, errors) = times(&file);
            assert_eq!(errors, 0);
            for track in 0..2 {
                assert_eq!(last_of(&new, track), last_of(&healthy, track));
            }
        }
    }
}
