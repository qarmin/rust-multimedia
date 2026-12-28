//! Which pictures lack samples because the stream begins between two key pictures. Some streams have no others than the
//! first and renew the picture bit by bit instead, with a message where that begins, clause D.2.8.

use crate::decoders::h264::{pictures_until_recovery, slice_header::SliceHeader};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum State {
    /// Pictures from this order count on are complete.
    From(i32),
    /// Nothing told yet when they will be.
    #[default]
    Unknown,
    /// They are from the frame on whose number is `count` more than `start`.
    After { start: u32, count: u32 },
}

#[derive(Default)]
pub(crate) struct Refresh {
    state: State,
    /// From the message in front of the picture that comes next.
    announced: Option<u32>,
}

impl Refresh {
    pub(crate) fn announce(&mut self, message: &[u8]) {
        self.announced = pictures_until_recovery(message).or(self.announced);
    }

    /// Whether the picture that begins has all its samples as far as the beginning of the stream matters.
    pub(crate) fn next(&mut self, header: &SliceHeader, order: i32, is_first: bool) -> bool {
        let announced = self.announced.take();
        if is_first {
            self.state = State::Unknown;
        }
        if header.restart.is_some() {
            self.state = State::From(i32::MIN);
        }
        if self.state == State::Unknown {
            let count = announced.or_else(|| header.kind.is_intra().then_some(0));
            if let Some(count) = count {
                let start = header.frame_num;
                self.state = State::After { start, count };
            }
        }
        if let State::After { start, count } = self.state {
            let cycle = 1 << header.sequence().frame_num_bits;
            if (header.frame_num + cycle - start) % cycle >= count {
                // the other field may be shown before this one
                self.state = State::From(order - i32::from(header.field.is_some()));
            }
        }
        let is_complete = matches!(self.state, State::From(first) if order >= first);
        if header.markings.forgets_all() && is_complete {
            // orders begin anew
            self.state = State::From(i32::MIN);
        }
        is_complete
    }
}
