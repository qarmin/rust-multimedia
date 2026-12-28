//! When the pictures of H.264 and HEVC are shown whose offsets of composition are lost: their slices tell the order.

use std::{collections::BTreeMap, ops::Range};

use super::{Mp4Demuxer, NOTHING_NEW, Sample};
use crate::{
    codecs::{Order, Place},
    containers::Demuxer,
    error::{Error, Result},
};

/// By track and number of the sample, both counted from zero.
pub(super) type Compositions = BTreeMap<(usize, usize), i32>;

impl Mp4Demuxer<'_> {
    /// Returns whether any time was found again. The places of the samples have to be right before.
    pub(super) fn find_lost_order(&mut self) -> Result<bool> {
        self.compositions.clear();
        let mut found = Compositions::new();
        for index in 0..self.tracks.len() {
            let table = self.tracks.get(index).and_then(|track| track.table.as_ref());
            let lost = table.and_then(|table| table.composition.as_ref()?.filled());
            if let Some(lost) = lost
                && let Some(compositions) = self.order_of(index, &lost)?
            {
                found.extend(compositions.map(|(number, composition)| ((index, number), composition)));
            }
        }
        self.compositions = found;
        self.rewind();
        Ok(!self.compositions.is_empty())
    }

    /// Offsets of the lost samples, unless a slice cannot be read or those that are known tell another order.
    fn order_of(
        &mut self,
        index: usize,
        lost: &Range<usize>,
    ) -> Result<Option<impl Iterator<Item = (usize, i32)> + use<>>> {
        self.rewind();
        let mut samples: Vec<Sample> = Vec::new();
        while let Some((track, sample)) = self.next_sample() {
            self.cancel.check()?;
            if track == index {
                samples.push(sample);
            }
        }
        let Some(track) = self.tracks.get(index) else {
            return Ok(None);
        };
        let mut order = Order::new(&track.info);
        let mut places = Vec::with_capacity(samples.len());
        for sample in &samples {
            self.cancel.check()?;
            let place = match self.packet(track, *sample, NOTHING_NEW) {
                Ok(packet) => order.place(&packet),
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(_) => None,
            };
            let Some(place) = place else { return Ok(None) };
            places.push(place);
        }
        let times: Vec<_> = samples.iter().map(|sample| sample.dts).collect();
        let known: Vec<_> = samples.iter().map(|sample| sample.composition).collect();
        let hidden = track.shifts.at(0).saturating_neg();
        let found = compositions(&places, &times, &known, lost, hidden);
        let lost = lost.clone();
        Ok(found.map(|found| lost.clone().zip(found.into_iter().skip(lost.start))))
    }
}

/// Pictures take the times of decoding in the order in which they are shown, all later by the same time. That follows from the samples that are
/// known, or else is what the edit list hides at the start, but at least as much as any picture needs to be decoded before it is shown.
fn compositions(places: &[Place], times: &[i64], known: &[i32], lost: &Range<usize>, hidden: i64) -> Option<Vec<i32>> {
    let mut shown: Vec<_> = (0..places.len()).collect();
    shown.sort_by_key(|&number| places.get(number));
    let mut offsets = vec![0; places.len()];
    for (&number, slot) in shown.iter().zip(times) {
        *offsets.get_mut(number)? = slot - times.get(number)?;
    }
    let is_known = |number: &usize| !lost.contains(number);
    let mut delays = (0..places.len())
        .filter(is_known)
        .filter_map(|number| Some(i64::from(*known.get(number)?) - offsets.get(number)?));
    let delay = if let Some(delay) = delays.next() {
        delays.all(|other| other == delay).then_some(delay)?
    } else {
        offsets.iter().map(|offset| -offset).max()?.max(hidden)
    };
    let all = offsets.into_iter().map(|offset| i32::try_from(offset + delay).ok());
    all.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_follow_from_the_order_of_the_pictures() {
        // two groups of a key picture, a P picture and two B pictures between them
        let places: Vec<_> = [(1, 0), (1, 6), (1, 2), (1, 4), (2, 0), (2, 6), (2, 2), (2, 4)]
            .map(|(sequence, count)| Place { sequence, count })
            .to_vec();
        let times: Vec<_> = (0..8).map(|number| number * 10).collect();
        let right = [10, 30, 0, 0, 10, 30, 0, 0];
        let find = |known: &[i32], lost: Range<usize>, hidden| compositions(&places, &times, known, &lost, hidden);
        assert_eq!(find(&[10, 30, 9, 9, 9, 9, 0, 0], 2..6, 0).as_deref(), Some(&right[..]));
        assert_eq!(find(&[9; 8], 0..8, 0).as_deref(), Some(&right[..]));
        assert_eq!(find(&[9; 8], 0..8, 20), Some(right.map(|offset| offset + 10).to_vec()));
        // what is known does not fit
        assert_eq!(find(&[10, 20, 9, 9, 9, 9, 0, 0], 2..6, 0), None);
    }
}
