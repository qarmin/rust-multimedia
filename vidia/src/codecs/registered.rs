//! Messages of ITU-T T.35 that belong to a single picture: closed captions of television (ATSC A/53 part 4) and light that
//! changes from scene to scene (HDR10+, SMPTE ST 2094-40). They have the same bytes in every codec.

use super::{
    light::{H264_MESSAGES, HEVC_MESSAGES, put_units, unit_of_messages},
    order::framing_of,
    sets::{messages, unescaped},
};
use crate::{
    decoders::common::nal::{Framing, NalUnits},
    media::VideoCodec,
};

const REGISTERED_MESSAGE: usize = 4;
const UNITED_STATES: u8 = 0xB5;
const ATSC: [u8; 2] = [0x00, 0x31];
/// Identifier of the committee and the kind of its data that holds captions.
const CAPTIONS: &[u8] = b"GA94\x03";
/// Number of the maker, of what it registered and of the application.
const CHANGING_LIGHT: &[u8] = &[0x00, 0x3C, 0x00, 0x01, 0x04];
#[cfg(feature = "av1")]
const REGISTERED_METADATA: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MessageKind {
    Captions,
    ChangingLight,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Message {
    pub(crate) kind: MessageKind,
    /// From the code of the country on.
    bytes: Vec<u8>,
}

impl Message {
    fn new(bytes: &[u8]) -> Option<Self> {
        let (&UNITED_STATES, registered) = bytes.split_first()? else {
            return None;
        };
        let kind = if registered.starts_with(CHANGING_LIGHT) {
            MessageKind::ChangingLight
        } else if registered.strip_prefix(&ATSC)?.starts_with(CAPTIONS) {
            MessageKind::Captions
        } else {
            return None;
        };
        Some(Self {
            kind,
            bytes: bytes.to_vec(),
        })
    }

    /// `cc_data` of captions.
    pub(crate) fn captions(&self) -> Option<&[u8]> {
        let captions = self.bytes.get(1 + ATSC.len() + CAPTIONS.len()..);
        captions.filter(|_| self.kind == MessageKind::Captions)
    }
}

/// Whether packets of this codec can hold them.
pub(crate) const fn is_told_by(codec: VideoCodec) -> bool {
    matches!(codec, VideoCodec::H264 | VideoCodec::Hevc | VideoCodec::Mpeg2)
        || (cfg!(feature = "av1") && matches!(codec, VideoCodec::Av1))
}

/// Those of a packet. With two fields in it the second one has captions of its own behind the lines of the first.
pub(crate) fn of_packet(codec: VideoCodec, config: &[u8], data: &[u8]) -> Vec<Message> {
    match codec {
        VideoCodec::H264 => of_units(data, framing_of(codec, config), 1, |header| {
            header & 0x1F == H264_MESSAGES
        }),
        VideoCodec::Hevc => of_units(data, framing_of(codec, config), 2, |header| {
            header >> 1 & 0x3F == HEVC_MESSAGES
        }),
        VideoCodec::Mpeg2 => of_mpeg2(data),
        #[cfg(feature = "av1")]
        VideoCodec::Av1 => of_open_units(data),
        _ => Vec::new(),
    }
}

/// `header` counts the bytes in front of the content of a unit, whose first one tells whether it has messages.
fn of_units(data: &[u8], framing: Framing, header: usize, has_messages: impl Fn(u8) -> bool) -> Vec<Message> {
    let mut found = Vec::new();
    for (_, unit) in NalUnits::new(data, framing, 0).flatten() {
        if unit.first().is_some_and(|&first| has_messages(first)) {
            let unit = unescaped(unit.get(header..).unwrap_or_default());
            let registered = messages(&unit).filter(|&(kind, _)| kind == REGISTERED_MESSAGE);
            found.extend(registered.filter_map(|(_, payload)| Message::new(payload)));
        }
    }
    found
}

/// `user_data` of ITU-T H.262 section 6.2.2.2.2, which has no code of a country in front.
fn of_mpeg2(data: &[u8]) -> Vec<Message> {
    const USER_DATA: u8 = 0xB2;
    let mut found = Vec::new();
    for (_, unit) in NalUnits::new(data, Framing::StartCodes, 0).flatten() {
        if let Some((&USER_DATA, body)) = unit.split_first() {
            let bytes = [&[UNITED_STATES][..], &ATSC, body].concat();
            found.extend(Message::new(&bytes));
        }
    }
    found
}

/// `metadata_obu` of the specification of AV1, section 5.8.
#[cfg(feature = "av1")]
fn of_open_units(mut data: &[u8]) -> Vec<Message> {
    use super::{
        av1::{Unit, read_leb128},
        light::METADATA,
    };

    let mut found = Vec::new();
    while let Some(unit) = Unit::first(data) {
        let payload = data.get(unit.payload..unit.end).filter(|_| unit.kind == METADATA);
        if let Some((digits, REGISTERED_METADATA)) = payload.and_then(read_leb128) {
            let bytes = payload.and_then(|payload| payload.get(digits..)).unwrap_or_default();
            // the bit that ends the unit has a byte of its own
            let end = bytes.iter().rposition(|&byte| byte != 0).unwrap_or(0);
            found.extend(bytes.get(..end).and_then(Message::new));
        }
        data = data.get(unit.end..).unwrap_or_default();
    }
    found
}

/// Puts messages in front of the picture in a packet of our encoders. `config` are the settings of its stream.
pub(crate) fn put_into(codec: VideoCodec, config: &[u8], messages: &[Message], packet: Vec<u8>) -> Vec<u8> {
    match to_units(codec, config, messages) {
        Some(units) => put_units(codec, &units, &packet),
        None => packet,
    }
}

/// `None` when the stream has no place for them.
fn to_units(codec: VideoCodec, config: &[u8], messages: &[Message]) -> Option<Vec<u8>> {
    if messages.is_empty() {
        return None;
    }
    let messages = messages.iter().map(|message| message.bytes.as_slice());
    match codec {
        VideoCodec::H264 | VideoCodec::Hevc => {
            unit_of_messages(codec, config, messages.map(|bytes| (REGISTERED_MESSAGE, bytes)))
        }
        #[cfg(feature = "av1")]
        VideoCodec::Av1 => Some(
            messages
                .flat_map(|bytes| super::light::open_unit(REGISTERED_METADATA, bytes))
                .collect(),
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One pair of characters, with the zeros that need an escape in H.264 and HEVC.
    const PAIRS: &[u8] = b"GA94\x03\x41\xFF\xFC\x00\x00\x01\xFF";

    fn captions() -> Message {
        Message::new(&[&[UNITED_STATES, 0, 0x31][..], PAIRS].concat()).unwrap()
    }

    /// Longer than a number of one byte in H.264, HEVC or AV1.
    fn light() -> Message {
        let bytes = [&[UNITED_STATES][..], CHANGING_LIGHT, &[0x40; 300]].concat();
        Message::new(&bytes).unwrap()
    }

    #[test]
    fn kinds_are_told_apart() {
        assert_eq!(captions().kind, MessageKind::Captions);
        assert_eq!(light().kind, MessageKind::ChangingLight);
        assert_eq!(captions().captions(), Some(&PAIRS[5..]));
        assert_eq!(light().captions(), None);
        assert_eq!(Message::new(&[UNITED_STATES, 0, 0x31, b'D', b'T', b'G', b'1']), None);
        assert_eq!(Message::new(&[0x26, 0, 4, 0, 5]), None);
        assert_eq!(Message::new(&[]), None);
    }

    #[test]
    fn messages_survive_in_every_stream() {
        let wanted = [captions(), light()];
        let mut avc = vec![1, 0, 0, 0, 3];
        avc.resize(23, 0);
        let mut hevc = vec![0; 23];
        (hevc[0], hevc[21]) = (1, 3);
        for (codec, config, slice) in [
            (VideoCodec::H264, avc, [0x65, 1]),
            (VideoCodec::Hevc, hevc, [19 << 1, 1]),
        ] {
            let packet = [&[0, 0, 0, 2][..], &slice].concat();
            let units = to_units(codec, &config, &wanted).unwrap();
            let new = put_units(codec, &units, &packet);
            assert_eq!(of_packet(codec, &config, &new), wanted, "{codec}");
            assert!(new.ends_with(&packet));
            assert_eq!(of_packet(codec, &config, &packet), []);
        }
    }

    #[cfg(feature = "av1")]
    #[test]
    fn messages_survive_in_av1() {
        let wanted = [captions(), light()];
        let packet = [0x12, 0, 0x32, 2, 7, 7];
        let units = to_units(VideoCodec::Av1, &[], &wanted).unwrap();
        let new = put_units(VideoCodec::Av1, &units, &packet);
        assert_eq!(of_packet(VideoCodec::Av1, &[], &new), wanted);
        assert_eq!((&new[..2], &new[new.len() - 4..]), (&packet[..2], &packet[2..]));
    }

    #[test]
    fn mpeg2_has_captions_behind_the_picture_header() {
        let picture = [0, 0, 1, 0, 0x55, 0, 0, 1, 0xB2];
        let slice = [0, 0, 1, 1, 0x22];
        // zeros in captions do not look like a start code, as every pair has a byte in front
        let pairs = b"GA94\x03\x41\xFF\xFC\x20\x20\xFF";
        let data = [&picture[..], pairs, &slice].concat();
        let found = of_packet(VideoCodec::Mpeg2, &[], &data);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].bytes, [&[UNITED_STATES, 0, 0x31][..], pairs].concat());
        assert_eq!(to_units(VideoCodec::Mpeg2, &[], &found), None);
        let two_fields = data.repeat(2);
        let found_again = of_packet(VideoCodec::Mpeg2, &[], &two_fields);
        assert_eq!(found_again, [found.clone(), found].concat());
    }
}
