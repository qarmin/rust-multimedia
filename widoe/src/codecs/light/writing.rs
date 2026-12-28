//! Puts the description into a new stream, for players and televisions that do not look at what the container says.

use super::{CONTENT_MESSAGE, H264_MESSAGES, HEVC_MESSAGES, SCREEN_MESSAGE};
use crate::{
    codecs::{order::framing_of, sets::escape},
    decoders::common::nal::{Framing, NalUnits},
    media::{HdrInfo, VideoCodec},
};

/// Of the units in the packets of our encoders.
const LENGTH_BYTES: usize = 4;
/// Ends the messages of a unit, and a unit of AV1.
const TRAILING_BIT: u8 = 0x80;

/// The description as units of a stream.
#[derive(Debug, Clone)]
pub(crate) struct LightUnits {
    codec: VideoCodec,
    units: Vec<u8>,
}

impl LightUnits {
    /// `config` are the settings of the new stream. `None` when there is nothing to tell or no place for it.
    pub(crate) fn new(codec: VideoCodec, config: &[u8], hdr: HdrInfo) -> Option<Self> {
        if hdr == HdrInfo::default() {
            return None;
        }
        let units = match codec {
            VideoCodec::H264 | VideoCodec::Hevc => {
                let screen = hdr.screen.map(|screen| (SCREEN_MESSAGE, screen.to_bytes()));
                let content = hdr.content.map(|content| (CONTENT_MESSAGE, content.to_bytes()));
                let messages: Vec<_> = [screen, content].into_iter().flatten().collect();
                unit_of_messages(
                    codec,
                    config,
                    messages.iter().map(|(kind, bytes)| (*kind, bytes.as_slice())),
                )?
            }
            #[cfg(feature = "av1")]
            VideoCodec::Av1 => open_units(hdr),
            _ => return None,
        };
        Some(Self { codec, units })
    }

    /// Behind the settings and in front of the first picture in a packet.
    pub(crate) fn put_into(&self, packet: &[u8]) -> Vec<u8> {
        put_units(self.codec, &self.units, packet)
    }
}

/// Behind the settings and in front of the first picture in a packet of our encoders.
pub(crate) fn put_units(codec: VideoCodec, units: &[u8], packet: &[u8]) -> Vec<u8> {
    let place = match codec {
        VideoCodec::H264 | VideoCodec::Hevc => first_slice(codec, packet),
        #[cfg(feature = "av1")]
        VideoCodec::Av1 => first_frame(packet),
        _ => None,
    };
    let (before, behind) = packet.split_at_checked(place.unwrap_or(0)).unwrap_or((&[], packet));
    [before, units, behind].concat()
}

/// `sei_rbsp` with a length in front, from the kinds of messages and their bytes. `None` when the stream with these settings
/// divides its packets in another way than our encoders.
pub(crate) fn unit_of_messages<'m>(
    codec: VideoCodec,
    config: &[u8],
    messages: impl Iterator<Item = (usize, &'m [u8])>,
) -> Option<Vec<u8>> {
    if !matches!(framing_of(codec, config), Framing::Length(LENGTH_BYTES)) {
        return None;
    }
    let mut content = Vec::new();
    for (kind, bytes) in messages {
        put_number(kind, &mut content);
        put_number(bytes.len(), &mut content);
        content.extend(bytes);
    }
    content.push(TRAILING_BIT);
    let mut unit = if codec == VideoCodec::H264 {
        vec![H264_MESSAGES]
    } else {
        vec![HEVC_MESSAGES << 1, 1]
    };
    escape(&content, &mut unit);
    Some([&(unit.len() as u32).to_be_bytes()[..], &unit].concat())
}

/// The reverse of what [`messages`](crate::codecs::sets::messages) reads.
fn put_number(number: usize, out: &mut Vec<u8>) {
    const MORE: u8 = 0xFF;
    out.extend(std::iter::repeat_n(MORE, number / usize::from(MORE)));
    out.push((number % usize::from(MORE)) as u8);
}

/// Where the length of the first unit with a part of a picture is.
fn first_slice(codec: VideoCodec, packet: &[u8]) -> Option<usize> {
    let is_slice = |unit: &[u8]| {
        unit.first().is_some_and(|&header| match codec {
            VideoCodec::H264 => matches!(header & 0x1F, 1..=5),
            _ => header >> 1 & 0x3F < 32,
        })
    };
    let mut units = NalUnits::new(packet, Framing::Length(LENGTH_BYTES), 0).flatten();
    let (start, _) = units.find(|(_, unit)| is_slice(unit))?;
    usize::try_from(start).ok()?.checked_sub(LENGTH_BYTES)
}

/// `metadata_obu` of the specification of AV1, section 5.8.
#[cfg(feature = "av1")]
fn open_units(hdr: HdrInfo) -> Vec<u8> {
    use super::{CONTENT_METADATA, SCREEN_METADATA};

    let screen = hdr.screen.map(|screen| (SCREEN_METADATA, screen.to_fixed_point()));
    let content = hdr.content.map(|content| (CONTENT_METADATA, content.to_bytes()));
    let screen = screen.map(|(kind, payload)| open_unit(kind, &payload));
    let content = content.map(|(kind, payload)| open_unit(kind, &payload));
    [screen, content].into_iter().flatten().flatten().collect()
}

#[cfg(feature = "av1")]
pub(crate) fn open_unit(kind: usize, payload: &[u8]) -> Vec<u8> {
    use super::METADATA;
    use crate::codecs::av1::Unit;

    const MORE: u8 = 0x80;
    let mut unit = vec![METADATA << 3 | Unit::HAS_SIZE];
    // the kinds are below 128 and take one byte
    let mut size = payload.len() + 2;
    while size >= usize::from(MORE) {
        unit.push(size as u8 | MORE);
        size >>= 7;
    }
    unit.extend([size as u8, kind as u8]);
    unit.extend(payload);
    unit.push(TRAILING_BIT);
    unit
}

#[cfg(feature = "av1")]
fn first_frame(packet: &[u8]) -> Option<usize> {
    use crate::codecs::av1::Unit;

    const FRAME_HEADER: u8 = 3;
    const FRAME: u8 = 6;
    let mut place = 0;
    loop {
        let unit = Unit::first(packet.get(place..)?)?;
        if matches!(unit.kind, FRAME_HEADER | FRAME) {
            return Some(place);
        }
        place += unit.end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        codecs::light::of_packet,
        media::{ContentLight, MasteringScreen},
    };

    fn hdr() -> HdrInfo {
        HdrInfo {
            screen: Some(MasteringScreen {
                primaries: [[34_000, 16_000], [13_250, 34_500], [7_500, 3_000]],
                white: [15_635, 16_450],
                max_luminance: 10_000_000,
                min_luminance: 50,
            }),
            content: ContentLight::new(1000, 400),
        }
    }

    #[test]
    fn units_come_back_in_front_of_the_slice() {
        for (codec, length_at, settings, slice) in [
            (VideoCodec::H264, 4, 0x67, 0x65),
            (VideoCodec::Hevc, 21, 33 << 1, 19 << 1),
        ] {
            let mut config = vec![0; 23];
            (config[0], config[length_at]) = (1, 3);
            let packet = [0, 0, 0, 2, settings, 1, 0, 0, 0, 3, slice, 1, 0xFF];
            let new = LightUnits::new(codec, &config, hdr()).unwrap().put_into(&packet);
            assert_eq!(of_packet(codec, &config, &new), hdr(), "{codec}");
            assert_eq!(
                (&new[..6], &new[new.len() - 7..]),
                (&packet[..6], &packet[6..]),
                "{codec}"
            );
        }
    }

    #[test]
    fn nothing_is_told_without_a_description() {
        let config = [1, 0, 0, 0, 3];
        assert!(LightUnits::new(VideoCodec::H264, &config, HdrInfo::default()).is_none());
        assert!(LightUnits::new(VideoCodec::Mpeg2, &[], hdr()).is_none());
        // start codes
        assert!(LightUnits::new(VideoCodec::H264, &[], hdr()).is_none());
    }

    #[cfg(feature = "av1")]
    #[test]
    fn units_of_av1_come_back_in_front_of_the_frame() {
        let packet = [0x0A, 1, 0x55, 0x32, 2, 7, 7];
        let new = LightUnits::new(VideoCodec::Av1, &[], hdr()).unwrap().put_into(&packet);
        assert_eq!((&new[..3], &new[new.len() - 4..]), (&packet[..3], &packet[3..]));
        let told = of_packet(VideoCodec::Av1, &[], &new);
        assert_eq!(told.content, hdr().content);
        assert_eq!(told.screen.map(|screen| screen.max_luminance), Some(10_000_000));
    }
}
