//! Captions and changing light from the packets of the old video, for the pictures they belong to.

use super::ahead::Ahead;
use crate::{
    codecs::registered::{self, Message, MessageKind},
    error::Result,
    limits::{Cancel, Limits},
    media::{Packet, Track, VideoCodec},
};

pub(crate) struct Messages<'d> {
    ahead: Ahead<'d, Message>,
}

impl<'d> Messages<'d> {
    /// `None` when the old codec has none or the new one no place for them.
    pub(crate) fn open(
        data: &'d [u8],
        track: &Track,
        new: VideoCodec,
        limits: Limits,
        cancel: &Cancel,
    ) -> Result<Option<Self>> {
        let has_place = matches!(new, VideoCodec::H264 | VideoCodec::Hevc | VideoCodec::Av1);
        let codec = track.video().map(|video| video.codec);
        let Some(codec) = codec.filter(|&codec| has_place && registered::is_told_by(codec)) else {
            return Ok(None);
        };
        let mut config = track.codec_config.clone();
        let read_packet = Box::new(move |packet: &Packet<'_>| {
            if let Some(new) = &packet.new_config {
                config.clone_from(new);
            }
            registered::of_packet(codec, &config, &packet.data)
        });
        let ahead = Ahead::open(data, track, read_packet, limits, cancel)?;
        Ok(Some(Self { ahead }))
    }

    /// Goes to the part of the video that begins at this time.
    pub(crate) fn begin_at(&mut self, start: i64) -> Result<()> {
        self.ahead.begin_at(start)
    }

    /// Those of the picture at this time. Captions of pictures that were left out before it come along, as every one of
    /// them carries a part of the text.
    pub(crate) fn take(&mut self, time: i64) -> Result<Vec<Message>> {
        let mut taken = Vec::new();
        for (shown, messages) in self.ahead.take_until(time)? {
            let is_wanted = |message: &Message| shown == time || message.kind == MessageKind::Captions;
            taken.extend(messages.into_iter().filter(is_wanted));
        }
        // pictures that edits leave out have the time of the first one behind them
        let mut has_light = false;
        taken.reverse();
        taken.retain(|message| message.kind != MessageKind::ChangingLight || !std::mem::replace(&mut has_light, true));
        taken.reverse();
        Ok(taken)
    }
}
