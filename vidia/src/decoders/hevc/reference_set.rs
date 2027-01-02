//! Sets of short-term reference pictures, ITU-T H.265 clauses 7.3.7 and 7.4.8.

use crate::decoders::{
    common::bit_writer::BitWriter,
    hevc::{
        fault::{Outcome, ensure},
        sequence::MAX_STORED_PICTURES,
        unit::Fields,
    },
};

const WHAT: &str = "HEVC reference picture set";
const MAX_DISTANCE: u32 = 1 << 15;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Difference of the picture order counts.
    pub distance: i32,
    /// Whether the current picture refers to it, not only later ones.
    pub is_used: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReferenceSet {
    /// Shown before the current picture, the closest first.
    pub before: Vec<Entry>,
    pub after: Vec<Entry>,
    /// Entries of the set that this one was predicted from, none for an explicit one.
    pub source_count: usize,
}

impl ReferenceSet {
    pub const fn count(&self) -> usize {
        self.before.len() + self.after.len()
    }

    /// As an explicit set in the header of a slice, `follows_others` when the sequence has sets.
    pub fn write(&self, writer: &mut BitWriter, follows_others: bool) {
        if follows_others {
            writer.u(1, 0);
        }
        writer.ue(self.before.len() as u32).ue(self.after.len() as u32);
        for side in [&self.before, &self.after] {
            let mut last = 0;
            for entry in side {
                writer
                    .ue(entry.distance.abs_diff(last).saturating_sub(1))
                    .u(1, entry.is_used.into());
                last = entry.distance;
            }
        }
    }

    fn entry(&self, index: usize) -> Entry {
        let entry = self.before.get(index);
        *entry.unwrap_or_else(|| &self.after[index - self.before.len()])
    }
}

/// `earlier` are the sets of the sequence in front of this one, all of them for a set `in_slice`.
pub fn parse_reference_set(fields: &mut Fields<'_>, earlier: &[ReferenceSet], in_slice: bool) -> Outcome<ReferenceSet> {
    let is_predicted = !earlier.is_empty() && fields.flag();
    let set = if is_predicted {
        let back = if in_slice {
            fields.up_to(earlier.len() as u32 - 1, WHAT)? as usize + 1
        } else {
            1
        };
        parse_predicted(fields, &earlier[earlier.len() - back])?
    } else {
        parse_explicit(fields)?
    };
    ensure(set.count() < MAX_STORED_PICTURES as usize, WHAT)?;
    Ok(set)
}

fn parse_explicit(fields: &mut Fields<'_>) -> Outcome<ReferenceSet> {
    let count_before = fields.up_to(MAX_STORED_PICTURES - 1, WHAT)?;
    let count_after = fields.up_to(MAX_STORED_PICTURES - 1, WHAT)?;
    let mut parse_side = |count: u32, sign: i32| -> Outcome<Vec<Entry>> {
        let mut distance = 0;
        let entry = |_| {
            distance += sign * (fields.up_to(MAX_DISTANCE - 1, WHAT)? as i32 + 1);
            Ok(Entry {
                distance,
                is_used: fields.flag(),
            })
        };
        (0..count).map(entry).collect()
    };
    Ok(ReferenceSet {
        before: parse_side(count_before, -1)?,
        after: parse_side(count_after, 1)?,
        source_count: 0,
    })
}

/// Formulas 7-61 and 7-62: the source set moved by a distance, with the source picture itself as one more entry.
fn parse_predicted(fields: &mut Fields<'_>, source: &ReferenceSet) -> Outcome<ReferenceSet> {
    let is_negative = fields.flag();
    let distance = fields.up_to(MAX_DISTANCE - 1, WHAT)? as i32 + 1;
    let shift = if is_negative { -distance } else { distance };
    let mut moved = |index: Option<usize>| {
        let is_used = fields.flag();
        let is_kept = is_used || fields.flag();
        let distance = index.map_or(0, |index| source.entry(index).distance) + shift;
        is_kept.then_some(Entry { distance, is_used })
    };
    let entries: Vec<_> = (0..source.count()).map(|index| moved(Some(index))).collect();
    let own = moved(None);
    let (before, after) = entries.split_at(source.before.len());
    let is_before = |entry: &Entry| entry.distance < 0;
    let is_after = |entry: &Entry| entry.distance > 0;
    let set = ReferenceSet {
        before: after
            .iter()
            .rev()
            .chain([&own])
            .chain(before)
            .flatten()
            .copied()
            .filter(is_before)
            .collect(),
        after: before
            .iter()
            .rev()
            .chain([&own])
            .chain(after)
            .flatten()
            .copied()
            .filter(is_after)
            .collect(),
        source_count: source.count(),
    };
    let is_limited = |entries: &[Entry]| {
        entries
            .iter()
            .all(|entry| entry.distance.unsigned_abs() <= MAX_DISTANCE * MAX_STORED_PICTURES)
    };
    ensure(is_limited(&set.before) && is_limited(&set.after), WHAT)?;
    Ok(set)
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn entry(distance: i32, is_used: bool) -> Entry {
        Entry { distance, is_used }
    }

    #[test]
    fn a_written_set_is_read_again() {
        let set = ReferenceSet {
            before: vec![entry(-2, true), entry(-9, false)],
            after: vec![entry(1, true), entry(300, true)],
            source_count: 0,
        };
        let mut writer = BitWriter::default();
        set.write(&mut writer, true);
        let data = writer.finish();
        let read = parse_reference_set(&mut Fields::new(&data), &[ReferenceSet::default()], true);
        assert_eq!(read, Ok(set));
    }

    #[test]
    fn explicit_and_predicted_sets() {
        // 2 before (1 used, 2 more unused), 1 after (3 used)
        let bits = "011 010 1 1 010 0 011 1";
        let data = pack(bits);
        let first = parse_reference_set(&mut Fields::new(&data), &[], false).expect("valid");
        assert_eq!(first.before, [entry(-1, true), entry(-3, false)]);
        assert_eq!(first.after, [entry(3, true)]);

        // moved by -2: -3 used, -5 dropped, 1 kept but unused, -2 used
        let data = pack("1 1 010 1 00 01 1");
        let second = parse_reference_set(&mut Fields::new(&data), &[first], false).expect("valid");
        assert_eq!(second.before, [entry(-2, true), entry(-3, true)]);
        assert_eq!(second.after, [entry(1, false)]);
    }

    fn pack(bits: &str) -> Vec<u8> {
        let mut bits: Vec<u8> = bits.bytes().filter(|&bit| bit != b' ').map(|bit| bit - b'0').collect();
        bits.resize(bits.len().next_multiple_of(8), 0);
        bits.chunks(8)
            .map(|byte| byte.iter().fold(0, |value, bit| value << 1 | bit))
            .collect()
    }
}
