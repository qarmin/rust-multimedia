//! Damage made by byte surgery alone, without a look at the structure of the format, the way disks, transfers and
//! half finished downloads break files. The same seed always gives the same bytes.

const KIB: u64 = 1024;
const MIB: u64 = 1024 * KIB;

/// How much of a file, in bytes or as a share of its length.
#[derive(Debug, Clone, Copy)]
pub enum Span {
    Bytes(u64),
    Share(f64),
}

impl Span {
    /// Bytes that are added to a file of this length, so more than it holds is possible.
    fn amount(self, length: usize) -> usize {
        match self {
            Self::Bytes(bytes) => bytes as usize,
            Self::Share(share) => (length as f64 * share) as usize,
        }
    }

    /// Bytes of a file of this length that are touched, never more than it holds.
    fn resolve(self, length: usize) -> usize {
        self.amount(length).min(length)
    }

    fn label(self) -> String {
        match self {
            Self::Bytes(bytes) if bytes >= MIB && bytes % MIB == 0 => format!("{} MiB", bytes / MIB),
            Self::Bytes(bytes) if bytes >= KIB && bytes % KIB == 0 => format!("{} KiB", bytes / KIB),
            Self::Bytes(bytes) => format!("{bytes} B"),
            Self::Share(share) => format!("{:.0}%", share * 100.0),
        }
    }
}

/// Where in a file, as a share of its length; the damaged range is moved back so that it always fits.
#[derive(Debug, Clone, Copy)]
pub struct At(pub f64);

impl At {
    fn offset(self, length: usize, span: usize) -> usize {
        let wanted = (length as f64 * self.0.clamp(0.0, 1.0)) as usize;
        wanted.min(length.saturating_sub(span))
    }

    fn label(self) -> String {
        format!("{:.0}%", self.0 * 100.0)
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Damage {
    /// Keeps only the first part: a download or a copy that stopped.
    TruncateTail {
        keep: f64,
    },
    /// Loses the beginning: the header is gone.
    DropHead {
        len: Span,
    },
    FlipBits {
        count: u32,
    },
    ZeroRange {
        at: At,
        len: Span,
    },
    RandomRange {
        at: At,
        len: Span,
    },
    /// Noise over the first bytes only.
    HeaderNoise {
        len: Span,
    },
    /// Many short stretches of noise.
    Scatter {
        count: u32,
        len: u64,
    },
    /// Bytes missing in the middle: the rest moves back.
    RemoveRange {
        at: At,
        len: Span,
    },
    /// Bytes that do not belong there: the rest moves forward.
    InsertGarbage {
        at: At,
        len: Span,
    },
    /// A stretch written twice in a row.
    DuplicateRange {
        at: At,
        len: Span,
    },
    /// Two stretches of the same length changed places.
    SwapRanges {
        first: At,
        second: At,
        len: Span,
    },
    AppendGarbage {
        len: Span,
    },
    AppendZeros {
        len: Span,
    },
}

#[derive(Debug, Clone, Copy)]
pub struct Variant {
    pub name: &'static str,
    pub damage: Damage,
}

macro_rules! variants {
    ($($name:literal => $damage:expr),* $(,)?) => {
        &[$(Variant { name: $name, damage: $damage }),*]
    };
}

use Damage::{
    AppendGarbage, AppendZeros, DropHead, DuplicateRange, FlipBits, HeaderNoise, InsertGarbage, RandomRange,
    RemoveRange, Scatter, SwapRanges, TruncateTail, ZeroRange,
};
use Span::{Bytes, Share};

/// Every kind of damage, from a speck to most of the file.
pub const VARIANTS: &[Variant] = variants![
    "CUT90" => TruncateTail { keep: 0.9 },
    "CUT60" => TruncateTail { keep: 0.6 },
    "CUT30" => TruncateTail { keep: 0.3 },
    "CUT10" => TruncateTail { keep: 0.1 },
    "CUT1" => TruncateTail { keep: 0.01 },
    "CUTHEAD1K" => DropHead { len: Bytes(KIB) },
    "CUTHEAD10" => DropHead { len: Share(0.1) },
    "FLIP" => FlipBits { count: 100 },
    "FLIPMANY" => FlipBits { count: 20_000 },
    "FLIP1" => FlipBits { count: 1 },
    "ZERO4K" => ZeroRange { at: At(0.5), len: Bytes(4 * KIB) },
    "ZERO1M" => ZeroRange { at: At(0.5), len: Bytes(MIB) },
    "ZERO10" => ZeroRange { at: At(0.4), len: Share(0.1) },
    "ZEROHEAD" => ZeroRange { at: At(0.0), len: Bytes(64 * KIB) },
    "ZEROTAIL" => ZeroRange { at: At(0.9), len: Share(0.1) },
    "ZEROEND4K" => ZeroRange { at: At(1.0), len: Bytes(4 * KIB) },
    "NOISE4K" => RandomRange { at: At(0.3), len: Bytes(4 * KIB) },
    "NOISE1M" => RandomRange { at: At(0.3), len: Bytes(MIB) },
    "NOISEEND4K" => RandomRange { at: At(1.0), len: Bytes(4 * KIB) },
    "NOISEHEAD32" => HeaderNoise { len: Bytes(32) },
    "NOISEHEAD4K" => HeaderNoise { len: Bytes(4 * KIB) },
    "SCATTER" => Scatter { count: 200, len: 512 },
    "SCATTERBIG" => Scatter { count: 30, len: 64 * KIB },
    "HOLE4K" => RemoveRange { at: At(0.5), len: Bytes(4 * KIB) },
    "HOLE1M" => RemoveRange { at: At(0.5), len: Bytes(MIB) },
    "HOLE10" => RemoveRange { at: At(0.3), len: Share(0.1) },
    "INSERT4K" => InsertGarbage { at: At(0.5), len: Bytes(4 * KIB) },
    "INSERT1M" => InsertGarbage { at: At(0.5), len: Bytes(MIB) },
    "INSERTHEAD" => InsertGarbage { at: At(0.0), len: Bytes(512) },
    "DUP1M" => DuplicateRange { at: At(0.5), len: Bytes(MIB) },
    "DUP64K" => DuplicateRange { at: At(0.2), len: Bytes(64 * KIB) },
    "SWAP" => SwapRanges { first: At(0.2), second: At(0.7), len: Bytes(64 * KIB) },
    "SWAPBIG" => SwapRanges { first: At(0.1), second: At(0.6), len: Share(0.2) },
    "TAILJUNK" => AppendGarbage { len: Bytes(MIB) },
    "TAILZERO" => AppendZeros { len: Bytes(4 * MIB) },
    "TAILJUNK1" => AppendGarbage { len: Bytes(1) },
];

impl Damage {
    pub fn label(self) -> String {
        match self {
            Self::TruncateTail { keep } => format!("keeps the first {:.0}%", keep * 100.0),
            Self::DropHead { len } => format!("drops the first {}", len.label()),
            Self::FlipBits { count } => format!("flips {count} random bits"),
            Self::ZeroRange { at, len } => format!("zeroes {} at {}", len.label(), at.label()),
            Self::RandomRange { at, len } => format!("overwrites {} with noise at {}", len.label(), at.label()),
            Self::HeaderNoise { len } => format!("noise over the first {}", len.label()),
            Self::Scatter { count, len } => format!("{count} stretches of noise of {len} B"),
            Self::RemoveRange { at, len } => format!("removes {} at {}", len.label(), at.label()),
            Self::InsertGarbage { at, len } => format!("inserts {} of noise at {}", len.label(), at.label()),
            Self::DuplicateRange { at, len } => format!("writes {} at {} twice", len.label(), at.label()),
            Self::SwapRanges { first, second, len } => {
                format!("swaps {} at {} with {}", len.label(), first.label(), second.label())
            }
            Self::AppendGarbage { len } => format!("appends {} of noise", len.label()),
            Self::AppendZeros { len } => format!("appends {} of zeros", len.label()),
        }
    }

    pub fn apply(self, original: &[u8], seed: u64) -> Vec<u8> {
        let mut random = Random(seed);
        let length = original.len();
        let mut data = original.to_vec();
        match self {
            Self::TruncateTail { keep } => data.truncate((length as f64 * keep) as usize),
            Self::DropHead { len } => {
                data.drain(..len.resolve(length));
            }
            Self::FlipBits { count } => {
                for _ in 0..count {
                    let bit = random.below(length as u64 * 8);
                    if let Some(byte) = data.get_mut((bit / 8) as usize) {
                        *byte ^= 1 << (bit % 8);
                    }
                }
            }
            Self::ZeroRange { at, len } => {
                let span = len.resolve(length);
                let start = at.offset(length, span);
                part_mut(&mut data, start, span).fill(0);
            }
            Self::RandomRange { at, len } => {
                let span = len.resolve(length);
                let start = at.offset(length, span);
                random.fill(part_mut(&mut data, start, span));
            }
            Self::HeaderNoise { len } => {
                let span = len.resolve(length);
                random.fill(part_mut(&mut data, 0, span));
            }
            Self::Scatter { count, len } => {
                let span = Bytes(len).resolve(length);
                for _ in 0..count {
                    let start = random.below((length - span) as u64 + 1) as usize;
                    random.fill(part_mut(&mut data, start, span));
                }
            }
            Self::RemoveRange { at, len } => {
                let span = len.resolve(length);
                let start = at.offset(length, span);
                data.drain(start..start + span);
            }
            Self::InsertGarbage { at, len } => {
                let start = at.offset(length, 0);
                let mut noise = vec![0; len.amount(length).max(1)];
                random.fill(&mut noise);
                data.splice(start..start, noise);
            }
            Self::DuplicateRange { at, len } => {
                let span = len.resolve(length);
                let start = at.offset(length, span);
                let copy = part(original, start, span).to_vec();
                data.splice(start + span..start + span, copy);
            }
            Self::SwapRanges { first, second, len } => {
                let span = len.resolve(length / 2);
                let first = first.offset(length, span);
                let second = second
                    .offset(length, span)
                    .max(first + span)
                    .min(length.saturating_sub(span));
                if first + span <= second {
                    part_mut(&mut data, first, span).copy_from_slice(part(original, second, span));
                    part_mut(&mut data, second, span).copy_from_slice(part(original, first, span));
                }
            }
            Self::AppendGarbage { len } => {
                let mut noise = vec![0; len.amount(length).max(1)];
                random.fill(&mut noise);
                data.extend(noise);
            }
            Self::AppendZeros { len } => data.resize(length + len.amount(length).max(1), 0),
        }
        data
    }
}

fn part(data: &[u8], start: usize, len: usize) -> &[u8] {
    data.get(start..start.saturating_add(len)).unwrap_or_default()
}

fn part_mut(data: &mut [u8], start: usize, len: usize) -> &mut [u8] {
    data.get_mut(start..start.saturating_add(len)).unwrap_or_default()
}

/// splitmix64: small, and good enough to make noise.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        value ^ (value >> 31)
    }

    fn below(&mut self, bound: u64) -> u64 {
        if bound == 0 { 0 } else { self.next() % bound }
    }

    fn fill(&mut self, bytes: &mut [u8]) {
        for chunk in bytes.chunks_mut(8) {
            let word = self.next().to_le_bytes();
            chunk.copy_from_slice(word.get(..chunk.len()).unwrap_or_default());
        }
    }
}

pub fn find(name: &str) -> Option<&'static Variant> {
    VARIANTS.iter().find(|variant| variant.name.eq_ignore_ascii_case(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<u8> {
        (0..3_000_000u32).map(|i| (i % 251) as u8 ^ 0x5A).collect()
    }

    #[test]
    fn names_are_unique_and_every_variant_changes_a_file() {
        let original = sample();
        let mut names: Vec<_> = VARIANTS.iter().map(|variant| variant.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), VARIANTS.len());
        for variant in VARIANTS {
            assert_ne!(variant.damage.apply(&original, 1), original, "{}", variant.name);
        }
    }

    #[test]
    fn the_same_seed_gives_the_same_bytes() {
        let original = sample();
        for variant in VARIANTS {
            assert_eq!(
                variant.damage.apply(&original, 7),
                variant.damage.apply(&original, 7),
                "{}",
                variant.name
            );
        }
    }

    #[test]
    fn tiny_files_do_not_panic() {
        for length in [0, 1, 2, 17] {
            let original = vec![9; length];
            for variant in VARIANTS {
                let _damaged = variant.damage.apply(&original, 3);
            }
        }
    }

    #[test]
    fn lengths_change_as_described() {
        let original = sample();
        let length = |name: &str| find(name).map(|variant| variant.damage.apply(&original, 1).len());
        assert_eq!(length("CUT60"), Some(1_800_000));
        assert_eq!(length("HOLE4K"), Some(original.len() - 4096));
        assert_eq!(length("INSERT4K"), Some(original.len() + 4096));
        assert_eq!(length("TAILJUNK1"), Some(original.len() + 1));
        assert_eq!(length("SWAP"), Some(original.len()));
    }
}
