//! Where decoding has to start for a picture somewhere in the video.

use super::{VideoReader, display};
use crate::{
    codecs::{self, parameters},
    containers::Demuxer,
    error::Result,
    limits::Cancel,
    media::{Packet, Track, VideoCodec},
};

/// Whether a packet has no picture, but stands for one that was packed with an earlier one.
pub(crate) fn is_placeholder(track: &Track, packet: &Packet<'_>) -> bool {
    let codec = track.video().map(|video| video.codec);
    let test = codec.and_then(parameters::placeholder_test);
    test.is_some_and(|test| test(&packet.data))
}

/// When the picture of a key packet is really shown, for codecs whose leading pictures follow it at once. Of the times of
/// all these packets it has the last one, whichever of them the container gives to its packet. The demuxer stands behind the
/// key packet. `None` for other codecs and where a packet has no time.
pub(crate) fn time_behind_leading<'a>(
    key: &Packet<'_>,
    mut behind: Box<dyn Demuxer<'a> + Send + 'a>,
    track: &Track,
    cancel: &Cancel,
) -> Result<Option<i64>> {
    /// Those of other tracks lie between them.
    const MOST_PACKETS: usize = 256;
    let Some(codec) = track.video().map(|video| video.codec) else {
        return Ok(None);
    };
    let (Some(is_leading), Some(told)) = (parameters::leading_test(codec), key.pts) else {
        return Ok(None);
    };
    let holds_another = |data: &[u8]| parameters::packed_picture_test(codec).is_some_and(|test| test(data).is_some());
    let mut leading = usize::from(holds_another(&key.data));
    let mut times = vec![told];
    for _ in 0..MOST_PACKETS {
        cancel.check()?;
        // what cannot be read is reported when it is really its turn
        let Ok(Some(packet)) = behind.next_packet() else { break };
        if packet.track != track.id {
            continue;
        }
        if is_leading(&packet.data) {
            leading += 1;
        } else if !is_placeholder(track, &packet) {
            break;
        }
        let Some(pts) = packet.pts else { return Ok(None) };
        leading += usize::from(holds_another(&packet.data));
        times.push(pts);
    }
    times.sort_unstable();
    Ok(times.get(leading).copied())
}

impl VideoReader<'_> {
    /// Moves the demuxer to the last key frame shown at or before this time. The tables of some files name pictures that
    /// are predicted from others; then it is an earlier one, or the start of the file.
    pub(super) fn go_to_key(&mut self, seconds: f64) -> Result<()> {
        self.demuxer.seek(self.track.id, self.ticks(seconds))?;
        self.go_far_enough_back(seconds)?;
        if !self.begins_predicted()? {
            return Ok(());
        }
        let mut keys = self.key_times(seconds)?;
        // steps back that double, so that a file with many wrong ones does not take forever
        let mut step = 1;
        while let Some(&time) = keys.get(keys.len().saturating_sub(step)) {
            self.demuxer.seek(self.track.id, self.ticks(time))?;
            if !self.begins_predicted()? {
                return Ok(());
            }
            keys.truncate(keys.len().saturating_sub(step));
            step *= 2;
        }
        self.demuxer.rewind();
        Ok(())
    }

    /// Goes on to earlier key frames until the picture shown at this time comes behind the one that decoding starts with,
    /// and is complete.
    fn go_far_enough_back(&mut self, seconds: f64) -> Result<()> {
        /// So many key frames may lie between, even if all pictures are.
        const MOST_STEPS: usize = 16;
        let mut last = None;
        for _ in 0..MOST_STEPS {
            let told = match self.begins_before_leading(seconds)? {
                None => self.begins_incomplete(seconds)?,
                told => told,
            };
            let Some(told) = told.filter(|&told| last.replace(told) != Some(told)) else {
                break;
            };
            self.demuxer.seek(self.track.id, told.saturating_sub(1))?;
        }
        Ok(())
    }

    /// Where packets only tell when they are decoded, pictures may be shown between that and the time of the key frame.
    /// They are decoded from the key frame before; then this is the time that the container tells for the one here.
    fn begins_before_leading(&self, seconds: f64) -> Result<Option<i64>> {
        if self.display.is_none() {
            return self.begins_before_bidirectional(seconds);
        }
        let fork = self.demuxer.boxed_clone();
        let times = display::times_of_first(fork, &self.track, self.format, &self.cancel)?;
        let late = times.filter(|&(_, shown)| self.track.time_base.seconds(shown) > seconds);
        Ok(late.map(|(told, _)| told))
    }

    /// The same for codecs whose leading pictures follow the key frame at once.
    fn begins_before_bidirectional(&self, seconds: f64) -> Result<Option<i64>> {
        /// Those of other tracks lie between them.
        const MOST_PACKETS: usize = 256;
        let codec = self.track.video().map(|video| video.codec);
        if codec.and_then(parameters::leading_test).is_none() {
            return Ok(None);
        }
        let mut fork = self.demuxer.boxed_clone();
        for _ in 0..MOST_PACKETS {
            self.cancel.check()?;
            // what cannot be read is reported when it is really its turn
            let Ok(Some(key)) = fork.next_packet() else { break };
            if key.track != self.track.id {
                continue;
            }
            if is_placeholder(&self.track, &key) {
                return Ok(key.pts);
            }
            let shown = time_behind_leading(&key, fork, &self.track, &self.cancel)?;
            let is_late = shown.is_some_and(|shown| self.track.time_base.seconds(shown) > seconds);
            return Ok(key.pts.filter(|_| is_late));
        }
        Ok(None)
    }

    /// Streams of H.264 without key pictures renew a part of each picture, so that all is right only after some of them.
    /// When that is later than this time, this is the time of the packet here.
    fn begins_incomplete(&self, seconds: f64) -> Result<Option<i64>> {
        if self.track.video().is_none_or(|video| video.codec != VideoCodec::H264) {
            return Ok(None);
        }
        let mut fork = self.demuxer.boxed_clone();
        let mut first = None;
        let mut waiting = 0;
        loop {
            self.cancel.check()?;
            // what cannot be read is reported when it is really its turn
            let Ok(Some(packet)) = fork.next_packet() else {
                return Ok(first);
            };
            if packet.track != self.track.id {
                continue;
            }
            let Some(pts) = packet.pts else { return Ok(None) };
            if first.replace(first.unwrap_or(pts)).is_none() {
                waiting = codecs::pictures_until_recovery(&self.track, &packet);
            } else if self.track.time_base.seconds(pts) > seconds {
                return Ok(first);
            } else {
                waiting -= 1;
            }
            if waiting == 0 {
                return Ok(None);
            }
        }
    }

    /// Whether the first picture from here on is predicted from others.
    fn begins_predicted(&self) -> Result<bool> {
        /// Supplemental information and parameter sets may have packets of their own.
        const MOST_PACKETS: usize = 8;
        // the only codec that tells, others need no copy of the demuxer
        if self.track.video().is_none_or(|video| video.codec != VideoCodec::H264) {
            return Ok(false);
        }
        let mut fork = self.demuxer.boxed_clone();
        for _ in 0..MOST_PACKETS {
            self.cancel.check()?;
            // what cannot be read is reported when it is really its turn
            let Ok(Some(packet)) = fork.next_packet() else { break };
            if packet.track != self.track.id {
                continue;
            }
            if let Some(is_predicted) = codecs::is_predicted(&self.track, &packet) {
                return Ok(is_predicted);
            }
        }
        Ok(false)
    }
}
