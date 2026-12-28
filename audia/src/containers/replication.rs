//! Corrects the description of HE-AAC, which containers often describe as its core with half of the sample rate and maybe half of the channels.

use alloc::borrow::Cow;

use super::correction::SetOutput;
use crate::{
    codecs::aac::probe::{Probe, Start},
    error::Result,
    media::{Packet, Track, Trim},
};

/// Called when a file has been opened and nothing was read yet.
pub(super) fn correct_tracks(demuxer: &mut impl SetOutput) -> Result<()> {
    /// Of all tracks together, for files with other sound in front.
    const MOST_PACKETS: usize = 256;
    for index in 0..demuxer.tracks().len() {
        let Some(track) = demuxer.tracks().get(index).cloned() else {
            continue;
        };
        let mut probe = match Probe::start(&track) {
            Start::Plain => continue,
            Start::Known(rate, channels) => {
                demuxer.set_output(index, rate, channels);
                continue;
            }
            Start::Open(probe) => probe,
        };
        for _ in 0..MOST_PACKETS {
            match demuxer.next_packet() {
                Ok(Some(packet)) if packet.track != track.id => {}
                // What a second stream is does not matter here.
                Ok(Some(packet)) if packet.new_track.is_some() => break,
                Ok(Some(packet)) => {
                    if !probe.look(&packet) {
                        break;
                    }
                }
                Ok(None) => break,
                // It is found again when the file is read.
                Err(error) if error.is_damage() => {}
                Err(error) => return Err(error),
            }
        }
        demuxer.seek(track.id, i64::MIN)?;
        if let Some((rate, channels)) = probe.finish(&track) {
            demuxer.set_output(index, rate, channels);
        }
    }
    Ok(())
}

/// Corrects a track of which one frame is known, in a file that joins several streams. A damaged frame is taken for one like those `before`.
pub(super) fn correct(track: &mut Track, frame: &[u8], before: &Track) {
    let Start::Open(mut probe) = Probe::start(track) else {
        return;
    };
    probe.look(&Packet {
        track: track.id,
        offset: 0,
        time: None,
        duration: None,
        trim: Trim::default(),
        new_track: None,
        data: Cow::Borrowed(frame),
    });
    if !probe.has_seen_sound() {
        if before.sample_rate == track.sample_rate.saturating_mul(2) {
            track.sample_rate = before.sample_rate;
        }
    } else if let Some((sample_rate, channels)) = probe.finish(track) {
        (track.sample_rate, track.channels) = (sample_rate, channels);
    }
}
