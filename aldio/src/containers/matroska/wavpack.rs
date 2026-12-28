use super::MatroskaDemuxer;
use crate::{codecs::wavpack::Block, containers::Demuxer as _, error::Result, media::Codec};

impl MatroskaDemuxer<'_> {
    /// Only the packets of `WavPack` tell whether samples are floating point and how many bits are used. Called when nothing was read yet.
    pub(super) fn describe_wavpack(&mut self) -> Result<()> {
        /// Of all tracks together.
        const MOST_PACKETS: usize = 256;
        for index in 0..self.tracks.len() {
            if self.tracks.get(index).is_none_or(|track| track.codec != Codec::WavPack) {
                continue;
            }
            let id = index as u32;
            let mut found = None;
            for _ in 0..MOST_PACKETS {
                match self.next_packet() {
                    Ok(Some(packet)) if packet.track == id => {
                        found = Block::parse(&packet.data);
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
            self.seek(id, i64::MIN)?;
            if let (Some(block), Some(track)) = (found, self.tracks.get_mut(index)) {
                track.sample_format = block.sample_format();
            }
        }
        Ok(())
    }
}
