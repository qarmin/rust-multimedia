//! Pictures of H.264 that all references are forgotten with, which start the count anew without being key pictures.

use super::super::sets::golomb;
use crate::decoders::common::bit_reader::BitReader;

/// So much of a unit has everything up to the marking, even with weights for all references.
pub(super) const MOST_BYTES: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    P,
    B,
    Intra,
}

impl Kind {
    const fn of(slice_type: u32) -> Self {
        match slice_type % 5 {
            0 | 3 => Self::P,
            1 => Self::B,
            _ => Self::Intra,
        }
    }
}

/// What a picture parameter set tells about the part of a slice header in front of the marking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct Marking {
    /// References of each list, one less, unless a slice tells other numbers.
    references: [u32; 2],
    p_has_weights: bool,
    b_has_weights: bool,
    has_redundant_pictures: bool,
}

impl Marking {
    /// The rest of the set from the number of slice groups on, ITU-T H.264 section 7.3.2.2.
    pub(super) fn read(reader: &mut BitReader<'_>) -> Option<Self> {
        const MOST_GROUPS: u32 = 8;
        const EXPLICIT: u32 = 1;
        let more_groups = golomb(reader);
        if more_groups >= MOST_GROUPS {
            return None;
        }
        if more_groups > 0 {
            skip_groups(reader, more_groups);
        }
        let references = [golomb(reader), golomb(reader)];
        let p_has_weights = reader.flag();
        let b_has_weights = reader.read(2) == EXPLICIT;
        for _quantizer in 0..3 {
            golomb(reader);
        }
        let _has_filter_control = reader.flag();
        let _has_constrained_intra = reader.flag();
        let has_redundant_pictures = reader.flag();
        (!reader.is_overread()).then_some(Self {
            references,
            p_has_weights,
            b_has_weights,
            has_redundant_pictures,
        })
    }

    /// Whether the slice of a reference picture that is no IDR picture has the operation 5; `reader` stands behind the counts of
    /// the picture, sections 7.3.3 and 7.3.3.1 to 7.3.3.3.
    pub(super) fn forgets_all(&self, reader: &mut BitReader<'_>, slice_type: u32, has_chroma: bool) -> bool {
        const FORGET_ALL: u32 = 5;
        let kind = Kind::of(slice_type);
        let lists = match kind {
            Kind::Intra => 0,
            Kind::P => 1,
            Kind::B => 2,
        };
        if self.has_redundant_pictures {
            golomb(reader);
        }
        if kind == Kind::B {
            let _is_direct_spatial = reader.flag();
        }
        let mut references = self.references;
        if lists > 0 && reader.flag() {
            for count in references.iter_mut().take(lists) {
                *count = golomb(reader);
            }
        }
        for _ in 0..lists {
            skip_order(reader);
        }
        let has_weights = match kind {
            Kind::P => self.p_has_weights,
            Kind::B => self.b_has_weights,
            Kind::Intra => false,
        };
        if has_weights {
            skip_weights(reader, references.iter().take(lists), has_chroma);
        }
        let is_adaptive = reader.flag();
        while is_adaptive && !reader.is_overread() {
            let numbers = match golomb(reader) {
                0 => return false,
                FORGET_ALL => return !reader.is_overread(),
                3 => 2,
                _ => 1,
            };
            for _ in 0..numbers {
                golomb(reader);
            }
        }
        false
    }
}

fn skip_groups(reader: &mut BitReader<'_>, more_groups: u32) {
    match golomb(reader) {
        0 => {
            for _ in 0..=more_groups {
                golomb(reader);
            }
        }
        2 => {
            for _ in 0..2 * more_groups {
                golomb(reader);
            }
        }
        3..=5 => {
            let _direction = reader.flag();
            golomb(reader);
        }
        6 => {
            let units = u64::from(golomb(reader)) + 1;
            let bits = u64::from(more_groups.ilog2() + 1);
            reader.skip(u32::try_from(units * bits).unwrap_or(u32::MAX));
        }
        _ => {}
    }
}

/// `ref_pic_list_modification` of one list.
fn skip_order(reader: &mut BitReader<'_>) {
    const END: u32 = 3;
    if reader.flag() {
        while !reader.is_overread() && golomb(reader) != END {
            golomb(reader);
        }
    }
}

/// `pred_weight_table`; `references` are the numbers of references, one less.
fn skip_weights<'r>(reader: &mut BitReader<'_>, references: impl Iterator<Item = &'r u32>, has_chroma: bool) {
    /// Weight and offset of luma, and of both planes of chroma.
    const LUMA: u32 = 2;
    const CHROMA: u32 = 4;
    let planes = if has_chroma { &[LUMA, CHROMA][..] } else { &[LUMA] };
    for _denominator in planes {
        golomb(reader);
    }
    for &more in references {
        for _ in 0..=more {
            if reader.is_overread() {
                return;
            }
            for &numbers in planes {
                if reader.flag() {
                    for _ in 0..numbers {
                        golomb(reader);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bits written as text, with spaces between the fields.
    fn bytes(fields: &str) -> Vec<u8> {
        let bits: Vec<_> = fields.bytes().filter(|&bit| bit != b' ').collect();
        let bytes = bits.chunks(8).map(|byte| {
            let value = byte.iter().fold(0, |value, &bit| value << 1 | (bit - b'0'));
            value << (8 - byte.len())
        });
        // padding, so that only what is missing for certain counts as overread
        bytes.chain([0x80; 2]).collect()
    }

    fn forgets(marking: &Marking, slice_type: u32, fields: &str) -> bool {
        marking.forgets_all(&mut BitReader::new(&bytes(fields)), slice_type, true)
    }

    #[test]
    fn the_operation_is_found_behind_everything_else() {
        let plain = Marking::default();
        // no other number of references, no other order, operations 1 (number 0) and 5
        assert!(forgets(&plain, 0, "0 0 1 010 1 00110 1"));
        assert!(!forgets(&plain, 0, "0 0 1 010 1 1"));
        assert!(!forgets(&plain, 0, "0 0 0 00110"));
        // an intra picture has none of the lists, operation 3 has two numbers
        assert!(forgets(&plain, 7, "1 00100 1 1 00110 1"));
        let weighted = Marking {
            references: [1, 0],
            p_has_weights: true,
            ..plain
        };
        // denominators, luma of the first and chroma of the second reference with weights
        assert!(forgets(&weighted, 5, "0 0 1 1 1 010 010 0 0 1 1 1 1 1 1 00110 1"));
        // a B picture has none here, but a flag and two lists, of which the first has another order
        assert!(forgets(&weighted, 1, "1 0 1 1 010 00100 0 1 00110 1"));
    }

    #[test]
    fn settings_are_read_behind_slice_groups() {
        let expected = Marking {
            references: [2, 0],
            p_has_weights: true,
            b_has_weights: false,
            has_redundant_pictures: true,
        };
        let rest = "011 1 1 10 1 1 1 0 0 1";
        for groups in [
            "1",
            // two groups by lengths, as a rectangle, growing, and with a map of three units
            "010 1 1 1",
            "010 011 1 1",
            "010 00100 0 1",
            "010 00111 011 0 1 0",
        ] {
            let bytes = bytes(&format!("{groups} {rest}"));
            assert_eq!(Marking::read(&mut BitReader::new(&bytes)), Some(expected), "{groups}");
        }
    }
}
