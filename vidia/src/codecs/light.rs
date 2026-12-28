//! What a stream itself tells about the screen that a film of high dynamic range was made on and about its brightest light.

#[cfg(feature = "transcode")]
mod writing;

#[cfg(all(feature = "transcode", feature = "av1"))]
pub(crate) use self::writing::open_unit;
#[cfg(feature = "transcode")]
pub(crate) use self::writing::{LightUnits, put_units, unit_of_messages};
use super::{
    order,
    sets::{messages, unescaped},
};
use crate::{
    decoders::common::nal::NalUnits,
    media::{ContentLight, HdrInfo, MasteringScreen, VideoCodec},
};

/// `mastering_display_colour_volume` and `content_light_level_info`, the same numbers in H.264 and HEVC.
const SCREEN_MESSAGE: usize = 137;
const CONTENT_MESSAGE: usize = 144;
/// Units that hold such messages.
pub(super) const H264_MESSAGES: u8 = 6;
pub(super) const HEVC_MESSAGES: u8 = 39;
/// The kind of a unit of AV1, and what it may hold.
#[cfg(feature = "av1")]
pub(super) const METADATA: u8 = 5;
#[cfg(feature = "av1")]
const CONTENT_METADATA: usize = 1;
#[cfg(feature = "av1")]
const SCREEN_METADATA: usize = 2;

/// From a packet, or from the settings that a container has for the stream.
pub(crate) fn of_packet(codec: VideoCodec, config: &[u8], data: &[u8]) -> HdrInfo {
    let mut hdr = HdrInfo::default();
    if matches!(codec, VideoCodec::H264 | VideoCodec::Hevc) {
        for (_, unit) in NalUnits::new(data, order::framing_of(codec, config), 0).flatten() {
            hdr = hdr.or(of_unit(codec, unit));
        }
    }
    #[cfg(feature = "av1")]
    if codec == VideoCodec::Av1 {
        hdr = of_open_units(data);
    }
    hdr
}

pub(crate) fn of_config(codec: VideoCodec, config: &[u8]) -> HdrInfo {
    /// `av1C` has open bitstream units behind its fields.
    #[cfg(feature = "av1")]
    const AV1_FIELDS: usize = 4;
    match codec {
        VideoCodec::H264 | VideoCodec::Hevc => order::units_of_record(codec, config)
            .into_iter()
            .fold(HdrInfo::default(), |hdr, unit| hdr.or(of_unit(codec, unit))),
        #[cfg(feature = "av1")]
        VideoCodec::Av1 => of_open_units(config.get(AV1_FIELDS..).unwrap_or_default()),
        _ => HdrInfo::default(),
    }
}

/// From a unit with supplemental enhancement information in front of a picture.
fn of_unit(codec: VideoCodec, unit: &[u8]) -> HdrInfo {
    let first = unit.first().copied().unwrap_or(0);
    let header = match codec {
        VideoCodec::H264 if first & 0x1F == H264_MESSAGES => 1,
        VideoCodec::Hevc if first >> 1 & 0x3F == HEVC_MESSAGES => 2,
        _ => return HdrInfo::default(),
    };
    of_messages(&unescaped(unit.get(header..).unwrap_or_default()))
}

fn of_messages(unit: &[u8]) -> HdrInfo {
    let mut hdr = HdrInfo::default();
    for (kind, payload) in messages(unit) {
        match kind {
            SCREEN_MESSAGE => hdr.screen = MasteringScreen::from_bytes(payload).or(hdr.screen),
            CONTENT_MESSAGE => hdr.content = ContentLight::from_bytes(payload).or(hdr.content),
            _ => {}
        }
    }
    hdr
}

/// From `metadata_obu` of the specification of AV1, section 5.8.
#[cfg(feature = "av1")]
fn of_open_units(mut data: &[u8]) -> HdrInfo {
    use super::av1::{Unit, read_leb128};

    let mut hdr = HdrInfo::default();
    while let Some(unit) = Unit::first(data) {
        let payload = data.get(unit.payload..unit.end).filter(|_| unit.kind == METADATA);
        if let Some((payload, (digits, kind))) = payload.and_then(|payload| Some((payload, read_leb128(payload)?))) {
            let payload = payload.get(digits..).unwrap_or_default();
            match kind {
                CONTENT_METADATA => hdr.content = ContentLight::from_bytes(payload).or(hdr.content),
                SCREEN_METADATA => hdr.screen = MasteringScreen::from_fixed_point(payload).or(hdr.screen),
                _ => {}
            }
        }
        data = data.get(unit.end..).unwrap_or_default();
    }
    hdr
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIGHT: [u8; 4] = [0x03, 0xE8, 0x01, 0x90];

    fn light() -> Option<ContentLight> {
        ContentLight::new(1000, 400)
    }

    #[test]
    fn messages_of_hevc_and_h264() {
        // an unknown message with a long number comes first
        let mut messages = vec![0xFF, 5, 1, 0x77, 144, 4];
        messages.extend(LIGHT);
        messages.push(0x80);
        for (codec, header) in [(VideoCodec::H264, vec![6]), (VideoCodec::Hevc, vec![39 << 1, 1])] {
            let stream = [vec![0, 0, 1], header, messages.clone()].concat();
            assert_eq!(of_packet(codec, &[], &stream).content, light(), "{codec}");
            assert_eq!(of_packet(codec, &[], &stream[..stream.len() - 4]), HdrInfo::default());
        }
    }

    #[cfg(feature = "av1")]
    #[test]
    fn units_of_av1() {
        let unit = [&[5 << 3 | 2, 5, 1][..], &LIGHT].concat();
        let packet = [&[0x12, 0][..], &unit].concat();
        assert_eq!(of_packet(VideoCodec::Av1, &[], &packet).content, light());
        assert_eq!(
            of_config(VideoCodec::Av1, &[&[0x81, 0, 0, 0][..], &unit].concat()).content,
            light()
        );
    }
}
