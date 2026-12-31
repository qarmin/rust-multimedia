//! Reference pictures: how they are marked, clause 8.2.5, and the lists that slices make of them.

pub(crate) mod lists;
#[cfg(test)]
mod tests;

use crate::decoders::h264::{
    order::Orders,
    slice_header::{Marking, Markings, Parity},
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Mark {
    #[default]
    Unused,
    Short,
    Long,
}

/// A frame, or the fields of one that were decoded so far.
#[derive(Debug, Clone)]
pub(crate) struct Stored<T> {
    pub(crate) picture: T,
    pub(crate) frame_num: u32,
    /// [`i32::MAX`] of a field that is not decoded.
    pub(crate) orders: Orders,
    /// Of the top and the bottom field.
    pub(crate) marks: [Mark; 2],
    pub(crate) long_index: u32,
    /// Stands for a `frame_num` that the stream left out.
    pub(crate) is_absent: bool,
}

impl<T> Stored<T> {
    fn has(&self, mark: Mark) -> bool {
        self.marks.contains(&mark)
    }

    fn is_whole(&self, mark: Mark) -> bool {
        self.marks == [mark; 2]
    }

    /// `PicOrderCnt`
    fn order(&self) -> i32 {
        self.orders[0].min(self.orders[1])
    }

    /// `FrameNumWrap`
    fn wrapped_number(&self, numbers: Numbers) -> i32 {
        let number = self.frame_num as i32;
        if self.frame_num > numbers.current {
            number - numbers.cycle
        } else {
            number
        }
    }
}

/// `frame_num` of the current picture and `MaxFrameNum`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Numbers {
    pub(crate) current: u32,
    pub(crate) cycle: i32,
}

/// The picture whose markings are applied.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Finished {
    pub(crate) numbers: Numbers,
    pub(crate) field: Option<Parity>,
    pub(crate) orders: Orders,
    /// The field before it belongs to the same frame.
    pub(crate) is_second_field: bool,
    pub(crate) is_absent: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct References<T> {
    stored: Vec<Stored<T>>,
    /// `Max(max_num_ref_frames, 1)`
    capacity: usize,
    /// Commands that named a picture that is not stored or left more than there is room for.
    contradictions: u32,
}

impl<T> Default for References<T> {
    fn default() -> Self {
        Self {
            stored: Vec::new(),
            capacity: 1,
            contradictions: 0,
        }
    }
}

impl<T: Clone> References<T> {
    pub(crate) fn set_capacity(&mut self, frames: u32) {
        self.capacity = frames.max(1) as usize;
    }

    /// How many of the markings so far do not fit the capacity, which is no error for a decoder.
    pub(crate) const fn contradictions(&self) -> u32 {
        self.contradictions
    }

    pub(crate) fn clear(&mut self) {
        self.stored.clear();
    }

    /// What is stored and holds real samples, the oldest first.
    pub(crate) fn present(&self) -> impl DoubleEndedIterator<Item = &T> {
        let present = self.stored.iter().filter(|entry| !entry.is_absent);
        present.map(|entry| &entry.picture)
    }

    /// Everything that is stored, the oldest first.
    pub(crate) fn stored(&self) -> &[Stored<T>] {
        &self.stored
    }

    /// Marks references as the finished picture asks for and stores it, clause 8.2.5.1.
    pub(crate) fn finish(&mut self, picture: T, finished: &Finished, markings: &Markings) {
        let mut own = (Mark::Short, 0);
        match markings {
            Markings::Restart { is_long_term } => {
                if !finished.is_second_field {
                    self.clear();
                }
                if *is_long_term {
                    own.0 = Mark::Long;
                }
            }
            Markings::SlidingWindow => {
                let joins_short =
                    finished.is_second_field && self.stored.last().is_some_and(|last| last.has(Mark::Short));
                if !joins_short {
                    self.slide(finished.numbers);
                }
            }
            Markings::Commands(commands) => {
                for command in commands {
                    self.apply(command, finished, &mut own);
                }
            }
        }
        // from then on such a picture counts as number zero
        let number = if markings.forgets_all() {
            0
        } else {
            finished.numbers.current
        };
        self.store(picture, finished, number, own);
    }

    fn store(&mut self, picture: T, finished: &Finished, frame_num: u32, (mark, long_index): (Mark, u32)) {
        let fields = finished
            .field
            .map_or([true; 2], |field| [field == Parity::Top, field == Parity::Bottom]);
        if finished.is_second_field
            && let Some(first) = self.stored.last_mut()
        {
            for index in 0..2 {
                if fields[index] {
                    first.marks[index] = mark;
                    first.orders[index] = finished.orders[index];
                }
            }
            first.frame_num = frame_num;
            if mark == Mark::Long {
                first.long_index = long_index;
            }
            return;
        }
        self.contradictions += u32::from(self.stored.len() >= self.capacity);
        // a damaged stream may keep more than it announced
        while self.stored.len() >= self.capacity {
            let oldest = self
                .stored
                .iter()
                .position(|entry| entry.has(Mark::Short))
                .unwrap_or_default();
            self.stored.remove(oldest);
        }
        let [top, bottom] = finished.orders;
        self.stored.push(Stored {
            picture,
            frame_num,
            orders: [
                if fields[0] { top } else { i32::MAX },
                if fields[1] { bottom } else { i32::MAX },
            ],
            marks: fields.map(|is_coded| if is_coded { mark } else { Mark::Unused }),
            long_index,
            is_absent: finished.is_absent,
        });
    }

    /// Clause 8.2.5.3.
    fn slide(&mut self, numbers: Numbers) {
        self.forget_unused();
        if self.stored.len() < self.capacity {
            return;
        }
        let oldest = (self.stored.iter().enumerate())
            .filter(|(_, entry)| entry.has(Mark::Short))
            .min_by_key(|(_, entry)| entry.wrapped_number(numbers))
            .map(|(index, _)| index);
        if let Some(oldest) = oldest {
            self.stored.remove(oldest);
        }
    }

    fn forget_unused(&mut self) {
        self.stored.retain(|entry| !entry.is_whole(Mark::Unused));
    }

    /// The fields that a picture number stands for, clause 8.2.4.1.
    fn find(&self, mark: Mark, number: i32, finished: &Finished) -> Option<(usize, [bool; 2])> {
        let number_of = |entry: &Stored<T>| match mark {
            Mark::Long => entry.long_index as i32,
            _ => entry.wrapped_number(finished.numbers),
        };
        let Some(field) = finished.field else {
            let index = (self.stored.iter()).position(|entry| entry.is_whole(mark) && number_of(entry) == number)?;
            return Some((index, [true; 2]));
        };
        let parity = if number & 1 == 1 { field } else { field.opposite() };
        let index = (self.stored.iter())
            .position(|entry| entry.marks[parity as usize] == mark && number_of(entry) == number >> 1)?;
        Some((index, [parity == Parity::Top, parity == Parity::Bottom]))
    }

    fn apply(&mut self, command: &Marking, finished: &Finished, own: &mut (Mark, u32)) {
        let current = finished.numbers.current as i32;
        let current = if finished.field.is_some() {
            2 * current + 1
        } else {
            current
        };
        match *command {
            Marking::ForgetShort { difference } => {
                let found = self.find(Mark::Short, current - difference as i32, finished);
                self.contradictions += u32::from(found.is_none());
                self.mark(found, Mark::Unused);
            }
            Marking::ForgetLong { number } => {
                self.mark(self.find(Mark::Long, number as i32, finished), Mark::Unused);
            }
            Marking::MakeLong { difference, index } => {
                let found = self.find(Mark::Short, current - difference as i32, finished);
                let partner = found.map(|(at, _)| at);
                self.release_long(index, partner);
                if let Some((at, _)) = found {
                    self.stored[at].long_index = index;
                }
                self.mark(found, Mark::Long);
            }
            Marking::LimitLong { count } => {
                for entry in &mut self.stored {
                    if entry.long_index >= count {
                        forget_long(entry);
                    }
                }
            }
            Marking::ForgetAll => {
                for entry in &mut self.stored {
                    entry.marks = [Mark::Unused; 2];
                }
            }
            Marking::KeepAsLong { index } => {
                let partner = finished.is_second_field.then(|| self.stored.len().wrapping_sub(1));
                self.release_long(index, partner);
                *own = (Mark::Long, index);
            }
        }
        // the first field stays where the second one looks for it
        let first = finished.is_second_field.then(|| self.stored.pop()).flatten();
        self.forget_unused();
        self.stored.extend(first);
    }

    fn mark(&mut self, found: Option<(usize, [bool; 2])>, mark: Mark) {
        if let Some((at, fields)) = found {
            let entry = &mut self.stored[at];
            for (field, is_meant) in entry.marks.iter_mut().zip(fields) {
                if is_meant {
                    *field = mark;
                }
            }
        }
    }

    /// Takes a long-term index away from who has it, unless that is the other field of `partner`.
    fn release_long(&mut self, index: u32, partner: Option<usize>) {
        for (at, entry) in self.stored.iter_mut().enumerate() {
            if entry.long_index == index && Some(at) != partner {
                forget_long(entry);
            }
        }
    }
}

fn forget_long<T>(entry: &mut Stored<T>) {
    for mark in &mut entry.marks {
        if *mark == Mark::Long {
            *mark = Mark::Unused;
        }
    }
}
