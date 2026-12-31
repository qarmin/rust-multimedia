//! The settings of H.264 as MP4, Matroska and FLV keep them (`avcC`, ISO/IEC 14496-15 section 5.3.3), with a wrong byte.

const VERSION: u8 = 1;
const LENGTHS_AT: usize = 4;
const LENGTHS_OF_FOUR_BYTES: u8 = 0xFF;
const COUNT_AT: usize = 5;
const ONE_SEQUENCE: u8 = 0xE1;
const SEQUENCE_SET: u8 = 0x67;
const PICTURE_SET: u8 = 0x68;
const KIND: u8 = 0x1F;

/// The rest behind so many units of a kind with their lengths.
fn behind_units(mut rest: &[u8], count: u8, kind: u8) -> Option<&[u8]> {
    for _ in 0..count {
        let (length, behind) = rest.split_first_chunk()?;
        let (unit, behind) = behind.split_at_checked(usize::from(u16::from_be_bytes(*length)))?;
        if unit.first()? & KIND != kind & KIND {
            return None;
        }
        rest = behind;
    }
    Some(rest)
}

/// Where the picture sets are counted.
fn second_count_at(record: &[u8]) -> Option<usize> {
    let sets = record.get(COUNT_AT..)?;
    let rest = behind_units(sets.get(1..)?, sets.first()? & KIND, SEQUENCE_SET)?;
    Some(record.len() - rest.len())
}

/// The bytes with reserved bits, all of them ones, that high profiles have behind the sets.
fn has_marks(rest: &[u8]) -> bool {
    matches!(rest, [0xFC..=0xFF, 0xF8..=0xFF, 0xF8..=0xFF, _, ..])
}

/// What follows at least one picture set.
fn behind_sets(record: &[u8]) -> Option<&[u8]> {
    let (&count, rest) = record.get(second_count_at(record)?..)?.split_first()?;
    behind_units(rest, count, PICTURE_SET).filter(|_| count > 0)
}

fn is_right(record: &[u8]) -> bool {
    /// What high profiles have behind the sets, but for sets of extensions.
    const LONGEST_REST: usize = 4;
    const LENGTHS_OF_THREE_BYTES: u8 = 2;
    let has_right_lengths = record
        .get(LENGTHS_AT)
        .is_some_and(|lengths| lengths & 3 != LENGTHS_OF_THREE_BYTES);
    let rest = second_count_at(record).and_then(|at| {
        let (&count, rest) = record.get(at..)?.split_first()?;
        behind_units(rest, count, PICTURE_SET)
    });
    let has_extensions = |rest: &[u8]| has_marks(rest) && rest.get(3).is_some_and(|&extensions| extensions > 0);
    record.first() == Some(&VERSION)
        && has_right_lengths
        && rest.is_some_and(|rest| rest.len() <= LONGEST_REST || has_extensions(rest))
}

/// The only byte that makes a record right in place of another one. `None` when it is right, or when more is wrong.
pub(super) fn wrong_byte(record: &[u8]) -> Option<(usize, u8)> {
    const LENGTHS: std::ops::Range<usize> = 11..1 << 12;
    if !LENGTHS.contains(&record.len()) || is_right(record) {
        return None;
    }
    let mut candidates = vec![
        (0, VERSION),
        (LENGTHS_AT, LENGTHS_OF_FOUR_BYTES),
        (COUNT_AT, ONE_SEQUENCE),
    ];
    let mut add_unit = |at: usize, kind: u8| {
        candidates.extend([(at, 0), (at + 2, kind)]);
        candidates.extend((0..=u8::MAX).map(|length| (at + 1, length)));
    };
    add_unit(COUNT_AT + 1, SEQUENCE_SET);
    if let Some(at) = second_count_at(record) {
        add_unit(at + 1, PICTURE_SET);
        candidates.push((at, 1));
    }
    let mut trial = record.to_vec();
    let mut fits = Vec::new();
    for (at, value) in candidates {
        let Some(byte) = trial.get_mut(at) else { continue };
        let old = std::mem::replace(byte, value);
        if is_right(&trial)
            && let Some(rest) = behind_sets(&trial)
        {
            fits.push((at, value, rest.is_empty(), has_marks(rest)));
        }
        if let Some(byte) = trial.get_mut(at) {
            *byte = old;
        }
    }
    let only = |is_wanted: &dyn Fn(&(usize, u8, bool, bool)) -> bool| {
        let mut wanted = fits.iter().filter(|fit| is_wanted(fit));
        let &(at, value, ..) = wanted.next()?;
        wanted.next().is_none().then_some((at, value))
    };
    // several lengths of the last set are possible, but only one leaves what programs write behind it
    only(&|_| true)
        .or_else(|| only(&|fit| fit.3))
        .or_else(|| only(&|fit| fit.2))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RECORD: [u8; 22] = [
        1, 0x64, 0, 11, 0xFF, 0xE1, 0, 5, 0x67, 0x64, 0, 11, 0xAC, 1, 0, 2, 0x68, 0xEB, 0xFD, 0xF8, 0xF8, 0,
    ];

    #[test]
    fn a_wrong_byte_is_found() {
        assert_eq!(wrong_byte(&RECORD), None);
        for at in [0, 5, 6, 7, 8, 13, 14, 15, 16] {
            for mask in [0x02, 0x04, 0x80, 0xFF] {
                let mut damaged = RECORD;
                damaged[at] ^= mask;
                // the upper bits of a unit are no part of its kind
                if !is_right(&damaged) {
                    assert_eq!(wrong_byte(&damaged), Some((at, RECORD[at])), "{at} {mask:#x}");
                }
            }
        }
        let mut damaged = RECORD;
        damaged[4] = 0xFE;
        assert_eq!(wrong_byte(&damaged), Some((4, 0xFF)));
    }

    #[test]
    fn records_of_other_programs_are_right() {
        // reserved bits that are zeros, no sets, and two of them
        let mut plain = RECORD;
        (plain[4], plain[5]) = (3, 1);
        assert_eq!(wrong_byte(&plain), None);
        assert_eq!(wrong_byte(&[1, 0x64, 0, 11, 0xFF, 0xE0, 0]), None);
        let set = &RECORD[6..13];
        let two = [&RECORD[..5], &[0xE2], set, set, &RECORD[13..]].concat();
        assert_eq!(wrong_byte(&two), None);
    }
}
