//! The elements about the light of a film of high dynamic range inside of `Colour`, RFC 9559 section 5.1.4.1.28.

use super::element::{Element, id};
use crate::media::{ContentLight, HdrInfo, MasteringScreen};

const POINTS: [[u32; 2]; 4] = [
    [id::PRIMARY_R_X, id::PRIMARY_R_Y],
    [id::PRIMARY_G_X, id::PRIMARY_G_Y],
    [id::PRIMARY_B_X, id::PRIMARY_B_Y],
    [id::WHITE_X, id::WHITE_Y],
];
const LUMINANCES: [u32; 2] = [id::LUMINANCE_MAX, id::LUMINANCE_MIN];

pub(super) fn read(data: &[u8], colour: &Element) -> HdrInfo {
    let screen = colour.child(data, id::MASTERING_METADATA).and_then(|screen| {
        // what is missing makes the whole description invalid
        let number = |id| {
            screen
                .child(data, id)
                .and_then(|value| value.float(data))
                .unwrap_or(f64::NAN)
        };
        MasteringScreen::from_real(POINTS.map(|point| point.map(number)), LUMINANCES.map(number))
    });
    let light = |id| {
        let value = colour.child(data, id).and_then(|value| value.unsigned(data));
        value.map_or(0, |value| u16::try_from(value).unwrap_or(u16::MAX))
    };
    HdrInfo {
        screen,
        content: ContentLight::new(light(id::MAX_CLL), light(id::MAX_FALL)),
    }
}

#[cfg(feature = "rewrite")]
pub(super) fn write(colour: &mut Vec<u8>, hdr: HdrInfo) {
    use super::writer::{write_element, write_unsigned};

    if let Some(content) = hdr.content {
        write_unsigned(colour, id::MAX_CLL, content.max_content.into());
        write_unsigned(colour, id::MAX_FALL, content.max_average.into());
    }
    if let Some(screen) = hdr.screen {
        let (points, luminances) = screen.to_real();
        let mut payload = Vec::new();
        let ids = POINTS.into_iter().flatten().chain(LUMINANCES);
        for (id, value) in ids.zip(points.into_iter().flatten().chain(luminances)) {
            write_element(&mut payload, id, &value.to_be_bytes());
        }
        write_element(colour, id::MASTERING_METADATA, &payload);
    }
}
