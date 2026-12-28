//! The table of times (`Cues`), by which a seek in a long film comes near its place without walking over everything in front of it.
//!
//! Times in the file are rounded, and exact ones are counted from its start. Behind a jump that is only possible when all packets last equally long: then the rounded time tells which one it is.

use alloc::{collections::VecDeque, vec::Vec};

use super::{
    Clock, MatroskaDemuxer, Step, Stream, Walk, checksums,
    ebml::Element,
    ids::{CLUSTER, CUE_CLUSTER_POSITION, CUE_POINT, CUE_TIME, CUE_TRACK_POSITIONS, CUES, SEEK_HEAD},
};
use crate::{control::Cancel, error::Result};

/// A walk over less than this is fast enough.
pub(super) const FAR_BYTES: u64 = 1 << 26;
/// The table mostly leads to pictures, and the sound for the same time may stand in front of them.
const MARGIN_NANOSECONDS: i128 = 2_000_000_000;

/// The cluster in which something begins at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Cue {
    ticks: u64,
    cluster: u64,
}

/// Damage in the table or behind it only means that it is of no use.
fn unless_damaged<T>(result: Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.is_damage() => Ok(None),
        Err(error) => Err(error),
    }
}

/// The identifier and the body of the first element, and what is behind it.
fn split(data: &[u8]) -> Option<(u32, &[u8], &[u8])> {
    let element = Element::parse(data, 0)?;
    let (whole, behind) = data.split_at_checked(usize::try_from(element.end()?).ok()?)?;
    Some((element.id, whole.get(element.body as usize..)?, behind))
}

fn number(body: &[u8]) -> Option<u64> {
    let is_short = body.len() <= size_of::<u64>();
    is_short.then(|| body.iter().fold(0, |value, &byte| value << 8 | u64::from(byte)))
}

/// The body of the first element of a kind.
fn find(mut data: &[u8], id: u32) -> Option<&[u8]> {
    loop {
        let (found, body, behind) = split(data)?;
        if found == id {
            return Some(body);
        }
        data = behind;
    }
}

fn parse_point(point: &[u8], segment: u64) -> Option<Cue> {
    let place = find(find(point, CUE_TRACK_POSITIONS)?, CUE_CLUSTER_POSITION)?;
    Some(Cue {
        ticks: number(find(point, CUE_TIME)?)?,
        cluster: segment.checked_add(number(place)?)?,
    })
}

/// Nothing when the times are in no order.
fn parse(mut data: &[u8], segment: u64, cancel: &Cancel) -> Result<Vec<Cue>> {
    let mut cues = Vec::new();
    let mut step = 0;
    while let Some((id, body, behind)) = split(data) {
        cancel.check_step(step)?;
        step += 1;
        if id == CUE_POINT {
            cues.extend(parse_point(body, segment));
        }
        data = behind;
    }
    if !cues.is_sorted_by_key(|cue| cue.ticks) {
        cues.clear();
    }
    Ok(cues)
}

impl Stream {
    /// The start of the packet that a rounded time belongs to, when each one lasts `step` samples.
    fn on_grid(&self, told: i64, step: i64, scale: u64) -> Option<i64> {
        let origin = self.origin?;
        let rounding = self.samples(2 * i128::from(scale)).saturating_add(1);
        // Otherwise a time could belong to a neighbour as well.
        if rounding.checked_mul(4)? > step {
            return None;
        }
        let count = told.checked_sub(origin)?.checked_add(step / 2)?.div_euclid(step);
        let start = origin.checked_add(count.checked_mul(step)?)?;
        (start.abs_diff(told) <= rounding.unsigned_abs()).then_some(start)
    }
}

impl MatroskaDemuxer<'_> {
    fn read_cues(&mut self) -> Result<Vec<Cue>> {
        let cancel = self.input.control().cancel.clone();
        let mut places = Vec::new();
        for element in &self.head.elements {
            match element.id {
                CUES => places.push(element.start),
                SEEK_HEAD => {
                    let told = unless_damaged(element.places(&mut self.input, self.segment, self.end))?;
                    places.extend(told.unwrap_or_default());
                }
                _ => {}
            }
        }
        for place in places.into_iter().filter(|&place| place < self.end) {
            let element = unless_damaged(Element::read(&mut self.input, place..self.end))?.flatten();
            let Some(table) = element.filter(|element| element.id == CUES) else {
                continue;
            };
            let Some(end) = table.end().filter(|&end| end <= self.end) else {
                continue;
            };
            if checksums::is_right(&mut self.input, table, end)? == Some(false) {
                continue;
            }
            if let Some(data) = unless_damaged(table.bytes(&mut self.input))? {
                return parse(data, self.segment, &cancel);
            }
        }
        Ok(Vec::new())
    }

    /// The last cluster that the table names well in front of a place in a track.
    fn cluster_before(&mut self, wanted: usize, target: i64) -> Result<Option<u64>> {
        let cues = match self.cues.take() {
            Some(cues) => cues,
            None => self.read_cues()?,
        };
        let cues = self.cues.insert(cues);
        let Some(stream) = self.streams.get(wanted) else {
            return Ok(None);
        };
        let nanoseconds = i128::from(target) * super::NANOSECONDS / i128::from(stream.sample_rate.max(1));
        let latest = nanoseconds - MARGIN_NANOSECONDS;
        let scale = i128::from(self.scale);
        let count = cues.partition_point(|cue| i128::from(cue.ticks) * scale <= latest);
        Ok(count
            .checked_sub(1)
            .and_then(|index| cues.get(index))
            .map(|cue| cue.cluster))
    }

    /// Reads on until all tracks have begun, which tells where their times count from. Returns the length of all packets of a track up to there when it is always the same.
    fn survey(&mut self, wanted: usize) -> Result<Option<i64>> {
        const MOST_PACKETS: usize = 1 << 12;
        const ENOUGH: usize = 8;
        let mut seen = 0;
        for _ in 0..MOST_PACKETS {
            let Some(Some(placed)) = unless_damaged(self.advance())? else {
                return Ok(None);
            };
            seen += usize::from(placed.frame.stream == wanted);
            if seen >= ENOUGH && self.streams.iter().all(|stream| stream.origin.is_some()) {
                let clock = self.walk.clocks.get(wanted);
                // A first packet without sound would move all others.
                let clock = clock.filter(|clock| !clock.timing.needs_two_packets());
                return Ok(clock.and_then(Clock::step));
            }
        }
        Ok(None)
    }

    /// Time of the first packet of a track behind the start of a cluster, as the file tells it.
    fn first_time(&mut self, wanted: usize) -> Result<Option<i128>> {
        let from = self.walk.position;
        loop {
            if let Some(first) = self.walk.frames.iter().find(|frame| frame.stream == wanted) {
                return Ok(first.told);
            }
            self.walk.frames.clear();
            if self.walk.position.saturating_sub(from) > FAR_BYTES {
                return Ok(None);
            }
            match unless_damaged(self.step())? {
                None | Some(Step::End) => return Ok(None),
                Some(_) => {}
            }
        }
    }

    /// A walk that begins at or in front of a place in a track that is far behind the current one, `None` when the way there has to be counted. The current walk is left somewhere.
    pub(super) fn walk_near(&mut self, wanted: usize, target: i64) -> Result<Option<Walk>> {
        // The table is mostly at the end, from where a stream does not come back.
        if self.is_stream {
            return Ok(None);
        }
        // The checksums of clusters with nothing but sound are compared on the way.
        if self.is_only_sound || self.end.saturating_sub(self.walk.position) <= self.far {
            return Ok(None);
        }
        let from = self.walk.position.saturating_add(self.far);
        let cluster = self.cluster_before(wanted, target)?;
        let Some(cluster) = cluster.filter(|cluster| (from..self.end).contains(cluster)) else {
            return Ok(None);
        };
        let element = unless_damaged(Element::read(&mut self.input, cluster..self.end))?.flatten();
        if element.is_none_or(|element| element.id != CLUSTER) {
            return Ok(None);
        }
        let Some(step) = self.survey(wanted)? else {
            return Ok(None);
        };
        let mut near = Walk {
            position: cluster,
            cluster_end: None,
            told_end: None,
            last: None,
            cluster_time: 0,
            frames: VecDeque::new(),
            is_counted: false,
            ..self.walk.clone()
        };
        for clock in &mut near.clocks {
            clock.next = None;
            clock.told = None;
            clock.timing.reset();
            clock.is_new = true;
        }
        self.walk = near.clone();
        let Some(told) = self.first_time(wanted)? else {
            return Ok(None);
        };
        let start = self
            .streams
            .get(wanted)
            .and_then(|stream| stream.on_grid(stream.samples(told), step, self.scale));
        let (Some(start), Some(clock)) = (start.filter(|&start| start <= target), near.clocks.get_mut(wanted)) else {
            return Ok(None);
        };
        clock.next = Some(start);
        Ok(Some(near))
    }
}

#[cfg(all(test, feature = "opus", feature = "repair"))]
mod tests {
    use alloc::boxed::Box;

    use super::*;
    use crate::{
        containers::{
            Demuxer,
            matroska::{
                encode::{element, header, uint},
                ids::{
                    AUDIO, CHANNELS, CODEC, CODEC_DELAY, CODEC_PRIVATE, CUE_TRACK, DOC_TYPE, EBML, INFO, SAMPLE_RATE,
                    SEEK, SEEK_ID, SEEK_POSITION, SEGMENT, SIMPLE_BLOCK, TIMESTAMP, TIMESTAMP_SCALE, TRACK,
                    TRACK_NUMBER, TRACK_TYPE, TRACKS,
                },
            },
        },
        control::Control,
        input::Input,
    };

    const SECONDS: u64 = 40;
    const PACKETS_IN_SECOND: u64 = 50;
    const PACKET_SAMPLES: i64 = 960;
    const DELAY: i64 = 312;

    fn block(track: u8, ticks: u64, data: &[u8]) -> Vec<u8> {
        let [high, low] = (ticks as u16).to_be_bytes();
        element(
            SIMPLE_BLOCK,
            &[[0x80 | track, high, low, 0x80].as_slice(), data].concat(),
        )
    }

    /// Opus next to pictures, with a cluster for every second and times that are off by up to a millisecond. One second has no sound when wanted, and the table can lead a bit behind each cluster.
    fn film(silent_second: Option<u64>, shift: u64) -> Vec<u8> {
        let seek_head = |place: u64| {
            let entry = [
                element(SEEK_ID, &CUES.to_be_bytes()),
                element(SEEK_POSITION, &place.to_be_bytes()),
            ];
            element(SEEK_HEAD, &element(SEEK, &entry.concat()))
        };
        let video = [uint(TRACK_NUMBER, 1), uint(TRACK_TYPE, 1), element(CODEC, b"V_TEST")];
        let audio = [element(SAMPLE_RATE, &48_000_f64.to_be_bytes()), uint(CHANNELS, 2)];
        let sound = [
            uint(TRACK_NUMBER, 2),
            uint(TRACK_TYPE, 2),
            element(CODEC, b"A_OPUS"),
            element(CODEC_PRIVATE, b"OpusHead\x01\x02\x38\x01\x80\xbb\0\0\0\0\0"),
            uint(CODEC_DELAY, 6_500_000),
            element(AUDIO, &audio.concat()),
        ];
        let tracks = [element(TRACK, &video.concat()), element(TRACK, &sound.concat())];
        let mut body = [
            seek_head(0),
            element(INFO, &uint(TIMESTAMP_SCALE, 1_000_000)),
            element(TRACKS, &tracks.concat()),
        ]
        .concat();
        let mut cues = Vec::new();
        for second in 0..SECONDS {
            let start = second * 1000;
            let place = [
                uint(CUE_TRACK, 1),
                uint(CUE_CLUSTER_POSITION, body.len() as u64 + shift),
            ];
            let point = [uint(CUE_TIME, start), element(CUE_TRACK_POSITIONS, &place.concat())];
            cues.extend(element(CUE_POINT, &point.concat()));
            let mut cluster = uint(TIMESTAMP, start);
            cluster.extend(block(1, 0, &[1; 300]));
            for index in (0..PACKETS_IN_SECOND).filter(|_| silent_second != Some(second)) {
                let ticks = index * 1000 / PACKETS_IN_SECOND + index % 2;
                cluster.extend(block(2, ticks, &[0xfc, second as u8, index as u8]));
            }
            body.extend(element(CLUSTER, &cluster));
        }
        let table = seek_head(body.len() as u64);
        body.splice(..table.len(), table);
        body.extend(element(CUES, &cues));
        let mut file = element(EBML, &element(DOC_TYPE, b"matroska"));
        file.extend(header(SEGMENT, body.len() as u64));
        file.extend(body);
        file
    }

    #[expect(clippy::unwrap_used, reason = "only tests call it")]
    fn open(file: &[u8], far: u64) -> MatroskaDemuxer<'_> {
        let input = Input::new(Box::new(file), Control::default());
        let mut demuxer = MatroskaDemuxer::open(input, 0).unwrap();
        demuxer.far = far;
        demuxer
    }

    #[test]
    fn a_jump_finds_the_same_packets_as_the_whole_way() {
        for silent_second in [None, Some(20)] {
            let file = film(silent_second, 0);
            let mut slow = open(&file, u64::MAX);
            let mut quick = open(&file, 0);
            for (second, jumps) in [
                (30, true),
                (1, false),
                (39, true),
                (12, true),
                (22, true),
                (25, true),
                (0, false),
            ] {
                let time = second * 48_000 + 7;
                slow.seek(0, time).unwrap();
                quick.seek(0, time).unwrap();
                assert!(slow.walk.is_counted);
                assert_eq!(quick.walk.is_counted, !jumps, "{second} s");
                for _ in 0..3 {
                    let expected = slow.next_packet().unwrap().map(|packet| (packet.time, packet.offset));
                    let found = quick.next_packet().unwrap().map(|packet| (packet.time, packet.offset));
                    assert_eq!(found, expected, "{second} s");
                    let (found, _) = found.unwrap();
                    assert_eq!((found.unwrap() + DELAY) % PACKET_SAMPLES, 0, "{second} s");
                }
            }
        }
    }

    #[test]
    fn a_senseless_table_is_not_used() {
        let file = film(None, 1);
        let mut demuxer = open(&file, 0);
        demuxer.seek(0, 30 * 48_000).unwrap();
        assert!(demuxer.walk.is_counted);
        let time = demuxer.next_packet().unwrap().unwrap().time.unwrap();
        assert!((30 * 48_000 - PACKET_SAMPLES..=30 * 48_000).contains(&time));
    }
}
