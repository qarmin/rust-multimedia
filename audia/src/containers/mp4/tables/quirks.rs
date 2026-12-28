//! Tables that `GStreamer` writes in its own way.

use alloc::{vec, vec::Vec};

use super::{Run, SampleTable, Sizes};

impl SampleTable {
    /// Makes one sample of every frame of `bytes` where the table counts whole buffers of uncompressed sound. Returns whether it does.
    pub(in super::super) fn split_buffers(&mut self, bytes: u32) -> bool {
        let bytes = u64::from(bytes);
        let total = self.bytes();
        let is_split = bytes > 0
            && !self.goes_back
            && total / bytes > self.samples
            && total.is_multiple_of(bytes)
            && i64::try_from(total / bytes) == Ok(self.end);
        if !is_split {
            return false;
        }
        let mut first = 0;
        let firsts: Vec<_> = self
            .spans()
            .map(|(chunk, end)| {
                let start = first;
                first += self.bytes_up_to(chunk, end) / bytes;
                start
            })
            .collect();
        for (chunk, first) in self.chunks.iter_mut().zip(firsts) {
            chunk.first = first;
        }
        self.samples = first;
        self.sizes = Sizes::Fixed(bytes as u32);
        self.runs = vec![Run {
            first: 0,
            time: 0,
            duration: 1,
        }];
        true
    }

    /// Gives the first packets of Opus the length of the others when the table leaves out the `delay` that a decoder drops. Returns whether it does. More than one is shorter only when the delay is longer than a packet.
    pub(in super::super) fn add_delay(&mut self, delay: i64) -> bool {
        const MOST_SHORTER: usize = 2;
        let is_whole = |count: usize| {
            let usual = self.runs.get(count)?;
            let missing: i64 = self
                .runs
                .array_windows()
                .take(count)
                .map(|[run, next]| {
                    (next.first - run.first) as i64 * (i64::from(usual.duration) - i64::from(run.duration))
                })
                .sum();
            let are_shorter = self.runs.iter().take(count).all(|run| run.duration < usual.duration);
            (missing == delay && are_shorter).then_some((count, usual.duration))
        };
        let Some((count, duration)) = (1..=MOST_SHORTER).find_map(is_whole).filter(|_| delay > 0) else {
            return false;
        };
        self.runs.drain(1..=count);
        if let Some(first) = self.runs.first_mut() {
            first.duration = duration;
        }
        for run in self.runs.iter_mut().skip(1) {
            run.time = run.time.saturating_add(delay);
        }
        self.end = self.end.saturating_add(delay);
        true
    }

    /// Whether more than the last sample lies behind `end`.
    pub(in super::super) fn goes_on_behind(&self, end: i64) -> bool {
        let last = self.runs.last().map_or(0, |run| run.duration);
        self.end.saturating_sub(end) > i64::from(last)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bytes::ByteReader, control::Cancel, media::Endian};

    fn table(samples: u32, bytes: u32, times: &[u32]) -> SampleTable {
        let fields = |numbers: &[u32]| -> Vec<u8> { numbers.iter().flat_map(|number| number.to_be_bytes()).collect() };
        let mut table = SampleTable::default();
        let cancel = Cancel::default();
        let sizes = fields(&[0, bytes, samples]);
        table
            .read_sizes(&mut ByteReader::new(&sizes, 0, Endian::Big, "a table"), false, &cancel)
            .unwrap();
        table
            .read_times(&mut ByteReader::new(&fields(times), 0, Endian::Big, "a table"), &cancel)
            .unwrap();
        let groups = fields(&[0, 1, 1, 2, 1]);
        table
            .read_chunks(
                &mut ByteReader::new(&groups, 0, Endian::Big, "a table"),
                &[100, 9000],
                &cancel,
            )
            .unwrap();
        table
    }

    #[test]
    fn buffers_become_samples() {
        let mut buffers = table(4, 3840, &[0, 1, 4, 960]);
        assert!(buffers.split_buffers(4));
        assert_eq!((buffers.samples(), buffers.end()), (3840, 3840));
        let piece = buffers.next(&mut buffers.at(1921), 1).unwrap();
        assert_eq!((piece.offset, piece.bytes, piece.time), (9004, 4, 1921));

        // the usual way, and one whose times do not fit
        assert!(!table(4, 4, &[0, 1, 4, 1]).split_buffers(4));
        assert!(!table(4, 3840, &[0, 1, 4, 1024]).split_buffers(4));
    }

    #[test]
    fn the_first_packet_gets_its_delay_back() {
        let mut packets = table(4, 100, &[0, 2, 1, 648, 3, 960]);
        assert!(packets.add_delay(312));
        assert_eq!(packets.end(), 3840);
        assert_eq!(packets.next(&mut packets.at(1), 1).unwrap().time, 960);
        assert!(!packets.add_delay(312));

        // packets of 5 ms are shorter than the delay
        let mut packets = table(5, 100, &[0, 3, 1, 0, 1, 168, 3, 240]);
        assert!(packets.add_delay(312));
        assert_eq!(packets.end(), 1200);
        assert_eq!(packets.next(&mut packets.at(1), 1).unwrap().time, 240);
    }
}
