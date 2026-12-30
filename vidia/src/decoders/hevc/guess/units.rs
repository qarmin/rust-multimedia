//! Finding slices of HEVC in a file whose index is lost, without knowing their parameter sets.

use std::ops::Range;

use memchr::{memchr, memmem};

use crate::decoders::{
    common::{
        error::Result,
        limits::Cancel,
        stream_units::{LENGTH_BYTES, unit_at},
    },
    hevc::unit::{UnitHeader, kind},
};

/// Shorter units say too little about themselves to be told from other data.
const MIN_LONELY_BYTES: usize = 64;
const MIN_BYTES: usize = 3;
const CANCEL_INTERVAL: usize = 1 << 16;
const FIRST_SLICE: u8 = 0x80;

/// The slices of one picture.
#[derive(Debug, Clone)]
pub(super) struct Picture<'a> {
    pub(super) header: UnitHeader,
    pub(super) slices: Vec<&'a [u8]>,
}

/// Whether these bytes can be a whole unit of the base layer.
fn is_unit(unit: &[u8]) -> bool {
    let Some(header) = UnitHeader::parse(unit) else {
        return false;
    };
    let is_known = matches!(header.kind, 0..=9 | kind::BLA_W_LP..=kind::CRA | kind::VPS..=kind::SUFFIX_SEI);
    is_known
        && header.layer == 0
        && unit.len() >= MIN_BYTES
        && unit.last() != Some(&0)
        && !memmem::find_iter(unit, &[0, 0]).any(|zeros| unit.get(zeros + 2).is_none_or(|&next| next < 3))
}

const fn is_slice(header: UnitHeader) -> bool {
    header.kind < kind::VPS
}

/// Pictures from the first one on that decoding can start with, at most `count`.
pub(super) fn find_pictures<'a>(data: &'a [u8], count: usize, cancel: &Cancel) -> Result<Vec<Picture<'a>>> {
    let mut pictures: Vec<Picture<'a>> = Vec::new();
    let (mut position, mut last_end, mut steps) = (0, None, 0_usize);
    // the length of a unit is below 16 MB and begins with a zero
    while let Some(found) = data.get(position..).and_then(|rest| memchr(0, rest)) {
        steps += 1;
        if steps.is_multiple_of(CANCEL_INTERVAL) {
            cancel.check()?;
        }
        let start = position + found;
        let unit = unit_at(data, start).filter(|unit| is_unit(unit));
        let Some(unit) = unit else {
            position = start + 1;
            continue;
        };
        let end = start + LENGTH_BYTES + unit.len();
        let is_followed = || unit_at(data, end).is_some_and(is_unit);
        let is_connected = last_end == Some(start);
        if !is_connected && unit.len() < MIN_LONELY_BYTES && !is_followed() {
            position = start + 1;
            continue;
        }
        (position, last_end) = (end, Some(end));
        let Some(header) = UnitHeader::parse(unit).filter(|&header| is_slice(header)) else {
            continue;
        };
        let is_first = unit.get(2).is_some_and(|byte| byte & FIRST_SLICE != 0);
        if is_first && (!pictures.is_empty() || header.is_random_access()) {
            if pictures.len() == count {
                break;
            }
            pictures.push(Picture {
                header,
                slices: vec![unit],
            });
        } else if let Some(picture) = pictures.last_mut()
            && picture.header.kind == header.kind
        {
            picture.slices.push(unit);
        }
    }
    Ok(pictures)
}

/// Bounds of the pictures that begin with one from which decoding can start.
pub(super) fn groups(pictures: &[Picture<'_>]) -> Vec<Range<usize>> {
    let starts = pictures
        .iter()
        .enumerate()
        .filter(|(_, picture)| picture.header.is_random_access());
    let mut bounds: Vec<_> = starts.map(|(index, _)| index).collect();
    bounds.push(pictures.len());
    bounds.windows(2).map(|bounds| bounds[0]..bounds[1]).collect()
}
