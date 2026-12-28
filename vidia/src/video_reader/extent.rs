//! From the first picture to the last: records of live streams start at any time.

use std::ops::Range;

use super::VideoReader;
use crate::{error::Result, format::ContainerFormat};

/// Seconds of nothing at the start that are usual, as where the sound begins first or pictures are not decoded in their order.
pub(crate) const USUAL_DELAY: f64 = 1.0;

impl VideoReader<'_> {
    /// Seconds in which there is something to see. They begin at zero unless the first picture comes much later, as in a recording of a
    /// stream that had run for hours. Measured like [`duration`](Self::duration).
    pub fn extent(&mut self) -> Result<Range<f64>> {
        let start = self.first_shown()?.filter(|&start| start > USUAL_DELAY);
        let duration = self.duration()?;
        let Some(start) = start else { return Ok(0.0..duration) };
        let seconds = |duration: Option<std::time::Duration>| duration.map(|duration| duration.as_secs_f64());
        let end = match self.format {
            // it tells how long the pictures last, and for the whole file when the last one is over
            ContainerFormat::Mp4 => {
                let end = seconds(self.track.duration).map(|length| start + length);
                let shown = seconds(self.demuxer.info().duration).filter(|&shown| shown > start);
                [end, shown].into_iter().flatten().reduce(f64::min)
            }
            ContainerFormat::Flv => Some(start + duration),
            _ => Some(duration),
        };
        // some writers of the other formats tell the length alone as well
        Ok(start..end.filter(|&end| end > start).unwrap_or(start + duration))
    }

    /// Time of the first picture. What cannot be read there does not count as skipped yet.
    fn first_shown(&self) -> Result<Option<f64>> {
        /// Pictures decoded in front of the one shown first.
        const MOST_AHEAD: usize = 16;
        /// Those of other tracks lie between them.
        const MOST_PACKETS: usize = 1024;
        let mut demuxer = self.demuxer.boxed_clone();
        demuxer.rewind();
        let mut times = Vec::new();
        for _ in 0..MOST_PACKETS {
            self.cancel.check()?;
            let packet = match demuxer.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => break,
                Err(_) => continue,
            };
            if packet.track == self.track.id {
                times.push(packet.pts);
                if times.len() > MOST_AHEAD {
                    break;
                }
            }
        }
        Ok(times
            .into_iter()
            .flatten()
            .min()
            .map(|pts| self.track.time_base.seconds(pts)))
    }
}
