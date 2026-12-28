//! The gains in the header of Musepack, shown and changed under the names that other tags use for them.

use super::{Field, Tag, TagEdit, TagFormat, TagKey, plan::Splice};
use crate::{
    containers::{
        ContainerFormat, DETECT_BYTES, foreign_tags,
        musepack::gain::{Gain, Gains},
    },
    error::Result,
    input::Input,
};

const TRACK_GAIN: &str = "REPLAYGAIN_TRACK_GAIN";
const TRACK_PEAK: &str = "REPLAYGAIN_TRACK_PEAK";
const ALBUM_GAIN: &str = "REPLAYGAIN_ALBUM_GAIN";
const ALBUM_PEAK: &str = "REPLAYGAIN_ALBUM_PEAK";

/// Brings the header to what the tags will tell, so that players agree whichever they read. `None` when nothing changes there or a file of version 8 has no place for it.
pub(super) fn edit(input: &mut Input<'_>, edit: &TagEdit) -> Result<Option<Splice>> {
    let start = foreign_tags::skip_leading(input)?;
    let found = match Gains::find(input, start) {
        Err(error) if error.is_damage() => None,
        found => found?,
    };
    let Some((place, form)) = found else {
        return Ok(None);
    };
    let old = Gains::read(input, start)?;
    let value = |name: &str, old: Option<f64>| {
        let key = TagKey::Custom(name.to_owned());
        match edit.fields.iter().rev().find(|(edited, _)| edited.is_same(&key)) {
            Some((_, values)) => values.first().and_then(|value| number(value)),
            None => old.filter(|_| !edit.is_clear),
        }
    };
    let new = Gains {
        track: Gain {
            gain: value(TRACK_GAIN, old.track.gain),
            peak: value(TRACK_PEAK, old.track.peak),
        },
        album: Gain {
            gain: value(ALBUM_GAIN, old.album.gain),
            peak: value(ALBUM_PEAK, old.album.peak),
        },
    };
    let bytes = new.to_bytes(form);
    let place = place..place + bytes.len() as u64;
    Ok((new != old).then(|| Splice::new(place, bytes.to_vec().into())))
}

/// The number in a text such as `-3.50 dB`.
fn number(text: &str) -> Option<f64> {
    let number: f64 = text.split_whitespace().next()?.parse().ok()?;
    number.is_finite().then_some(number)
}

/// `None` for other files, and when nothing was measured. Damage of the header belongs to the sound and is not told here.
pub(super) fn read(input: &mut Input<'_>) -> Result<Option<Tag>> {
    let start = foreign_tags::skip_leading(input)?;
    if ContainerFormat::detect(input.up_to(start, DETECT_BYTES)?) != Some(ContainerFormat::Musepack) {
        return Ok(None);
    }
    let gains = match Gains::read(input, start) {
        Err(error) if error.is_damage() => return Ok(None),
        gains => gains?,
    };
    let gain = |gain: f64| format!("{gain:.2} dB");
    let peak = |peak: f64| format!("{peak:.6}");
    let values = [
        (TRACK_GAIN, gains.track.gain.map(gain)),
        (TRACK_PEAK, gains.track.peak.map(peak)),
        (ALBUM_GAIN, gains.album.gain.map(gain)),
        (ALBUM_PEAK, gains.album.peak.map(peak)),
    ];
    let fields: Vec<_> = values
        .into_iter()
        .filter_map(|(name, value)| {
            Some(Field {
                key: TagKey::Custom(name.to_owned()),
                name: name.to_owned(),
                value: value?,
            })
        })
        .collect();
    Ok((!fields.is_empty()).then(|| Tag {
        format: TagFormat::Musepack,
        fields,
        pictures: Vec::new(),
        chapters: Vec::new(),
    }))
}
