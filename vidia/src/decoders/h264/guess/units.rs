//! Finding slices of H.264 in a file whose index is lost, without knowing their parameter sets.

use memchr::memchr;

use crate::decoders::{
    common::{
        error::Result,
        limits::Cancel,
        stream_units::{LENGTH_BYTES, has_start_code, is_message, unit_at, without_filling},
    },
    h264::{
        bits::{Fields, unescape},
        units::{UnitType, has_forbidden_bit, unit_type},
    },
};

/// Shorter units say too little about themselves to be told from other data.
const MIN_LONELY_BYTES: usize = 64;
/// Pictures that a small one is compared with.
const RECENT: usize = 32;
const CANCEL_INTERVAL: usize = 1 << 16;
/// Enough for the first fields of a slice.
const FIRST_FIELDS: usize = 16;
/// Encoders have a handful of picture parameter sets at most.
const MAX_SET: u32 = 15;

/// The slices of one picture.
#[derive(Debug, Clone)]
pub(super) struct Picture<'a> {
    pub(super) slices: Vec<&'a [u8]>,
    /// Decoding can start here.
    pub(super) is_start: bool,
    /// Number of its picture parameter set.
    pub(super) set: u32,
}

impl Picture<'_> {
    pub(super) fn bytes(&self) -> usize {
        self.slices.iter().map(|slice| slice.len()).sum()
    }
}

#[derive(PartialEq, Eq)]
struct SliceStart {
    is_first: bool,
    is_intra: bool,
    set: u32,
}

impl SliceStart {
    fn parse(unit: &[u8]) -> Option<Self> {
        const KINDS: u32 = 5;
        const LARGEST_KIND: u32 = 9;
        const INTRA: u32 = 2;
        const MAX_MACROBLOCK: u32 = 1 << 18;
        let (&header, payload) = unit.split_first()?;
        let head = unescape(payload.get(..FIRST_FIELDS).unwrap_or(payload));
        let mut fields = Fields::new(&head);
        let first = fields.unsigned().ok()?;
        let kind = fields.unsigned().ok()?;
        let set = fields.unsigned().ok()?;
        let is_intra = kind % KINDS == INTRA;
        let is_restart = unit_type(header) == UnitType::IdrSlice;
        let is_reference = header >> 5 != 0;
        let is_possible = first < MAX_MACROBLOCK && kind <= LARGEST_KIND && set <= MAX_SET;
        // switching slices are not used outside of test streams
        let is_usual = kind % KINDS <= INTRA && (!is_restart || is_intra && is_reference);
        (is_possible && is_usual).then_some(Self {
            is_first: first == 0,
            is_intra,
            set,
        })
    }
}

/// Whether these bytes can be a whole unit.
fn is_unit(unit: &[u8]) -> bool {
    const MAX_SMALL_BYTES: usize = 1024;
    const DELIMITER_BYTES: usize = 2;
    let Some((unit, (&header, payload))) = without_filling(unit).and_then(|unit| Some((unit, unit.split_first()?)))
    else {
        return false;
    };
    let is_reference = header >> 5 != 0;
    let is_possible = match unit_type(header) {
        UnitType::Slice | UnitType::IdrSlice => SliceStart::parse(unit).is_some(),
        UnitType::Message => !is_reference && is_message(payload, unit.len()),
        UnitType::SequenceSet | UnitType::PictureSet => is_reference && (4..MAX_SMALL_BYTES).contains(&unit.len()),
        UnitType::Delimiter => !is_reference && unit.len() == DELIMITER_BYTES,
        UnitType::Filler => !is_reference && payload.iter().filter(|&&byte| byte != u8::MAX).count() <= 1,
        _ => false,
    };
    is_possible && !has_forbidden_bit(header) && !has_start_code(unit)
}

/// Both have the same kind of unit and slice and the same parameter set.
fn is_alike(one: &[u8], other: &[u8]) -> bool {
    let start = SliceStart::parse(one);
    one.first() == other.first() && start.is_some() && start == SliceStart::parse(other)
}

/// All slices of a picture stand together.
fn is_later_slice(unit: &[u8]) -> bool {
    let is_slice =
        (unit.first()).is_some_and(|&header| matches!(unit_type(header), UnitType::Slice | UnitType::IdrSlice));
    is_slice && SliceStart::parse(unit).is_some_and(|slice| !slice.is_first)
}

/// Whether a unit like those before begins in the first bytes: then these are the sound in front of it.
fn begins_in_front(unit: &[u8], is_known: impl Fn(&[u8]) -> bool) -> bool {
    const SOUND_BYTES: usize = 4096;
    let starts = 1..unit.len().min(SOUND_BYTES);
    starts.into_iter().any(|start| {
        let inner = if unit[start] == 0 { unit_at(unit, start) } else { None };
        inner.is_some_and(|inner| inner.len() >= MIN_LONELY_BYTES && is_known(inner) && is_unit(inner))
    })
}

/// Sound that looks like the length of a unit makes one out of everything up to some place far behind it.
fn consists_of_units(unit: &[u8]) -> bool {
    const MANY: usize = 3;
    let (mut position, mut count, mut bytes) = (1, 0, 0);
    while let Some(found) = unit.get(position..).and_then(|rest| memchr(0, rest)) {
        let start = position + found;
        position = start + 1;
        if let Some(inner) = unit_at(unit, start).filter(|inner| inner.len() >= MIN_LONELY_BYTES && is_unit(inner)) {
            position = start + LENGTH_BYTES + inner.len();
            count += 1;
            bytes += inner.len();
        }
    }
    count >= MANY && bytes > unit.len() / 2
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
        let Some(unit) = unit_at(data, start).filter(|unit| is_unit(unit)) else {
            position = start + 1;
            continue;
        };
        let end = start + LENGTH_BYTES + unit.len();
        let is_followed = || unit_at(data, end).is_some_and(is_unit);
        let is_doubtful = || {
            let recent = || {
                pictures
                    .iter()
                    .rev()
                    .take(RECENT)
                    .filter_map(|picture| picture.slices.first())
            };
            let is_known = |unit: &[u8]| recent().any(|known| is_alike(known, unit));
            !is_known(unit) && (unit.len() < MIN_LONELY_BYTES && !is_followed() || begins_in_front(unit, is_known))
                || is_later_slice(unit)
                || consists_of_units(unit)
        };
        if last_end != Some(start) && is_doubtful() {
            position = start + 1;
            continue;
        }
        (position, last_end) = (end, Some(end));
        let is_slice = matches!(
            unit.first().map(|&header| unit_type(header)),
            Some(UnitType::Slice | UnitType::IdrSlice)
        );
        let Some(slice) = SliceStart::parse(unit).filter(|_| is_slice) else {
            continue;
        };
        if slice.is_first && (!pictures.is_empty() || slice.is_intra) {
            if pictures.len() == count {
                break;
            }
            pictures.push(Picture {
                slices: vec![unit],
                is_start: slice.is_intra,
                set: slice.set,
            });
        } else if let Some(picture) = pictures.last_mut().filter(|_| !slice.is_first) {
            picture.slices.push(unit);
        }
    }
    Ok(pictures)
}
