//! Where the syntax goes: into a price, or into a record that is coded once the whole picture is decided.

use std::sync::LazyLock;

use super::{
    cdf::CdfContext,
    range::{RangeEncoder, adapt, bounds},
};

/// Prices are in this part of a bit.
pub const PRICE_UNIT: f32 = 1.0 / 256.0;
pub const BIT: u32 = 256;
const PRICE_STEPS: usize = 1024;
const PRICE_SHIFT: u32 = 5;

/// Price of a value by its probability.
static PRICES: LazyLock<[u16; PRICE_STEPS + 1]> = LazyLock::new(|| {
    std::array::from_fn(|index| {
        let probability = ((index as f64 + 0.5) / PRICE_STEPS as f64).min(1.0);
        (-probability.log2() * f64::from(BIT)).round() as u16
    })
});

/// Price of a value in probabilities that begin with `cdf`, with `last` as the highest value.
pub fn price_of(cdf: &[u16], last: usize, value: usize) -> u32 {
    let (upper, lower) = bounds(cdf, last, value);
    u32::from(PRICES[(upper.saturating_sub(lower) >> PRICE_SHIFT) as usize])
}

/// The probability of all values of a set together.
fn share_of(cdf: &[u16], last: usize, set: u16) -> u16 {
    let shares = (0..=last).filter(|value| (set >> value) & 1 != 0).map(|value| {
        let (upper, lower) = bounds(cdf, last, value);
        upper - lower
    });
    shares.sum::<u32>() as u16
}

pub fn flag_price(cdf: [u16; 2], bit: bool) -> u32 {
    price_of(&cdf, 1, usize::from(bit))
}

pub trait Sink {
    /// One of the values from zero to `last`.
    fn symbol(&mut self, cdf: &mut [u16], last: usize, value: usize);
    /// Whether the value is one of a set, given as a mask, without adapting the probabilities.
    fn one_of(&mut self, cdf: &[u16], last: usize, set: u16, bit: bool);
    fn raw(&mut self, value: u32, count: u32);
    /// The place for the number of the strength of CDEF, which is chosen when the picture is complete.
    fn cdef_index(&mut self) {}

    fn flag(&mut self, cdf: &mut [u16; 2], bit: bool) {
        self.symbol(cdf, 1, usize::from(bit));
    }
}

#[derive(Default)]
pub struct Price {
    pub total: u32,
}

impl Sink for Price {
    fn symbol(&mut self, cdf: &mut [u16], last: usize, value: usize) {
        self.total += price_of(cdf, last, value);
    }

    fn one_of(&mut self, cdf: &[u16], last: usize, set: u16, bit: bool) {
        self.total += price_of(&[share_of(cdf, last, set)], 1, usize::from(bit));
    }

    fn raw(&mut self, _value: u32, count: u32) {
        self.total += count * BIT;
    }
}

#[derive(Clone, Copy)]
enum Entry {
    /// The place of the probabilities among all of `CdfContext`.
    Symbol {
        place: u16,
        last: u8,
        value: u8,
    },
    /// The final probabilities are known only when the superblocks are coded in order, so the share is left for then.
    OneOf {
        place: u16,
        last: u8,
        set: u16,
        bit: bool,
    },
    Raw {
        value: u16,
        count: u8,
    },
    CdefIndex,
}

/// Adapts the probabilities and keeps the symbols.
pub struct Recorder {
    /// Address of the probabilities that the symbols belong to.
    start: usize,
    entries: Vec<Entry>,
}

impl Recorder {
    /// All symbols must come with probabilities of `cdf`.
    pub fn new(cdf: &CdfContext) -> Self {
        Self {
            start: std::ptr::from_ref(cdf).addr(),
            entries: Vec::new(),
        }
    }

    fn place(&self, cdf: &[u16]) -> u16 {
        ((cdf.as_ptr().addr() - self.start) / size_of::<u16>()) as u16
    }

    pub fn finish(self) -> Record {
        Record(self.entries)
    }
}

const RAW_BITS: u32 = 16;

impl Sink for Recorder {
    fn symbol(&mut self, cdf: &mut [u16], last: usize, value: usize) {
        self.entries.push(Entry::Symbol {
            place: self.place(cdf),
            last: last as u8,
            value: value as u8,
        });
        adapt(cdf, last, value);
    }

    fn one_of(&mut self, cdf: &[u16], last: usize, set: u16, bit: bool) {
        self.entries.push(Entry::OneOf {
            place: self.place(cdf),
            last: last as u8,
            set,
            bit,
        });
    }

    fn raw(&mut self, value: u32, count: u32) {
        if count > RAW_BITS {
            self.raw(value >> RAW_BITS, count - RAW_BITS);
        }
        self.entries.push(Entry::Raw {
            value: value as u16,
            count: count.min(RAW_BITS) as u8,
        });
    }

    fn cdef_index(&mut self) {
        self.entries.push(Entry::CdefIndex);
    }
}

pub struct Record(Vec<Entry>);

impl Record {
    /// `cdef` is the number of the strength and the bits it takes.
    pub fn write(&self, coder: &mut RangeEncoder, cdf: &mut CdfContext, cdef: (u32, u32)) {
        let all = cdf.all_mut();
        for &entry in &self.0 {
            match entry {
                Entry::Symbol { place, last, value } => {
                    coder.symbol(&mut all[usize::from(place)..], usize::from(last), usize::from(value));
                }
                Entry::OneOf { place, last, set, bit } => {
                    coder.fixed(bit, share_of(&all[usize::from(place)..], usize::from(last), set));
                }
                Entry::Raw { value, count } => coder.raw(u32::from(value), u32::from(count)),
                Entry::CdefIndex => coder.raw(cdef.0, cdef.1),
            }
        }
    }
}
