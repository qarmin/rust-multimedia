//! Reading codes of variable length.

pub use crate::decoders::common::bit_reader::BitReader;

#[derive(Clone, Copy, Default)]
struct Entry<T> {
    length: u8,
    value: T,
}

/// Codes up to this length are looked up in a small table that stays in the cache.
const SHORT_CODE: u32 = 9;
/// Longer codes are so rare that a table for them would only cost memory.
const LONG_CODE: u32 = 16;

/// Codes of variable length, looked up at once.
pub struct CodeTable<T> {
    /// Length of the codes that `long` is indexed with.
    longest: u32,
    short: Vec<Entry<T>>,
    /// All codes if some are longer than the short ones.
    long: Vec<Entry<T>>,
    /// Codes that are too long for a table.
    rest: Vec<(u32, Entry<T>)>,
}

fn entries<T: Copy + Default>(codes: impl Iterator<Item = (usize, u8, T)>, longest: u32) -> Vec<Entry<T>> {
    let mut entries = vec![Entry::default(); 1 << longest];
    for (code, length, value) in codes {
        if let Some(free) = longest.checked_sub(u32::from(length)) {
            let first = code << free;
            entries[first..first + (1 << free)].fill(Entry { length, value });
        }
    }
    entries
}

impl<T: Copy + Default> CodeTable<T> {
    /// From the bits of each code, their number and the value.
    #[inline]
    pub fn new<C: Into<u32>>(codes: impl IntoIterator<Item = (C, u8, T)>) -> Self {
        let codes = codes
            .into_iter()
            .map(|(code, length, value)| (code.into() as usize, length, value));
        let codes: Vec<_> = codes.collect();
        let lengths = codes.iter().map(|&(_, length, _)| u32::from(length));
        let longest = lengths.max().unwrap_or(0).min(LONG_CODE);
        let rest = codes.iter().filter(|&&(_, length, _)| u32::from(length) > LONG_CODE);
        let rest = rest.map(|&(code, length, value)| (code as u32, Entry { length, value }));
        Self {
            longest,
            rest: rest.collect(),
            short: entries(codes.iter().copied(), SHORT_CODE),
            long: if longest > SHORT_CODE {
                entries(codes.into_iter(), longest)
            } else {
                Vec::new()
            },
        }
    }

    /// `None` for bits that are no code.
    #[inline]
    pub fn read(&self, bits: &mut BitReader<'_>) -> Option<T> {
        let (value, length) = self.find(bits.window())?;
        bits.skip(length);
        Some(value)
    }

    /// Value and length of the code at the top of `window`, which holds at least [`BitReader::WINDOW_BITS`].
    #[inline]
    pub fn find(&self, window: u64) -> Option<(T, u32)> {
        let entry = self.short[(window >> (u64::BITS - SHORT_CODE)) as usize];
        if entry.length > 0 {
            return Some((entry.value, u32::from(entry.length)));
        }
        self.find_long(window)
    }

    #[cold]
    fn find_long(&self, window: u64) -> Option<(T, u32)> {
        let top = |count: u32| (window >> 1 >> (u64::BITS - 1 - count)) as u32;
        let entry = self
            .long
            .get(top(self.longest) as usize)
            .filter(|entry| entry.length > 0)
            .or_else(|| {
                let found = self
                    .rest
                    .iter()
                    .find(|(code, entry)| top(u32::from(entry.length)) == *code);
                found.map(|(_, entry)| entry)
            })?;
        Some((entry.value, u32::from(entry.length)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_codes_do_not_hide_short_ones() {
        let table = CodeTable::new([(1_u16, 1, 7), (1, 12, 8)]);
        let mut bits = BitReader::new(&[0b1000_0000, 0b0000_1000]);
        assert_eq!([(); 3].map(|()| table.read(&mut bits)), [Some(7), Some(8), None]);
    }

    #[test]
    fn codes_too_long_for_a_table() {
        let table = CodeTable::new([(1_u32, 1, 7), (3, 20, 8), (2, 20, 9)]);
        let mut bits = BitReader::new(&[0, 0, 0b0011_1000, 0, 0]);
        assert_eq!([(); 3].map(|()| table.read(&mut bits)), [Some(8), Some(7), None]);
    }

    #[test]
    fn unknown_codes_are_refused() {
        let table = CodeTable::new([(0b1_u16, 1, 7), (0b01, 2, 8)]);
        let mut bits = BitReader::new(&[0b1010_0000]);
        assert_eq!([(); 3].map(|()| table.read(&mut bits)), [Some(7), Some(8), None]);
    }
}
