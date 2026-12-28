//! When pictures are shown, where a file tells it only for some of them or only when they are decoded.

use crate::codecs::Place;

/// What the packet of a picture tells about its time.
#[derive(Debug, Clone, Copy)]
pub(super) struct Told {
    pub(super) pts: Option<i64>,
    pub(super) dts: Option<i64>,
    pub(super) is_bidirectional: bool,
    /// Another picture is packed behind it, which is shown first.
    pub(super) has_packed: bool,
}

/// Times found through the order in which pictures are shown.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Ordered {
    pub(super) shown: Vec<i64>,
    /// The file has told when they are decoded.
    pub(super) had_decoding_times: bool,
}

/// `None` when the times that are told fit this order as they are, or do not fit any.
pub(super) fn by_order(times: &[Told], places: &[Place], step: i64) -> Option<Ordered> {
    /// Decoders keep no more pictures than this back.
    const MOST_WAITING: usize = 16;
    let mut order: Vec<usize> = (0..places.len()).collect();
    order.sort_by_key(|&index| places.get(index));
    let is_far = |(rank, index): (usize, &usize)| index.saturating_sub(rank) > MOST_WAITING;
    if times.len() != places.len() || places.is_sorted() || (0..).zip(&order).any(is_far) {
        return None;
    }
    let had_decoding_times = times.iter().all(|told| told.pts.is_some());
    let mut slots: Vec<Option<i64>> = if had_decoding_times {
        times.iter().map(|told| told.pts).collect()
    } else {
        let told = order.iter().map(|&index| times.get(index)?.pts);
        told.collect()
    };
    if !slots.iter().flatten().is_sorted() || !interpolate(&mut slots, step) {
        return None;
    }
    let mut shown = vec![0; times.len()];
    for (index, time) in order.into_iter().zip(slots) {
        *shown.get_mut(index)? = time?;
    }
    Some(Ordered {
        shown,
        had_decoding_times,
    })
}

/// Fills gaps in times with what lies between them.
pub(super) fn interpolate(times: &mut [Option<i64>], step: i64) -> bool {
    let count = times.len();
    let known: Vec<(usize, i64)> = (0..)
        .zip(times.iter())
        .filter_map(|(index, time)| Some((index, (*time)?)))
        .collect();
    let Some((&(first, start), &(last, end))) = known.first().zip(known.last()) else {
        return false;
    };
    let mut put = |index: usize, time: i64| {
        if let Some(slot) = times.get_mut(index) {
            slot.get_or_insert(time);
        }
    };
    for index in 0..first {
        put(index, start.saturating_sub((first - index) as i64 * step));
    }
    for pair in known.windows(2) {
        let &[(from, start), (to, end)] = pair else { continue };
        for index in from + 1..to {
            let share = (index - from) as f64 / (to - from) as f64;
            put(
                index,
                start.saturating_add(((end.saturating_sub(start)) as f64 * share) as i64),
            );
        }
    }
    for index in last + 1..count {
        put(index, end.saturating_add((index - last) as i64 * step));
    }
    true
}

/// Old containers have only one time for each packet, even when pictures are shown in another order.
pub(super) fn has_decoding_times(times: &[Told]) -> bool {
    let has_bidirectional = times.iter().any(|told| told.is_bidirectional);
    let mut known = times.iter().map(|told| told.pts);
    has_bidirectional && known.all(|pts| pts.is_some()) && times.is_sorted_by_key(|told| told.pts)
}

/// When pictures are shown. Program streams give a time to only some of them; the others are counted by the order in
/// which they are decoded, in which each that others refer to waits for the next of its kind. Where some have another one
/// packed behind them, the rest is shown as it is decoded.
pub(super) fn display_times(times: &[Told], is_counted: bool, step: i64) -> Option<Vec<i64>> {
    if !is_counted && times.iter().all(|told| told.pts.is_some()) {
        return Some(times.iter().filter_map(|told| told.pts).collect());
    }
    let has_bidirectional = times.iter().any(|told| told.is_bidirectional);
    // without a change of the order the two times only differ by a delay
    let decoded = times.iter().map(|told| match told.dts {
        Some(dts) if has_bidirectional => Some(dts),
        _ => told.pts,
    });
    let mut decoded: Vec<_> = decoded.collect();
    interpolate(&mut decoded, step).then_some(())?;
    let decoded: Vec<i64> = decoded.into_iter().flatten().collect();
    let is_packed = times.iter().any(|told| told.has_packed);
    // whether anything lies between the picture and the next one that others refer to
    let mut has_between = false;
    let mut shown = Vec::with_capacity(decoded.len());
    let mut next = decoded.last().map_or(0, |&last| last.saturating_add(step));
    for (told, &dts) in times.iter().zip(&decoded).rev() {
        let waits = has_bidirectional && (!is_packed || told.has_packed || has_between);
        let time = if waits && !told.is_bidirectional { next } else { dts };
        has_between = told.is_bidirectional;
        if !told.is_bidirectional {
            next = dts;
        }
        shown.push(told.pts.filter(|_| !is_counted).unwrap_or(time));
    }
    shown.reverse();
    if has_bidirectional && !is_counted {
        before_followers(&mut shown, times, step);
    }
    Some(shown)
}

/// A picture whose time is not told comes before the next one that others refer to and everything between the two, which
/// is decoded behind both.
fn before_followers(shown: &mut [i64], times: &[Told], step: i64) {
    /// Larger differences are jumps of the clock.
    const MOST_STEPS: i64 = 16;
    for index in 0..times.len() {
        let is_known = |told: &Told| told.pts.is_some() || told.is_bidirectional;
        if times.get(index).is_none_or(is_known) {
            continue;
        }
        let mut others = 0;
        let behind = times.iter().skip(index + 1).take_while(|told| {
            others += usize::from(!told.is_bidirectional);
            others <= 1
        });
        let followers = behind.skip_while(|told| told.is_bidirectional);
        let first = followers.filter_map(|told| told.pts).min();
        if let (Some(slot), Some(first)) = (shown.get_mut(index), first) {
            let latest = first.saturating_sub(step);
            if slot.saturating_sub(latest) <= MOST_STEPS * step {
                *slot = latest.min(*slot);
            }
        }
    }
}

/// Players show the first picture at the time of the first packet, the second at that of the second and so on.
pub(super) fn without_delay(shown: &mut [i64], times: &[Told]) {
    let mut order: Vec<usize> = (0..shown.len()).collect();
    order.sort_by_key(|&index| shown.get(index).copied());
    for (index, told) in order.into_iter().zip(times) {
        if let (Some(slot), Some(pts)) = (shown.get_mut(index), told.pts) {
            *slot = pts;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(times: &[Option<i64>]) -> Vec<Told> {
        let told = times.iter().map(|&pts| Told {
            pts,
            dts: None,
            is_bidirectional: false,
            has_packed: false,
        });
        told.collect()
    }

    fn places(counts: &[i64]) -> Vec<Place> {
        counts.iter().map(|&count| Place { sequence: 1, count }).collect()
    }

    #[test]
    fn pictures_get_their_times_by_order() {
        let order = places(&[0, 8, 4, 2, 6]);
        let counted = by_order(&told(&[Some(0), Some(1), Some(2), Some(3), Some(4)]), &order, 1).unwrap();
        assert_eq!((counted.shown, counted.had_decoding_times), (vec![0, 4, 2, 1, 3], true));
        let filled = by_order(&told(&[Some(10), Some(50), None, None, None]), &order, 10).unwrap();
        assert_eq!(
            (filled.shown, filled.had_decoding_times),
            (vec![10, 50, 30, 20, 40], false)
        );
    }

    #[test]
    fn packed_pictures_come_first() {
        let packet = |pts, is_bidirectional, has_packed| Told {
            pts: Some(pts),
            dts: None,
            is_bidirectional,
            has_packed,
        };
        // the second one has a picture with it, whose empty packet comes next; that of the last one is missing
        let packets = [
            packet(0, false, false),
            packet(1, false, true),
            packet(2, false, false),
            packet(3, false, false),
            packet(4, true, false),
            packet(5, false, true),
        ];
        assert_eq!(display_times(&packets, true, 1), Some(vec![0, 2, 2, 5, 4, 6]));
    }

    #[test]
    fn times_between_others_have_the_same_delay() {
        let packet = |pts: Option<i64>| Told {
            pts,
            dts: pts.map(|pts| pts - 1),
            is_bidirectional: false,
            has_packed: false,
        };
        let packets = [Some(1), None, Some(3), None].map(packet);
        assert_eq!(display_times(&packets, false, 1), Some(vec![1, 2, 3, 4]));
    }

    #[test]
    fn untold_pictures_come_before_what_follows_them() {
        let packet = |pts, is_bidirectional| Told {
            pts,
            dts: None,
            is_bidirectional,
            has_packed: false,
        };
        let packets = [
            packet(None, false),
            packet(Some(4), false),
            packet(Some(3), true),
            packet(Some(6), false),
            packet(Some(5), true),
        ];
        assert_eq!(display_times(&packets, false, 1), Some(vec![2, 4, 3, 6, 5]));
    }

    #[test]
    fn times_that_are_right_stay() {
        let order = places(&[0, 4, 2]);
        assert_eq!(by_order(&told(&[Some(0), Some(2), Some(1)]), &order, 1), None);
        assert_eq!(by_order(&told(&[Some(0), None, Some(1)]), &places(&[0, 1, 2]), 1), None);
        assert_eq!(by_order(&told(&[Some(5), Some(2), None]), &places(&[0, 4, 2]), 1), None);
    }
}
