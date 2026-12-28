//! Where the syntax elements go: into the bitstream, or into an estimate of what they would cost there.

use std::sync::LazyLock;

pub use crate::encoders::hevc::engine::context_tables::context;
use crate::encoders::hevc::engine::{
    arithmetic::{ArithmeticCoder, Context},
    context_tables::{CONTEXTS, INITIAL_VALUES},
};

pub trait BinSink {
    fn bin(&mut self, context: usize, bin: bool);
    fn bypass_bits(&mut self, value: u32, count: u32);

    /// Called before the first levels of a transform unit, where the quantiser changes if it does.
    fn change_quantizer(&mut self) {}

    /// Starts a zone, whose first levels come with this difference to the expected quantiser.
    fn enter_zone(&mut self, _quantizer_change: i32) {}

    fn bypass(&mut self, bin: bool) {
        self.bypass_bits(u32::from(bin), 1);
    }
}

type Contexts = [Context; CONTEXTS];

pub struct Cabac {
    coder: ArithmeticCoder,
    contexts: Contexts,
    /// Difference to the expected quantiser of the zone, until it is written.
    quantizer_change: Option<i32>,
}

impl Cabac {
    /// Goes on behind the header of a slice.
    pub fn new(header: Vec<u8>, qp: i32, init_type: usize) -> Self {
        Self {
            coder: ArithmeticCoder::new(header),
            contexts: INITIAL_VALUES[init_type].map(|initial| Context::new(initial, qp)),
            quantizer_change: None,
        }
    }

    pub fn terminate(&mut self, bin: bool) {
        self.coder.terminate(bin);
    }

    /// Ends the slice segment after the terminating bin and returns its payload.
    pub fn finish(self) -> Vec<u8> {
        self.coder.finish()
    }

    /// Prices of bins at this place.
    pub fn estimate(&self) -> Estimate {
        Estimate {
            contexts: self.contexts,
            prices: &PRICES,
            sum: 0,
        }
    }
}

impl BinSink for Cabac {
    #[inline]
    fn bin(&mut self, context: usize, bin: bool) {
        self.coder.code(&mut self.contexts[context], bin);
    }

    #[inline]
    fn bypass_bits(&mut self, value: u32, count: u32) {
        self.coder.bypass(value, count);
    }

    fn change_quantizer(&mut self) {
        if let Some(change) = self.quantizer_change.take() {
            write_quantizer_change(self, change);
        }
    }

    fn enter_zone(&mut self, quantizer_change: i32) {
        self.quantizer_change = Some(quantizer_change);
    }
}

/// `delta_qp()`, clause 9.3.3.10.
fn write_quantizer_change(sink: &mut impl BinSink, change: i32) {
    const LONGEST_PREFIX: u32 = 5;
    let magnitude = change.unsigned_abs();
    for place in 0..LONGEST_PREFIX.min(magnitude + 1) {
        sink.bin(context::QP_DELTA + usize::from(place > 0), place < magnitude);
    }
    if let Some(rest) = magnitude.checked_sub(LONGEST_PREFIX) {
        exp_golomb_bypass(sink, rest, 0);
    }
    if change != 0 {
        sink.bypass(change < 0);
    }
}

pub fn exp_golomb_bypass(sink: &mut impl BinSink, mut value: u32, mut order: u32) {
    while value >= (1 << order) {
        sink.bypass(true);
        value -= 1 << order;
        order += 1;
    }
    sink.bypass(false);
    sink.bypass_bits(value, order);
}

/// Parts of a bit that costs are counted in.
const ONE_BIT: f64 = 32768.0;

struct Table {
    /// In parts of a bit.
    whole: [u32; 128],
    bits: [f32; 128],
}

/// Prices of a bin by [`Context::outcome`]. The states stand for probabilities of the less likely value that fall from 0.5
/// to 0.01875 by a constant factor.
static PRICES: LazyLock<Table> = LazyLock::new(|| {
    let factor = (0.01875_f64 / 0.5).powf(1.0 / 63.0);
    let bits: [f64; 128] = std::array::from_fn(|outcome| {
        let unlikely = 0.5 * factor.powi((outcome >> 1) as i32);
        -(if outcome & 1 == 1 { unlikely } else { 1.0 - unlikely }).log2()
    });
    Table {
        whole: bits.map(|bits| (bits * ONE_BIT).round() as u32),
        bits: bits.map(|bits| bits as f32),
    }
});

/// Counts the bits that bins would take, with contexts that adapt as the bins pass.
#[derive(Clone)]
pub struct Estimate {
    contexts: Contexts,
    prices: &'static Table,
    /// In parts of a bit.
    sum: u64,
}

impl Estimate {
    /// The same contexts with nothing counted yet.
    pub fn restarted(&self) -> Self {
        Self { sum: 0, ..*self }
    }

    pub fn bits(&self) -> f64 {
        self.sum as f64 / ONE_BIT
    }

    /// Bits of one bin in the present state of its context.
    #[inline]
    pub fn price(&self, context: usize, bin: bool) -> f32 {
        self.prices.bits[self.contexts[context].outcome(bin)]
    }

    #[inline]
    pub fn cost(&self, context: usize, bin: bool) -> f64 {
        f64::from(self.price(context, bin))
    }
}

impl BinSink for Estimate {
    #[inline]
    fn bin(&mut self, context: usize, bin: bool) {
        self.sum += u64::from(self.prices.whole[self.contexts[context].outcome(bin)]);
        self.contexts[context].adapt(bin);
    }

    #[inline]
    fn bypass_bits(&mut self, _value: u32, count: u32) {
        self.sum += u64::from(count) * ONE_BIT as u64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Bins(String);

    impl BinSink for Bins {
        fn bin(&mut self, context: usize, bin: bool) {
            let name = if context == context::QP_DELTA {
                ['n', 'y']
            } else {
                ['0', '1']
            };
            self.0.push(name[usize::from(bin)]);
        }

        fn bypass_bits(&mut self, value: u32, count: u32) {
            self.0.extend(
                (0..count)
                    .rev()
                    .map(|bit| if value >> bit & 1 == 1 { 'i' } else { 'o' }),
            );
        }
    }

    #[test]
    fn changes_of_the_quantiser() {
        for (change, expected) in [(0, "n"), (1, "y0o"), (-3, "y110i"), (5, "y1111oo"), (-8, "y1111iioooi")] {
            let mut bins = Bins::default();
            write_quantizer_change(&mut bins, change);
            assert_eq!(bins.0, expected, "{change}");
        }
    }
}
