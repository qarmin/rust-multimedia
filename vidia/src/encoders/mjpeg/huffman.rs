//! Entropy coded data with Huffman tables made for the picture (ITU-T T.81, section C and annex F).

use std::{cmp::Reverse, collections::BinaryHeap};

use crate::encoders::mjpeg::{BitWriter, table_segment};

const SYMBOLS: usize = 256;
const LONGEST_CODE: usize = 16;
/// Tables for luma and chroma, each for DC and AC.
const TABLES: usize = 4;

#[derive(Clone, Copy)]
pub enum Table {
    LumaDc = 0,
    LumaAc = 1,
    ChromaDc = 2,
    ChromaAc = 3,
}

impl Table {
    const ALL: [Self; TABLES] = [Self::LumaDc, Self::LumaAc, Self::ChromaDc, Self::ChromaAc];

    /// Class and number in the header of a table.
    const fn id(self) -> u8 {
        match self {
            Self::LumaDc => 0x00,
            Self::LumaAc => 0x10,
            Self::ChromaDc => 0x01,
            Self::ChromaAc => 0x11,
        }
    }
}

struct Record {
    table: Table,
    symbol: u8,
    /// Bits after the code.
    extra: u16,
    extra_length: u8,
}

/// The symbols of a picture, kept until the best codes for them are known.
pub struct Symbols {
    records: Vec<Record>,
    counts: [[u32; SYMBOLS]; TABLES],
    /// Numbers of the records behind a restart marker.
    restarts: Vec<usize>,
}

/// Length of the code of every symbol of one table.
pub struct Prices([u8; SYMBOLS]);

impl Prices {
    pub fn of(&self, symbol: u8) -> u32 {
        u32::from(self.0[usize::from(symbol)])
    }
}

/// Number of codes of each length and the symbols from the shortest code to the longest.
struct Description {
    lengths: [u8; LONGEST_CODE],
    symbols: Vec<u8>,
}

impl Symbols {
    pub const fn new() -> Self {
        Self {
            records: Vec::new(),
            counts: [[0; SYMBOLS]; TABLES],
            restarts: Vec::new(),
        }
    }

    /// Ends a restart interval.
    pub fn restart(&mut self) {
        self.restarts.push(self.records.len());
    }

    pub fn push(&mut self, table: Table, symbol: u8, (extra, extra_length): (u16, u8)) {
        self.counts[table as usize][usize::from(symbol)] += 1;
        self.records.push(Record {
            table,
            symbol,
            extra,
            extra_length,
        });
    }

    /// What the symbols of a table would cost now; one that did not occur costs as much as the longest code.
    pub fn prices(&self, table: Table) -> Prices {
        let codes = Description::new(&self.counts[table as usize]).codes();
        Prices(codes.map(|(_, length)| if length == 0 { LONGEST_CODE as u8 } else { length }))
    }

    /// Writes the tables with `scan_header` behind them and the data.
    pub fn write(&self, out: &mut Vec<u8>, scan_header: impl FnOnce(&mut Vec<u8>)) {
        let codes = Table::ALL.map(|table| {
            let description = Description::new(&self.counts[table as usize]);
            table_segment(out, table.id(), &description.lengths, &description.symbols);
            description.codes()
        });
        scan_header(out);
        let mut bits = BitWriter::new(std::mem::take(out));
        let mut restarts = self.restarts.iter().enumerate().peekable();
        for (index, record) in self.records.iter().enumerate() {
            if let Some((number, _)) = restarts.next_if(|&(_, &start)| start == index) {
                bits.restart(number);
            }
            let (code, length) = codes[record.table as usize][usize::from(record.symbol)];
            bits.put(code, length);
            bits.put(record.extra, record.extra_length);
        }
        *out = bits.finish();
    }
}

/// Length of the code of each weight, without a limit.
fn code_lengths(weights: &[u64]) -> Vec<usize> {
    let mut parents = vec![0; weights.len()];
    let mut heap: BinaryHeap<_> = weights
        .iter()
        .enumerate()
        .map(|(node, &w)| Reverse((w, node)))
        .collect();
    while let (Some(Reverse(first)), Some(Reverse(second))) = (heap.pop(), heap.pop()) {
        let parent = parents.len();
        parents[first.1] = parent;
        parents[second.1] = parent;
        parents.push(parent);
        heap.push(Reverse((first.0 + second.0, parent)));
        if heap.len() == 1 {
            break;
        }
    }
    let mut depths = vec![0; parents.len()];
    for node in (0..parents.len().saturating_sub(1)).rev() {
        depths[node] = depths[parents[node]] + 1;
    }
    depths.truncate(weights.len());
    depths
}

impl Description {
    fn new(counts: &[u32; SYMBOLS]) -> Self {
        let mut used: Vec<(u8, u64)> = (0..=u8::MAX)
            .zip(counts)
            .filter(|(_, count)| **count > 0)
            .map(|(symbol, &count)| (symbol, u64::from(count) + 1))
            .collect();
        if used.is_empty() {
            used.push((0, 2));
        }
        let depths = loop {
            // the code of only ones is not allowed: the rarest symbol of all takes it and is left out
            let weights: Vec<u64> = used.iter().map(|&(_, weight)| weight).chain([1]).collect();
            let depths = code_lengths(&weights);
            if depths.iter().all(|&depth| depth <= LONGEST_CODE) {
                break depths;
            }
            // flatter weights give shorter codes
            for (_, weight) in &mut used {
                *weight = *weight / 2 + 1;
            }
        };
        let mut sorted: Vec<(usize, u8)> = depths
            .iter()
            .zip(&used)
            .map(|(&depth, &(symbol, _))| (depth, symbol))
            .collect();
        sorted.sort_unstable();
        let mut lengths = [0; LONGEST_CODE];
        for (depth, _) in &sorted {
            lengths[depth - 1] += 1;
        }
        Self {
            lengths,
            symbols: sorted.into_iter().map(|(_, symbol)| symbol).collect(),
        }
    }

    /// Code and length of every symbol.
    fn codes(&self) -> [(u16, u8); SYMBOLS] {
        let mut codes = [(0, 0); SYMBOLS];
        let mut symbols = self.symbols.iter();
        let mut code = 0_u16;
        for (length, &count) in (1..).zip(&self.lengths) {
            for &symbol in symbols.by_ref().take(usize::from(count)) {
                codes[usize::from(symbol)] = (code, length);
                code += 1;
            }
            code = code.wrapping_shl(1);
        }
        codes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_free_of_prefixes_and_never_only_ones() {
        let mut steep = [0; SYMBOLS];
        let (mut a, mut b) = (1_u32, 1_u32);
        for count in steep.iter_mut().take(40) {
            *count = a;
            (a, b) = (b, a + b);
        }
        let mut single = [0; SYMBOLS];
        single[7] = 5;
        for counts in [steep, single, [0; SYMBOLS], [1; SYMBOLS]] {
            let codes = Description::new(&counts).codes();
            let used: Vec<_> = codes.iter().filter(|(_, length)| *length > 0).collect();
            assert!(counts.iter().zip(&codes).all(|(&count, code)| count == 0 || code.1 > 0));
            for (index, &&(code, length)) in used.iter().enumerate() {
                assert!(u32::from(code) < (1 << length) - 1, "only ones");
                for &&(other, other_length) in &used[index + 1..] {
                    let common = length.min(other_length);
                    assert_ne!(code >> (length - common), other >> (other_length - common));
                }
            }
        }
    }
}
