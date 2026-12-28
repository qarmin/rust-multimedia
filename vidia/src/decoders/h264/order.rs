//! Picture order counts, clause 8.2.1.

use crate::decoders::h264::{
    parameters::sequence::{ExpectedOrder, OrderCount, Sequence},
    slice_header::{OrderFields, Parity},
};

/// What the order count of a picture depends on.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Place {
    pub(crate) frame_num: u32,
    pub(crate) is_idr: bool,
    pub(crate) is_reference: bool,
    pub(crate) fields: OrderFields,
}

/// Order counts of the top and the bottom field. A field picture sets only its own.
pub(crate) type Orders = [i32; 2];

/// Remembers what the next order count is relative to.
#[derive(Debug, Clone, Default)]
pub(crate) struct OrderCounter {
    /// `prevPicOrderCntMsb` and `prevPicOrderCntLsb`
    high: i32,
    low: i32,
    frame_num: u32,
    /// `FrameNumOffset`
    offset: i32,
}

impl OrderCounter {
    pub(crate) fn next(&mut self, sequence: &Sequence, place: &Place) -> Orders {
        if place.is_idr {
            *self = Self::default();
        }
        if let OrderCount::Coded { bits } = sequence.order {
            return self.coded(1 << bits, place);
        }
        if self.frame_num > place.frame_num {
            self.offset = self.offset.wrapping_add(1 << sequence.frame_num_bits);
        }
        self.frame_num = place.frame_num;
        let number = self.offset.wrapping_add(place.frame_num as i32);
        match &sequence.order {
            OrderCount::Expected(expected) => expected_orders(expected, number, place),
            _ => [number.wrapping_mul(2).wrapping_sub(i32::from(!place.is_reference)); 2],
        }
    }

    /// For a frame that the stream left out, whose coded order nobody knows.
    pub(crate) fn skip(&mut self, sequence: &Sequence, frame_num: u32) -> Orders {
        if matches!(sequence.order, OrderCount::Coded { .. }) {
            return [0; 2];
        }
        self.next(
            sequence,
            &Place {
                frame_num,
                is_idr: false,
                is_reference: true,
                fields: OrderFields::default(),
            },
        )
    }

    /// A picture that forgot all references counts from zero on, clause 8.2.1. Returns its new order counts.
    pub(crate) fn restart(&mut self, orders: Orders, field: Option<Parity>) -> Orders {
        let orders = match field {
            Some(_) => [0; 2],
            None => orders.map(|order| order.wrapping_sub(orders[0].min(orders[1]))),
        };
        *self = Self {
            low: if field == Some(Parity::Bottom) { 0 } else { orders[0] },
            ..Self::default()
        };
        orders
    }

    /// Clause 8.2.1.1.
    fn coded(&mut self, cycle: i32, place: &Place) -> Orders {
        let low = place.fields.lsb as i32;
        let high = if low < self.low && self.low - low >= cycle / 2 {
            self.high.wrapping_add(cycle)
        } else if low > self.low && low - self.low > cycle / 2 {
            self.high.wrapping_sub(cycle)
        } else {
            self.high
        };
        if place.is_reference {
            (self.high, self.low) = (high, low);
        }
        let order = high.wrapping_add(low);
        [order, order.wrapping_add(place.fields.bottom_delta)]
    }
}

/// Clause 8.2.1.2.
fn expected_orders(expected: &ExpectedOrder, number: i32, place: &Place) -> Orders {
    let length = expected.cycle.len() as i32;
    let mut count = if length == 0 { 0 } else { number };
    if !place.is_reference && count > 0 {
        count -= 1;
    }
    let sum = |deltas: &[i32]| deltas.iter().fold(0_i32, |sum, &delta| sum.wrapping_add(delta));
    let mut order = if count > 0 {
        let (cycles, position) = ((count - 1) / length, (count - 1) % length);
        let begun = expected.cycle.get(..=position as usize).unwrap_or_default();
        cycles.wrapping_mul(sum(&expected.cycle)).wrapping_add(sum(begun))
    } else {
        0
    };
    if !place.is_reference {
        order = order.wrapping_add(expected.non_reference);
    }
    let [first, second] = place.fields.deltas;
    let order = order.wrapping_add(first);
    [order, order.wrapping_add(expected.bottom).wrapping_add(second)]
}
