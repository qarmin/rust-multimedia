//! FLV: the packets of the part in new tags with new times. Only the description of Opus tells how much is not to be played at the start, so whole packets of all other codecs are copied, except for PCM.

use super::{
    Cut, CutOptions,
    frames::{Renumbering, config_of_part, renumbered},
    select::{Part, Piece, Sink, select},
};
use crate::{
    containers::flv::{FlvFile, FlvWriter, TagRole},
    error::{Error, Result},
    input::Input,
    media::{Codec, Track},
    output::Output,
};

struct TagSink<'w> {
    writer: FlvWriter<'w>,
    sample_rate: u32,
    codec: Codec,
    numbering: Option<Renumbering>,
    first: Option<i64>,
}

impl TagSink<'_> {
    fn seconds(&self, time: i64) -> f64 {
        let samples = time - self.first.unwrap_or(time);
        samples as f64 / f64::from(self.sample_rate.max(1))
    }
}

impl Sink for TagSink<'_> {
    fn most_hidden(&self) -> u32 {
        if self.codec == Codec::Opus { u16::MAX.into() } else { 0 }
    }

    fn hides_end(&self) -> bool {
        false
    }

    fn keeps_gaps(&self) -> bool {
        true
    }

    /// Of some codecs only the distance of two tags tells how long a packet is.
    fn least_packets(&self) -> u64 {
        if matches!(self.codec, Codec::Speex | Codec::Aac) {
            2
        } else {
            1
        }
    }

    fn add(&mut self, piece: Piece<'_>) -> Result<()> {
        const TIME_UNITS: f64 = 1000.0;
        self.first.get_or_insert(piece.time);
        let time = (self.seconds(piece.time) * TIME_UNITS).round();
        if time > f64::from(i32::MAX) {
            return Err(Error::unsupported("FLV of more than 24 days"));
        }
        let data = renumbered(&mut self.numbering, piece.data, piece.offset)?;
        self.writer.add_packet(time as i32, &data)
    }
}

pub(super) fn write(input: Input<'_>, start: u64, out: Output<'_>, options: &CutOptions) -> Result<Cut> {
    let FlvFile {
        mut demuxer,
        tags,
        sound,
        ..
    } = FlvFile::open_to_copy(input, start)?;
    let [track] = demuxer.tracks.clone();
    let mut writer = FlvWriter::start_with_sound(out, sound)?;
    // With pictures the notes describe them too, and tell where they are.
    if !tags.iter().any(|tag| tag.role == TagRole::Picture) {
        let is_in_front = |role: TagRole| !matches!(role, TagRole::Packet | TagRole::Config);
        for &tag in tags.iter().take_while(|tag| is_in_front(tag.role)) {
            writer.copy(demuxer.input(), tag, 0)?;
        }
    }
    if track.codec == Codec::Aac {
        writer.add_config(&track.codec_config)?;
    } else if let Some(&tag) = tags.iter().find(|tag| tag.role == TagRole::Config) {
        writer.copy(demuxer.input(), tag, 0)?;
    }
    let mut sink = TagSink {
        writer,
        sample_rate: track.sample_rate,
        codec: track.codec,
        numbering: Renumbering::new(&track)?,
        first: None,
    };
    let part = select(&mut demuxer, options, &mut sink)?;
    if part.packets < sink.least_packets() {
        return Err(Error::unsupported("a part of FLV with a single packet of this codec"));
    }
    let end = sink.seconds(part.end);
    if let Some(config) = config_of(&track, &part) {
        sink.writer.replace_config(&track.codec_config, &config)?;
    }
    sink.writer.finish(Some(end))?;
    Ok(part.report())
}

/// The description when it tells something about the whole sound.
#[cfg_attr(
    not(any(feature = "opus", feature = "ogg")),
    allow(
        unused_variables,
        clippy::allow_attributes,
        reason = "only Opus tells what is hidden"
    )
)]
fn config_of(track: &Track, part: &Part) -> Option<Vec<u8>> {
    match track.codec {
        Codec::Flac => config_of_part(track),
        #[cfg(any(feature = "opus", feature = "ogg"))]
        Codec::Opus => {
            let mut config = track.codec_config.clone();
            crate::codecs::opus::set_skip(&mut config, u16::try_from(part.hidden_at_start()).unwrap_or(u16::MAX))?;
            Some(config)
        }
        _ => None,
    }
}
