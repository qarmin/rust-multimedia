//! Other references for pictures whose own ones are lost.

use super::DamagedSlice;
use crate::decoders::hevc::{
    picture_buffer::KnownPicture,
    reference_set::{Entry, ReferenceSet},
    slice_header::{SliceHeader, SliceKind},
};

/// What the headers of a picture tell about its references.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Demand {
    Met,
    /// Met with another set.
    With(ReferenceSet),
    /// Never met.
    Unmet,
}

/// The place of a picture in the video.
#[derive(Clone, Copy)]
pub struct Moment {
    /// Picture order count.
    pub order: i32,
    pub pts: Option<i64>,
    /// It does not need any reference itself.
    pub is_random_access: bool,
}

pub fn demand(slices: &[DamagedSlice<'_>], known: &[KnownPicture], moment: Moment) -> Demand {
    let mut headers = slices.iter().filter_map(|slice| slice.segment.header.as_ref());
    let Some(first) = headers.clone().next() else {
        return Demand::Unmet;
    };
    if first.long_term.iter().any(|entry| entry.is_used) && !moment.is_random_access {
        let has_long_term = known.iter().any(|picture| picture.is_long_term);
        return if has_long_term { Demand::Met } else { Demand::Unmet };
    }
    let orders: Vec<_> = known.iter().filter(|picture| !picture.is_long_term).collect();
    let is_known = |entry: &Entry| {
        let wanted = moment.order.wrapping_add(entry.distance);
        orders.iter().any(|picture| picture.order == wanted)
    };
    // decoders refuse a second picture with the same number, which only a loss in between can bring
    if known.iter().any(|picture| picture.order == moment.order) {
        return Demand::Unmet;
    }
    let old = &first.references;
    if old.before.iter().chain(&old.after).all(is_known) {
        return Demand::Met;
    }
    // numbers that began anew at a lost picture do not tell which one is near
    let is_in_order = |picture: &&KnownPicture| {
        let times = picture.pts.zip(moment.pts);
        times.is_none_or(|(other, own)| (other < own) == (picture.order < moment.order))
    };
    if !moment.is_random_access && !orders.iter().all(is_in_order) {
        return Demand::Unmet;
    }
    let distances = orders.iter().map(|picture| picture.order.wrapping_sub(moment.order));
    let distances: Vec<_> = distances.filter(|&distance| distance != 0).collect();
    let new = replaced(old, &distances, moment.is_random_access);
    let count = |set: &ReferenceSet| {
        set.before
            .iter()
            .chain(&set.after)
            .filter(|entry| entry.is_used)
            .count()
    };
    let is_enough = moment.is_random_access || count(&new) > 0;
    // the lists would be told in another number of bits
    let is_told_alike = |header: &SliceHeader| {
        header.kind == SliceKind::Intra || header.list_entries.iter().all(Option::is_none) || count(&new) == count(old)
    };
    let has_choice = slices.iter().any(|slice| slice.set.modifies_lists);
    if is_enough
        && (!has_choice || count(&new) == count(old) || count(old) < 2 || headers.all(is_told_alike) && count(&new) > 1)
    {
        Demand::With(new)
    } else {
        Demand::Unmet
    }
}

/// The set with the nearest pictures in the place of those that do not exist.
fn replaced(old: &ReferenceSet, known: &[i32], needs_none: bool) -> ReferenceSet {
    let entries = || old.before.iter().chain(&old.after);
    let is_known = |entry: &&Entry| known.contains(&entry.distance);
    let mut new: Vec<_> = entries().filter(is_known).copied().collect();
    for lost in entries().filter(|entry| entry.is_used && !needs_none && !known.contains(&entry.distance)) {
        let is_free = |distance: &&i32| !new.iter().any(|entry| entry.is_used && entry.distance == **distance);
        let nearest = known
            .iter()
            .filter(is_free)
            .min_by_key(|distance| distance.abs_diff(lost.distance));
        let Some(&distance) = nearest else { break };
        new.retain(|entry| entry.distance != distance);
        new.push(Entry {
            distance,
            is_used: true,
        });
    }
    new.sort_unstable_by_key(|entry| entry.distance.unsigned_abs());
    let (before, after) = new.into_iter().partition(|entry| entry.distance < 0);
    ReferenceSet {
        before,
        after,
        source_count: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn entry(distance: i32, is_used: bool) -> Entry {
        Entry { distance, is_used }
    }

    #[test]
    fn the_nearest_picture_takes_the_place_of_a_lost_one() {
        let old = ReferenceSet {
            before: vec![entry(-1, true), entry(-4, false), entry(-8, true)],
            after: vec![entry(3, true)],
            source_count: 0,
        };
        let new = replaced(&old, &[-2, -4, -8], false);
        assert_eq!(new.before, [entry(-2, true), entry(-4, true), entry(-8, true)]);
        assert_eq!(new.after, []);
        let none = replaced(&old, &[-4], true);
        assert_eq!((none.before, none.after), (vec![entry(-4, false)], Vec::new()));
        assert_eq!(replaced(&old, &[], false).count(), 0);
    }
}
