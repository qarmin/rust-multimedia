//! Corrects descriptions of the sound that containers often get wrong, by looking at the first packets.

use super::Demuxer;
#[cfg(feature = "ac3")]
use crate::codecs::ac3;
#[cfg(feature = "mp3")]
use crate::codecs::mpeg::header::{FrameHeader, Layer};
#[cfg(any(feature = "mp4", feature = "ac3", feature = "mp3", feature = "truehd"))]
use crate::media::Codec;
#[cfg(any(feature = "ac3", feature = "mp3", feature = "truehd"))]
use crate::media::Packet;
#[cfg(all(feature = "mp3", any(feature = "mp4", feature = "caf")))]
use crate::media::TimeBase;
#[cfg(any(feature = "mp4", all(feature = "mp3", feature = "caf")))]
use crate::media::Track;
use crate::{error::Result, samples::Channels};

pub(super) trait SetOutput: Demuxer {
    /// Changes the sample rate and the channels of the track with this place in the list. Times keep their unit.
    fn set_output(&mut self, index: usize, sample_rate: u32, channels: Channels);

    /// The same for MPEG audio of which all frames are like this one. Times that count samples get the unit of these samples.
    #[cfg(feature = "mp3")]
    fn set_frames(&mut self, index: usize, frame: FrameHeader) {
        self.set_output(index, frame.sample_rate(), frame.channels());
    }

    /// Changes the layer of MPEG audio when the container has one name for all of them. Tells whether it did.
    #[cfg(feature = "mp3")]
    fn set_layer(&mut self, _index: usize, _codec: Codec) -> bool {
        false
    }
}

/// The unit of the times of a track whose packets last `packet_ticks` and hold a frame each, `None` when the times fit neither the rate of the container nor that of the frames.
#[cfg(all(feature = "mp3", any(feature = "mp4", feature = "caf")))]
pub(super) fn unit_of_frames(track: &Track, packet_ticks: u64, frame: FrameHeader) -> Option<TimeBase> {
    let (samples, rate) = (frame.samples(), frame.sample_rate());
    if track.time_base == TimeBase::of_samples(track.sample_rate) && packet_ticks == u64::from(samples) {
        return Some(TimeBase::of_samples(rate));
    }
    let ticks = track.time_base.ticks_of_samples(samples.into(), rate);
    (ticks.unsigned_abs().abs_diff(packet_ticks) <= 1).then_some(track.time_base)
}

/// Called when a file has been opened and nothing was read yet.
pub(super) fn correct_tracks(demuxer: &mut impl SetOutput) -> Result<()> {
    #[cfg(feature = "aac")]
    super::replication::correct_tracks(demuxer)?;
    #[cfg(any(feature = "ac3", feature = "truehd"))]
    correct_surround(demuxer)?;
    #[cfg(feature = "mp3")]
    correct_mpeg(demuxer)?;
    Ok(())
}

/// The rate and channels that a packet of a codec of Dolby tells itself.
#[cfg(any(feature = "ac3", feature = "truehd"))]
fn told_by(codec: Codec, packet: &[u8]) -> Option<(u32, Channels)> {
    match codec {
        #[cfg(feature = "ac3")]
        Codec::Ac3 | Codec::Eac3 => {
            let group = ac3::header::Group::parse(packet)?;
            Some((group.first.sample_rate, group.channels()))
        }
        #[cfg(feature = "truehd")]
        Codec::TrueHd | Codec::Mlp => {
            let sync = crate::codecs::truehd::MajorSync::parse(packet)?;
            Some((sync.sample_rate, sync.channels()))
        }
        _ => None,
    }
}

#[cfg(any(feature = "ac3", feature = "truehd"))]
const fn is_surround(codec: Codec) -> bool {
    match codec {
        #[cfg(feature = "ac3")]
        Codec::Ac3 | Codec::Eac3 => true,
        #[cfg(feature = "truehd")]
        Codec::TrueHd | Codec::Mlp => true,
        _ => false,
    }
}

/// Corrects a description that begins in the middle of a track by its first frame. A damaged frame of AAC is taken for one like those `before`.
#[cfg(feature = "mp4")]
#[cfg_attr(
    not(feature = "aac"),
    expect(unused_variables, reason = "only AAC compares with the sound before")
)]
pub(super) fn correct_by_frame(track: &mut Track, frame: &[u8], before: &Track) {
    match track.codec {
        #[cfg(feature = "aac")]
        Codec::Aac => super::replication::correct(track, frame, before),
        #[cfg(feature = "mp3")]
        Codec::Mp1 | Codec::Mp2 | Codec::Mp3 => {
            if let Some(header) = FrameHeader::parse(frame) {
                (track.sample_rate, track.channels) = (header.sample_rate(), header.channels());
            }
        }
        #[cfg(any(feature = "ac3", feature = "truehd"))]
        codec => {
            if let Some((sample_rate, channels)) = told_by(codec, frame) {
                (track.sample_rate, track.channels) = (sample_rate, channels);
            }
        }
        #[cfg(not(any(feature = "ac3", feature = "truehd")))]
        _ => {}
    }
}

/// Tables of MP4 say two channels for all AC-3, and those of E-AC-3 may forget the frames with more channels. TrueHD is described in only some of its packets.
#[cfg(any(feature = "ac3", feature = "truehd"))]
fn correct_surround(demuxer: &mut impl SetOutput) -> Result<()> {
    /// Of all tracks together, for files with other sound in front.
    const MOST_PACKETS: usize = 256;
    for index in 0..demuxer.tracks().len() {
        let Some(track) = demuxer.tracks().get(index) else {
            continue;
        };
        if !is_surround(track.codec) {
            continue;
        }
        let (id, codec) = (track.id, track.codec);
        let mut found = None;
        for _ in 0..MOST_PACKETS {
            match demuxer.next_packet() {
                Ok(Some(Packet { track, data, .. })) if track == id => {
                    found = told_by(codec, &data);
                    if found.is_some() {
                        break;
                    }
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                // It is found again when the file is read.
                Err(error) if error.is_damage() => {}
                Err(error) => return Err(error),
            }
        }
        demuxer.seek(id, i64::MIN)?;
        if let Some((sample_rate, channels)) = found {
            demuxer.set_output(index, sample_rate, channels);
        }
    }
    Ok(())
}

#[cfg(feature = "mp3")]
const fn codec_of(layer: Layer) -> Codec {
    match layer {
        Layer::I => Codec::Mp1,
        Layer::II => Codec::Mp2,
        Layer::III => Codec::Mp3,
    }
}

/// Some programs write a sample rate into the container that is not that of the frames, and MP4 does not tell the layer.
#[cfg(feature = "mp3")]
fn correct_mpeg(demuxer: &mut impl SetOutput) -> Result<()> {
    /// Of all tracks together, for files with other sound in front.
    const MOST_PACKETS: usize = 256;
    /// One frame may be damaged, so several have to agree on another rate.
    const FRAMES: usize = 8;
    for index in 0..demuxer.tracks().len() {
        let Some(track) = demuxer.tracks().get(index) else {
            continue;
        };
        if !matches!(track.codec, Codec::Mp1 | Codec::Mp2 | Codec::Mp3) {
            continue;
        }
        let (id, told_codec, told_rate) = (track.id, track.codec, track.sample_rate);
        let mut seen = 0;
        let mut found: Option<(FrameHeader, usize)> = None;
        for _ in 0..MOST_PACKETS {
            match demuxer.next_packet() {
                Ok(Some(Packet { track, data, .. })) if track == id => {
                    seen += 1;
                    let header = FrameHeader::parse(&data);
                    if header
                        .is_some_and(|header| codec_of(header.layer) == told_codec && header.sample_rate() == told_rate)
                    {
                        found = None;
                        break;
                    }
                    if let Some(header) = header {
                        found = match found {
                            Some((first, count)) if first.is_same_stream(header) => Some((first, count + 1)),
                            None => Some((header, 1)),
                            other => other,
                        };
                    }
                    if seen >= FRAMES {
                        break;
                    }
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                // It is found again when the file is read.
                Err(error) if error.is_damage() => {}
                Err(error) => return Err(error),
            }
        }
        demuxer.seek(id, i64::MIN)?;
        if let Some((frame, _)) = found.filter(|&(_, count)| 2 * count > seen) {
            let codec = codec_of(frame.layer);
            if codec == told_codec || demuxer.set_layer(index, codec) {
                demuxer.set_frames(index, frame);
            }
        }
    }
    Ok(())
}
