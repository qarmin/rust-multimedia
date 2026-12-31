//! The order of fragments: their numbers and their times rise through a file, which tells those of another recording inside it.

use crate::containers::mp4::boxes::{Mp4Box, kind};

const VERSION_AND_FLAGS: usize = 4;

/// The number of the fragment among those of its file.
pub(super) fn number(moof: &Mp4Box<'_>) -> Option<u32> {
    let mfhd = moof.child(kind::MFHD)?;
    let bytes = mfhd.payload.get(VERSION_AND_FLAGS..)?.first_chunk()?;
    Some(u32::from_be_bytes(*bytes))
}

/// When its first track begins, in the units of that track.
fn time(moof: &Mp4Box<'_>) -> Option<u64> {
    let tfdt = moof.child(kind::TRAF)?.child(kind::TFDT)?;
    let bytes = tfdt.payload.get(VERSION_AND_FLAGS..)?;
    if tfdt.payload.first() == Some(&0) {
        bytes.first_chunk().map(|bytes| u32::from_be_bytes(*bytes).into())
    } else {
        bytes.first_chunk().map(|bytes| u64::from_be_bytes(*bytes))
    }
}

/// Removes fragments whose number and time both contradict those of most others. `known` of them follow from the boxes; with fewer than
/// two there is nothing to tell which ones are foreign.
pub(super) fn remove_foreign(fragments: &mut Vec<Mp4Box<'_>>, known: usize) {
    const LEAST_KNOWN: usize = 2;
    if known < LEAST_KNOWN {
        return;
    }
    let by_number = rising(fragments.iter().map(|moof| number(moof).map(u64::from)));
    let by_time = rising(fragments.iter().map(time));
    let mut fits = by_number.iter().zip(&by_time).map(|(number, time)| *number || *time);
    fragments.retain(|_| fits.next().unwrap_or(true));
}

/// Which of the values belong to the longest rising row of them; those that are not there do not disturb it.
fn rising(values: impl Iterator<Item = Option<u64>>) -> Vec<bool> {
    let values: Vec<_> = values.collect();
    // the smallest value with which a row of each length ends, and what stands in front of each value in its row
    let mut ends: Vec<(u64, usize)> = Vec::new();
    let mut previous = vec![None; values.len()];
    for ((place, value), before) in values.iter().enumerate().zip(&mut previous) {
        let Some(value) = *value else { continue };
        let length = ends.partition_point(|&(end, _)| end < value);
        *before = length
            .checked_sub(1)
            .and_then(|last| ends.get(last))
            .map(|&(_, place)| place);
        match ends.get_mut(length) {
            Some(end) => *end = (value, place),
            None => ends.push((value, place)),
        }
    }
    let mut is_in: Vec<_> = values.iter().map(Option::is_none).collect();
    let mut next = ends.last().map(|&(_, place)| place);
    while let Some(place) = next {
        if let Some(is_in) = is_in.get_mut(place) {
            *is_in = true;
        }
        next = previous.get(place).copied().flatten();
    }
    is_in
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        containers::{Demuxer, Mp4Demuxer},
        limits::{Cancel, Limits},
    };

    fn count_packets(data: &[u8]) -> usize {
        let mut demuxer = Mp4Demuxer::new(data, Limits::default(), &Cancel::default()).unwrap();
        let mut count = 0;
        while demuxer.next_packet().is_ok_and(|packet| packet.is_some()) {
            count += 1;
        }
        count
    }

    #[test]
    fn a_fragment_of_another_place_inside_the_data_is_left_out() {
        const HEAD: usize = 4;
        let data: &[u8] = include_bytes!("../../../../tests/corpus/mp4/dash.mp4");
        let names = memchr::memmem::find_iter(data, &kind::MOOF);
        let starts: Vec<_> = names.map(|name| name - HEAD).collect();
        let [first, second, .., last] = starts[..] else {
            panic!("{starts:?}")
        };
        let middle = last.midpoint(data.len());
        let changed = [&data[..middle], &data[first..second], &data[middle..]].concat();
        assert_eq!(count_packets(&changed), count_packets(data));
    }

    #[test]
    fn the_longest_rising_row_is_found() {
        let row = |values: &[u64]| rising(values.iter().map(|&value| (value > 0).then_some(value)));
        assert_eq!(
            row(&[1, 2, 90, 91, 3, 4, 5]),
            [true, true, false, false, true, true, true]
        );
        assert_eq!(row(&[4, 5, 2, 0, 6]), [true, true, false, true, true]);
        assert!(row(&[]).is_empty());
        assert_eq!(row(&[7, 7]).iter().filter(|&&is_in| is_in).count(), 1);
    }
}
