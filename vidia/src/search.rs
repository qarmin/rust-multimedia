//! Searching whole files. A search that has to stop finds nothing more, so whoever uses the result asks the [`Cancel`]
//! afterwards.

use crate::limits::Cancel;

/// Bytes searched between two questions whether to stop: a small part of a second even on a slow disk.
#[cfg(any(
    feature = "mp4",
    feature = "mkv",
    feature = "avi",
    feature = "mpegts",
    feature = "mpegps",
    feature = "ogg",
    feature = "mxf",
    feature = "av1",
    feature = "repair"
))]
const PIECE: usize = 8 << 20;
/// Places looked at one by one between two questions.
#[cfg(any(feature = "avi", feature = "flv"))]
const PLACES: usize = 1 << 16;

/// Offsets of all places behind `from` that hold these bytes, which do not overlap.
#[cfg(any(
    feature = "mp4",
    feature = "mkv",
    feature = "avi",
    feature = "mpegts",
    feature = "mpegps",
    feature = "ogg",
    feature = "mxf",
    feature = "av1",
    feature = "repair"
))]
pub(crate) fn occurrences<'d, 'n: 'd>(
    data: &'d [u8],
    from: usize,
    needle: &'n [u8],
    cancel: &'d Cancel,
) -> impl Iterator<Item = usize> + use<'d, 'n> {
    let finder = memchr::memmem::Finder::new(needle);
    let mut position = from;
    std::iter::from_fn(move || {
        while !cancel.is_cancelled() {
            let rest = data.get(position..)?;
            // a place at the border is whole in one of both pieces
            let end = rest.len().min(PIECE + needle.len());
            if let Some(found) = finder.find(rest.get(..end)?) {
                let found = position + found;
                position = found + needle.len().max(1);
                return Some(found);
            }
            if end == rest.len() {
                return None;
            }
            position += PIECE;
        }
        None
    })
}

/// The first number for which the test holds.
#[cfg(any(feature = "avi", feature = "flv"))]
pub(crate) fn first_place(
    range: std::ops::Range<usize>,
    cancel: &Cancel,
    test: impl Fn(usize) -> bool,
) -> Option<usize> {
    let mut start = range.start;
    while start < range.end && !cancel.is_cancelled() {
        let end = range.end.min(start.saturating_add(PLACES));
        if let Some(found) = (start..end).find(|&place| test(place)) {
            return Some(found);
        }
        start = end;
    }
    None
}

/// The only byte in which two strings of the same length differ.
#[cfg(any(feature = "mkv", feature = "avi", feature = "mp4"))]
pub(crate) fn only_difference(right: &[u8], found: &[u8]) -> Option<(usize, u8)> {
    if right.len() != found.len() {
        return None;
    }
    let mut different = right
        .iter()
        .zip(found)
        .enumerate()
        .filter(|(_, (right, found))| right != found);
    let (at, (&right, _)) = different.next()?;
    different.next().is_none().then_some((at, right))
}

#[cfg(all(test, feature = "avi"))]
mod tests {
    use super::*;

    #[test]
    fn borders_of_pieces_hide_nothing() {
        let mut data = vec![0; 2 * PIECE + 100];
        let places = [0, 5, PIECE - 1, PIECE + 7, 2 * PIECE - 3, 2 * PIECE + 97];
        for place in places {
            data[place..place + 3].copy_from_slice(b"abc");
        }
        let cancel = Cancel::default();
        assert!(occurrences(&data, 0, b"abc", &cancel).eq(places));
        assert!(occurrences(&data, 6, b"abc", &cancel).eq(places[2..].iter().copied()));
        assert_eq!(
            first_place(1..data.len(), &cancel, |place| data[place] == b'a'),
            Some(5)
        );
        assert_eq!(
            first_place(9..PLACES * 3, &cancel, |place| place == PLACES * 2),
            Some(PLACES * 2)
        );
        cancel.cancel();
        assert_eq!(occurrences(&data, 0, b"abc", &cancel).next(), None);
        assert_eq!(first_place(0..9, &cancel, |_| true), None);
    }
}
