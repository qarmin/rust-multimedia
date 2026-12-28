//! Corrects descriptions of the sound that containers often get wrong, by looking at the first packets.

use super::Demuxer;
#[cfg(feature = "ac3")]
use crate::{
    codecs::ac3::header::Group,
    media::{Codec, Packet},
};
use crate::{error::Result, samples::Channels};

pub(super) trait SetOutput: Demuxer {
    /// Changes the sample rate and the channels of the track with this place in the list. Times keep their unit.
    fn set_output(&mut self, index: usize, sample_rate: u32, channels: Channels);
}

/// Called when a file has been opened and nothing was read yet.
pub(super) fn correct_tracks(demuxer: &mut impl SetOutput) -> Result<()> {
    #[cfg(feature = "aac")]
    super::replication::correct_tracks(demuxer)?;
    #[cfg(feature = "ac3")]
    correct_surround(demuxer)?;
    Ok(())
}

/// Tables of MP4 say two channels for all AC-3, and those of E-AC-3 may forget the frames with more channels.
#[cfg(feature = "ac3")]
fn correct_surround(demuxer: &mut impl SetOutput) -> Result<()> {
    /// Of all tracks together, for files with other sound in front.
    const MOST_PACKETS: usize = 256;
    for index in 0..demuxer.tracks().len() {
        let Some(track) = demuxer.tracks().get(index) else {
            continue;
        };
        if !matches!(track.codec, Codec::Ac3 | Codec::Eac3) {
            continue;
        }
        let id = track.id;
        let mut found = None;
        for _ in 0..MOST_PACKETS {
            match demuxer.next_packet() {
                Ok(Some(Packet { track, data, .. })) if track == id => {
                    found = Group::parse(&data);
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
        if let Some(group) = found {
            demuxer.set_output(index, group.first.sample_rate, group.channels());
        }
    }
    Ok(())
}
