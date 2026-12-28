//! Values in the notes at the start of a file, found by name: others in between may be of any type.

const IS_NUMBER: u8 = 0;
pub(super) const NUMBER_BYTES: usize = 8;
pub(super) const DURATION: &str = "duration";

pub(super) fn told_seconds(notes: &[u8]) -> Option<f64> {
    number(value_of(notes, DURATION)?.1)
}

/// Behind the name of an entry of the notes.
pub(super) fn value_of<'a>(notes: &'a [u8], name: &str) -> Option<(usize, &'a [u8])> {
    let named = [&(name.len() as u16).to_be_bytes(), name.as_bytes()].concat();
    let place = notes.windows(named.len()).position(|bytes| bytes == named)? + named.len();
    Some((place, notes.get(place..)?))
}

pub(super) fn number(value: &[u8]) -> Option<f64> {
    let (&kind, number) = value.split_first()?;
    (kind == IS_NUMBER).then_some(f64::from_be_bytes(*number.first_chunk::<NUMBER_BYTES>()?))
}
