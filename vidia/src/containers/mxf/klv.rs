//! Keys, lengths and values (SMPTE ST 336), of which an MXF file consists without gaps.

const KEY: usize = 16;
/// A universal label: a key, the name of a codec or of a colour.
pub(super) type Label = [u8; KEY];

/// All labels of SMPTE begin so.
pub(super) const SMPTE: &[u8] = &[0x06, 0x0E, 0x2B, 0x34];
/// Most bytes that a length has.
const LONGEST_LENGTH: usize = 9;
/// Bytes of a key and the longest length.
pub(super) const LONGEST_HEAD: usize = KEY + LONGEST_LENGTH;

/// What lies behind a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Partition,
    Primer,
    Index {
        lengths: Lengths,
    },
    RandomIndex,
    /// A set of the header metadata, and what kind it is of: byte 15 of its key.
    Set {
        kind: u8,
        lengths: Lengths,
    },
    /// Pictures, sound or data of the track with this number.
    Essence(u32),
    Fill,
    /// Everything unknown, which readers have to skip.
    Other,
}

/// How long the values in a set of local tags are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Lengths {
    TwoBytes,
    /// Of the form that the length of the set itself has.
    Any,
}

impl Lengths {
    const fn of(registry: u8) -> Option<Self> {
        match registry {
            0x53 => Some(Self::TwoBytes),
            0x13 => Some(Self::Any),
            _ => None,
        }
    }
}

/// One key with its length and value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Klv {
    pub(super) kind: Kind,
    pub(super) start: usize,
    /// First byte of the value.
    pub(super) value: usize,
    /// Behind the value, maybe behind the end of the file.
    pub(super) end: usize,
}

impl Klv {
    /// `None` when there is no key or its length is wrong or cut off.
    pub(super) fn parse(data: &[u8], start: usize) -> Option<Self> {
        let (key, rest) = data.get(start..)?.split_first_chunk::<KEY>()?;
        if !key.starts_with(SMPTE) {
            return None;
        }
        let (length, bytes) = length(rest)?;
        let value = start + KEY + bytes;
        Some(Self {
            kind: kind_of(key),
            start,
            value,
            end: value.saturating_add(length),
        })
    }

    /// As much of the value as the file has.
    pub(super) fn data<'a>(&self, file: &'a [u8]) -> &'a [u8] {
        file.get(self.value..self.end.min(file.len())).unwrap_or_default()
    }
}

/// SMPTE ST 377-1 tables 4, 13, 16, 25 and 29, SMPTE ST 379-1 table 2. The eighth byte, the version of the registry, does
/// not matter.
fn kind_of(key: &Label) -> Kind {
    const STRUCTURE: [u8; 5] = [0x0D, 1, 2, 1, 1];
    const METADATA: [u8; 6] = [0x0D, 1, 1, 1, 1, 1];
    const SETS: u8 = 2;
    const FILL: [u8; 5] = [3, 1, 2, 0x10, 1];
    let [_, _, _, _, category, registry, _, _, item @ ..] = *key;
    if let ([1, 2], [0x0D, 1, 3, 1, number @ ..]) = ([category, registry], item) {
        return Kind::Essence(u32::from_be_bytes(number));
    }
    if [category, registry] == [1, 1] && item.starts_with(&FILL) {
        return Kind::Fill;
    }
    if category != SETS {
        return Kind::Other;
    }
    if item.starts_with(&STRUCTURE) {
        return match (registry, item[5]) {
            (5, 2..=4) => Kind::Partition,
            (5, 5) => Kind::Primer,
            (5, 0x11) => Kind::RandomIndex,
            (_, 0x10) => Lengths::of(registry).map_or(Kind::Other, |lengths| Kind::Index { lengths }),
            _ => Kind::Other,
        };
    }
    if item.starts_with(&METADATA) {
        return Lengths::of(registry).map_or(Kind::Other, |lengths| Kind::Set { kind: item[6], lengths });
    }
    Kind::Other
}

/// A length in the basic encoding rules and the bytes it takes.
pub(super) fn length(data: &[u8]) -> Option<(usize, usize)> {
    const LONG: u8 = 0x80;
    let (&first, rest) = data.split_first()?;
    if first < LONG {
        return Some((first.into(), 1));
    }
    let bytes = usize::from(first & !LONG);
    if !(1..LONGEST_LENGTH).contains(&bytes) {
        return None;
    }
    let number = rest.get(..bytes)?;
    let length = number.iter().fold(0_u64, |length, &byte| length << 8 | u64::from(byte));
    Some((usize::try_from(length).unwrap_or(usize::MAX), 1 + bytes))
}

/// Whether what is there can only be the key of a partition or of essence, not some label in the metadata.
pub(super) fn is_landmark(data: &[u8]) -> bool {
    data.first_chunk::<KEY>()
        .is_some_and(|key| key.starts_with(SMPTE) && matches!(kind_of(key), Kind::Partition | Kind::Essence(_)))
}

/// The items of a set: local tags and their values. It ends where they no longer fit.
pub(super) fn items(data: &[u8], lengths: Lengths) -> impl Iterator<Item = (u16, &[u8])> {
    let mut rest = data;
    std::iter::from_fn(move || {
        let (tag, behind) = rest.split_first_chunk()?;
        let (size, behind) = match lengths {
            Lengths::TwoBytes => {
                let (size, behind) = behind.split_first_chunk()?;
                (usize::from(u16::from_be_bytes(*size)), behind)
            }
            Lengths::Any => {
                let (size, bytes) = length(behind)?;
                (size, behind.get(bytes..)?)
            }
        };
        let (value, behind) = behind.split_at_checked(size)?;
        rest = behind;
        Some((u16::from_be_bytes(*tag), value))
    })
}

/// The elements of a batch or an array, which begins with their number and size.
pub(super) fn elements(data: &[u8]) -> Option<(usize, &[u8])> {
    let (_count, rest) = data.split_first_chunk::<4>()?;
    let (size, rest) = rest.split_first_chunk()?;
    let size = usize::try_from(u32::from_be_bytes(*size)).ok()?;
    (size > 0).then_some((size, rest))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// A key of the header metadata or of another structure with everything behind it.
    pub(in super::super) fn klv(key: Label, value: &[u8]) -> Vec<u8> {
        const FOUR_BYTES: u8 = 0x84;
        let mut bytes = key.to_vec();
        bytes.push(FOUR_BYTES);
        bytes.extend((value.len() as u32).to_be_bytes());
        bytes.extend_from_slice(value);
        bytes
    }

    pub(in super::super) const fn essence(number: u32) -> Label {
        let [item, count, element, index] = number.to_be_bytes();
        [
            6, 0x0E, 0x2B, 0x34, 1, 2, 1, 1, 0x0D, 1, 3, 1, item, count, element, index,
        ]
    }

    #[test]
    fn lengths_are_short_or_long() {
        assert_eq!(length(&[0x7F, 1]), Some((127, 1)));
        assert_eq!(length(&[0x83, 1, 0, 2, 9]), Some((0x1_0002, 4)));
        assert_eq!(length(&[0x88, 0, 0, 0, 0, 0, 0, 1, 0]), Some((256, 9)));
        assert_eq!(length(&[0x80, 1]), None);
        assert_eq!(length(&[0x89, 0, 0, 0, 0, 0, 0, 0, 1, 0]), None);
        assert_eq!(length(&[0x84, 1, 2]), None);
    }

    #[test]
    fn keys_are_known_whatever_their_version() {
        let mut key = essence(0x1501_0500);
        assert_eq!(kind_of(&key), Kind::Essence(0x1501_0500));
        key[7] = 0x0A;
        assert_eq!(kind_of(&key), Kind::Essence(0x1501_0500));
        let partition = [6, 14, 43, 52, 2, 5, 1, 1, 13, 1, 2, 1, 1, 4, 4, 0];
        assert_eq!(kind_of(&partition), Kind::Partition);
        assert!(is_landmark(&partition));
        assert!(is_landmark(&key));
        let fill = [6, 14, 43, 52, 1, 1, 1, 2, 3, 1, 2, 16, 1, 0, 0, 0];
        assert_eq!(kind_of(&fill), Kind::Fill);
        assert!(!is_landmark(&fill));
        let random = [6, 14, 43, 52, 2, 5, 1, 1, 13, 1, 2, 1, 1, 17, 1, 0];
        assert_eq!(kind_of(&random), Kind::RandomIndex);
        let track = [6, 14, 43, 52, 2, 0x53, 1, 1, 13, 1, 1, 1, 1, 1, 0x3B, 0];
        let lengths = Lengths::TwoBytes;
        assert_eq!(kind_of(&track), Kind::Set { kind: 0x3B, lengths });
        let index = [6, 14, 43, 52, 2, 0x53, 1, 1, 13, 1, 2, 1, 1, 16, 1, 0];
        assert_eq!(kind_of(&index), Kind::Index { lengths });
    }

    #[test]
    fn a_value_may_go_beyond_the_file() {
        let file = klv(essence(1), &[1, 2, 3]);
        let whole = Klv::parse(&file, 0).unwrap();
        assert_eq!((whole.value, whole.end), (21, 24));
        assert_eq!(whole.data(&file), [1, 2, 3]);
        let cut = &file[..22];
        assert_eq!(Klv::parse(cut, 0).unwrap().data(cut), [1]);
        assert_eq!(Klv::parse(&file[..18], 0), None);
        assert_eq!(Klv::parse(&file, 1), None);
    }

    #[test]
    fn sets_end_where_their_items_no_longer_fit() {
        let data = [0x3C, 0x0A, 0, 2, 7, 8, 0x48, 1, 0, 0, 1, 1, 0, 9, 1];
        let found: Vec<_> = items(&data, Lengths::TwoBytes).collect();
        assert_eq!(found, [(0x3C0A, &[7, 8][..]), (0x4801, &[][..])]);
        let data = [0x3C, 0x0A, 0x81, 1, 7];
        let found: Vec<_> = items(&data, Lengths::Any).collect();
        assert_eq!(found, [(0x3C0A, &[7][..])]);
    }

    #[test]
    fn arrays_tell_the_size_of_their_elements() {
        assert_eq!(elements(&[0, 0, 0, 1, 0, 0, 0, 2, 5, 6]), Some((2, &[5, 6][..])));
        assert_eq!(elements(&[0, 0, 0, 0, 0, 0, 0, 0]), None);
        assert_eq!(elements(&[0, 0, 0]), None);
    }
}
