//! How many samples the packets of Vorbis give, from the Vorbis I specification. Nothing is decoded.

/// The sizes of the blocks and which of them the modes use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Blocks {
    short: u32,
    long: u32,
    /// A bit for every mode, set when its blocks are long.
    modes: u64,
    /// Bits of the number of a mode.
    mode_bits: u32,
}

/// Reads from the least significant bit on, section 2.1.
struct Bits<'a> {
    data: &'a [u8],
    position: usize,
}

impl Bits<'_> {
    fn read(&mut self, count: u32) -> Option<u32> {
        let bytes = self.data.get(self.position / 8..)?;
        let mut window = [0; 8];
        window.iter_mut().zip(bytes).for_each(|(to, &from)| *to = from);
        let value = u64::from_le_bytes(window) >> (self.position % 8) & ((1 << count) - 1);
        self.skip(count as usize)?;
        Some(value as u32)
    }

    fn skip(&mut self, count: usize) -> Option<()> {
        self.position = self.position.checked_add(count)?;
        (self.position <= self.data.len() * 8).then_some(())
    }

    fn flag(&mut self) -> Option<bool> {
        Some(self.read(1)? == 1)
    }

    /// A number of things that is written less one.
    fn count(&mut self, bits: u32) -> Option<u32> {
        Some(self.read(bits)? + 1)
    }
}

impl Blocks {
    /// From the first and the third header.
    pub(crate) fn parse(identification: &[u8], setup: &[u8]) -> Option<Self> {
        const IDENTIFICATION: &[u8] = b"\x01vorbis";
        const SETUP: &[u8] = b"\x05vorbis";
        const SIZES_AT: usize = 21;
        const SIZES: std::ops::RangeInclusive<u32> = 6..=13;
        let sizes = u32::from(*identification.strip_prefix(IDENTIFICATION)?.get(SIZES_AT)?);
        let (short, long) = (sizes & 0xF, sizes >> 4);
        if !SIZES.contains(&short) || !SIZES.contains(&long) || short > long {
            return None;
        }
        let channels = u32::from(*identification.get(IDENTIFICATION.len() + size_of::<u32>())?);
        let mut bits = Bits {
            data: setup.strip_prefix(SETUP)?,
            position: 0,
        };
        for _ in 0..bits.count(8)? {
            skip_codebook(&mut bits)?;
        }
        // transforms in time, which do not exist
        for _ in 0..bits.count(6)? {
            bits.skip(16)?;
        }
        for _ in 0..bits.count(6)? {
            skip_floor(&mut bits)?;
        }
        for _ in 0..bits.count(6)? {
            skip_residue(&mut bits)?;
        }
        for _ in 0..bits.count(6)? {
            skip_mapping(&mut bits, channels)?;
        }
        let count = bits.count(6)?;
        let mut modes = 0;
        for mode in 0..count {
            modes |= u64::from(bits.flag()?) << mode;
            // window, transform and mapping
            bits.skip(16 + 16 + 8)?;
        }
        bits.flag()?.then_some(Self {
            short: 1 << short,
            long: 1 << long,
            modes,
            mode_bits: (count - 1).bit_width(),
        })
    }

    /// The size of the block in a packet. `None` when it is not one of sound. Half of it overlaps with the block before,
    /// so that a packet completes a quarter of both.
    pub(crate) fn size(self, packet: &[u8]) -> Option<u32> {
        let mut bits = Bits {
            data: packet,
            position: 0,
        };
        if bits.flag()? {
            return None;
        }
        let mode = bits.read(self.mode_bits)?;
        Some(if self.modes >> mode & 1 == 1 {
            self.long
        } else {
            self.short
        })
    }
}

/// Counts the samples of packets that follow one another.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Count {
    blocks: Blocks,
    /// Size of the block before.
    before: Option<u32>,
}

impl Count {
    pub(crate) const fn new(blocks: Blocks) -> Self {
        Self { blocks, before: None }
    }

    /// `is_first` tells that the stream begins with this packet, whose block has none before it to overlap with.
    pub(crate) fn of(&mut self, packet: &[u8], is_first: bool) -> u32 {
        let Some(size) = self.blocks.size(packet) else {
            return 0;
        };
        match self.before.replace(size) {
            Some(before) => (before + size) / 4,
            None if is_first => 0,
            None => size / 2,
        }
    }
}

/// Section 3.2.1.
fn skip_codebook(bits: &mut Bits<'_>) -> Option<()> {
    const SYNC: u32 = 0x56_43_42;
    const LENGTH_BITS: u32 = 5;
    if bits.read(24)? != SYNC {
        return None;
    }
    let dimensions = bits.read(16)?;
    let entries = bits.read(24)?;
    if bits.flag()? {
        bits.skip(LENGTH_BITS as usize)?;
        let mut entry = 0;
        while entry < entries {
            entry += bits.read((entries - entry).bit_width())?;
            if entry > entries {
                return None;
            }
        }
    } else {
        let is_sparse = bits.flag()?;
        for _ in 0..entries {
            if !is_sparse || bits.flag()? {
                bits.skip(LENGTH_BITS as usize)?;
            }
        }
    }
    let kind = bits.read(4)?;
    if kind == 0 {
        return Some(());
    }
    // the least value and the step
    bits.skip(32 + 32)?;
    let value_bits = bits.count(4)?;
    bits.skip(1)?;
    let values = match kind {
        1 => u64::from(largest_root(entries, dimensions)?),
        2 => u64::from(entries) * u64::from(dimensions),
        _ => return None,
    };
    bits.skip(usize::try_from(values * u64::from(value_bits)).ok()?)
}

/// The largest number whose power is not above the value, section 9.2.3.
fn largest_root(value: u32, power: u32) -> Option<u32> {
    if power == 0 {
        return None;
    }
    let fits = |root: u32| root.checked_pow(power).is_some_and(|result| result <= value);
    let (mut low, mut high) = (0, value.checked_add(1)?);
    while high - low > 1 {
        let middle = low.midpoint(high);
        if fits(middle) {
            low = middle;
        } else {
            high = middle;
        }
    }
    Some(low)
}

/// Sections 6.2.1 and 7.2.2.
fn skip_floor(bits: &mut Bits<'_>) -> Option<()> {
    match bits.read(16)? {
        0 => {
            // order, rate, size of the map, bits and offset of the amplitude
            bits.skip(8 + 16 + 16 + 6 + 8)?;
            let books = bits.count(4)?;
            bits.skip(books as usize * 8)
        }
        1 => {
            let partitions = bits.read(5)?;
            let classes = (0..partitions).map(|_| bits.read(4)).collect::<Option<Vec<_>>>()?;
            let count = classes.iter().max().map_or(0, |last| last + 1);
            let mut dimensions = Vec::new();
            for _ in 0..count {
                dimensions.push(bits.count(3)?);
                let subclasses = bits.read(2)?;
                if subclasses != 0 {
                    bits.skip(8)?;
                }
                bits.skip(8 << subclasses)?;
            }
            // the factor
            bits.skip(2)?;
            let range = bits.read(4)?;
            let points: u32 = classes.iter().filter_map(|&class| dimensions.get(class as usize)).sum();
            bits.skip(points as usize * range as usize)
        }
        _ => None,
    }
}

/// Section 8.6.1.
fn skip_residue(bits: &mut Bits<'_>) -> Option<()> {
    // kind, begin, end and size of a partition
    bits.skip(16 + 24 + 24 + 24)?;
    let classes = bits.count(6)?;
    bits.skip(8)?;
    let mut books = 0;
    for _ in 0..classes {
        books += bits.read(3)?.count_ones();
        if bits.flag()? {
            books += bits.read(5)?.count_ones();
        }
    }
    bits.skip(books as usize * 8)
}

/// Section 4.2.4.
fn skip_mapping(bits: &mut Bits<'_>, channels: u32) -> Option<()> {
    if bits.read(16)? != 0 {
        return None;
    }
    let submaps = if bits.flag()? { bits.count(4)? } else { 1 };
    if bits.flag()? {
        let steps = bits.count(8)?;
        bits.skip((steps * 2 * channels.saturating_sub(1).bit_width()) as usize)?;
    }
    if bits.read(2)? != 0 {
        return None;
    }
    if submaps > 1 {
        bits.skip(channels as usize * 4)?;
    }
    bits.skip(submaps as usize * (8 + 8 + 8))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roots() {
        assert_eq!(largest_root(81, 4), Some(3));
        assert_eq!(largest_root(80, 4), Some(2));
        assert_eq!(largest_root(0, 2), Some(0));
        assert_eq!(largest_root(5, 1), Some(5));
        assert_eq!(largest_root(5, 0), None);
    }

    #[test]
    fn hostile_headers_end() {
        let identification = [&b"\x01vorbis"[..], &[0, 0, 0, 0, 2], &[0; 16], &[0xB8, 1]].concat();
        for filler in 0..=u8::MAX {
            let setup = [&b"\x05vorbis\0BCV"[..], &[filler; 4000]].concat();
            assert_eq!(Blocks::parse(&identification, &setup), None, "{filler}");
        }
    }
}
