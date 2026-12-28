//! Files that begin before zero.

use super::MkvDemuxer;

/// Pictures looked at for the earliest one: no codec shows a picture before more than this many others that are stored in
/// front of it.
const MOST_REORDERED: usize = 16;
/// Seconds that a file may begin before zero. More than that is a damaged time, not the habit of a program.
const EARLIEST_START: f64 = 1.0;
/// Blocks of a cluster with a later time than this cannot be before zero.
const LATEST_CLUSTER: i64 = -(i16::MIN as i64);

impl MkvDemuxer<'_> {
    /// Ticks from the first picture to zero in files of old programs that put it before the start of the segment.
    pub(super) fn time_before_zero(&mut self) -> i64 {
        let video = self.tracks.iter().position(|track| track.info.video().is_some());
        let Some((index, track)) = video.and_then(|index| Some((index, self.tracks.get(index)?))) else {
            return 0;
        };
        let base = track.info.time_base;
        self.selected = Some(index);
        let mut earliest = 0;
        let mut seen = 0;
        while seen < MOST_REORDERED && self.cursor.position < self.data.len() && !self.cancel.is_cancelled() {
            let step = match self.cursor.cluster {
                Some(cluster) if cluster.time > LATEST_CLUSTER => break,
                Some(cluster) => self.step_cluster(cluster),
                None => self.step_top_level(),
            };
            // damage is told when the packets are read
            if step.is_err() {
                break;
            }
            for frame in self.cursor.frames.drain(..) {
                earliest = frame.pts.min(earliest);
                seen += 1;
            }
        }
        let is_habit = -base.seconds(earliest) <= EARLIEST_START;
        if is_habit { -earliest } else { 0 }
    }

    /// Seconds that chapters move with the pictures.
    #[cfg(feature = "rewrite")]
    pub(super) fn seconds_moved(&self) -> f64 {
        let base = self.tracks.first().map(|track| track.info.time_base);
        base.map_or(0.0, |base| base.seconds(self.moved_by))
    }
}

#[cfg(test)]
#[cfg(feature = "rewrite")]
mod tests {
    use super::super::{
        MkvDemuxer,
        element::id,
        writer::{DEFAULT_HEADER, write_element, write_unsigned},
    };
    use crate::{Cancel, Limits, containers::Demuxer};

    const VIDEO: u8 = 1;
    const SOUND: u8 = 2;

    /// Blocks of the first cluster, which starts at zero, with their tracks and times.
    fn file(blocks: &[(u8, i16)]) -> Vec<u8> {
        let mut tracks = Vec::new();
        for (number, codec) in [(VIDEO, &b"V_VP8"[..]), (SOUND, b"A_OPUS")] {
            let mut entry = Vec::new();
            write_unsigned(&mut entry, id::TRACK_NUMBER, number.into());
            write_unsigned(&mut entry, id::TRACK_TYPE, number.into());
            write_element(&mut entry, id::CODEC_ID, codec);
            write_element(&mut tracks, id::TRACK_ENTRY, &entry);
        }
        let mut cluster = Vec::new();
        write_unsigned(&mut cluster, id::TIMESTAMP, 0);
        for &(track, time) in blocks {
            let [high, low] = time.to_be_bytes();
            write_element(&mut cluster, id::SIMPLE_BLOCK, &[0x80 | track, high, low, 0x80, track]);
        }
        let mut segment = Vec::new();
        write_element(&mut segment, id::TRACKS, &tracks);
        write_element(&mut segment, id::CLUSTER, &cluster);
        let mut file = DEFAULT_HEADER.to_vec();
        write_element(&mut file, id::SEGMENT, &segment);
        file
    }

    fn times(blocks: &[(u8, i16)]) -> Vec<i64> {
        let file = file(blocks);
        let mut demuxer = MkvDemuxer::new(&file, Limits::default(), &Cancel::default()).unwrap();
        let mut times = Vec::new();
        while let Some(packet) = demuxer.next_packet().unwrap() {
            times.push(packet.pts.unwrap());
        }
        times
    }

    #[test]
    fn a_video_that_begins_before_zero_moves_the_file() {
        let blocks = [(SOUND, -10), (VIDEO, -40), (VIDEO, 40), (VIDEO, -80), (SOUND, 20)];
        assert_eq!(times(&blocks), [70, 40, 120, 0, 100]);
    }

    #[test]
    fn sound_before_zero_and_damaged_times_move_nothing() {
        assert_eq!(times(&[(SOUND, -10), (VIDEO, 0)]), [-10, 0]);
        assert_eq!(times(&[(VIDEO, 0), (VIDEO, -20_000), (VIDEO, 80)]), [0, -20_000, 80]);
    }

    #[test]
    fn seeking_goes_by_the_moved_times() {
        let file = file(&[(VIDEO, -80), (VIDEO, -40), (VIDEO, 0)]);
        let mut demuxer = MkvDemuxer::new(&file, Limits::default(), &Cancel::default()).unwrap();
        demuxer.seek(VIDEO.into(), 50).unwrap();
        assert_eq!(demuxer.next_packet().unwrap().unwrap().pts, Some(40));
    }
}
