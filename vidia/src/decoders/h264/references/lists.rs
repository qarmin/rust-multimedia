//! Reference picture lists, clause 8.2.4.

use super::{Mark, Numbers, References, Stored};
use crate::decoders::h264::{
    order::Orders,
    slice_header::{ListChange, Parity, SliceKind},
};

/// Whether the stream has a picture that it refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Presence {
    Here,
    /// It may have been before the place where decoding began.
    Unknown,
    /// Its number is missing between those of two others.
    Lost,
}

/// A picture of a reference list.
#[derive(Debug, Clone)]
pub(crate) struct Listed<T> {
    pub(crate) picture: T,
    /// The field meant, `None` for the frame.
    pub(crate) field: Option<Parity>,
    pub(crate) orders: Orders,
    pub(crate) is_long: bool,
    pub(crate) presence: Presence,
    /// `PicNum` or `LongTermPicNum`
    number: i32,
}

/// What the lists of a slice depend on.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Request<'a> {
    pub(crate) kind: SliceKind,
    pub(crate) numbers: Numbers,
    pub(crate) field: Option<Parity>,
    /// `PicOrderCnt(CurrPic)`
    pub(crate) order: i32,
    /// Lengths of the lists.
    pub(crate) lengths: [u32; 2],
    pub(crate) changes: &'a [Vec<ListChange>; 2],
    /// Pictures that the stream left out have no order count.
    pub(crate) skips_absent: bool,
    /// The stream has to have all numbers, so that absent pictures are lost ones.
    pub(crate) needs_all: bool,
}

/// `None` where the stream has no picture, which is damage when a macroblock uses it.
pub(crate) type List<T> = Vec<Option<Listed<T>>>;

impl<T> Listed<T> {
    /// Stands in for a picture that the stream lacks.
    pub(crate) const fn substitute(picture: T, field: Option<Parity>, orders: Orders) -> Self {
        Self {
            picture,
            field,
            orders,
            is_long: false,
            presence: Presence::Unknown,
            number: i32::MIN,
        }
    }
}

impl<T: Clone> References<T> {
    pub(crate) fn lists(&self, request: &Request<'_>) -> [List<T>; 2] {
        let mut lists = match request.kind {
            SliceKind::P | SliceKind::SwitchingP => [self.by_number(request), Vec::new()],
            SliceKind::B => {
                let mut lists = [false, true].map(|is_second| self.by_order(request, is_second));
                if lists[1].len() > 1 && is_same(&lists[0], &lists[1]) {
                    lists[1].swap(0, 1);
                }
                lists
            }
            SliceKind::I | SliceKind::SwitchingI => Default::default(),
        };
        for ((list, &length), changes) in lists.iter_mut().zip(&request.lengths).zip(request.changes) {
            list.resize(length as usize, None);
            self.change(list, changes, request);
        }
        lists
    }

    /// Clauses 8.2.4.2.1 and 8.2.4.2.2.
    fn by_number(&self, request: &Request<'_>) -> List<T> {
        let is_field = request.field.is_some();
        let mut short = self.entries(Mark::Short, is_field);
        short.sort_by_key(|entry| -entry.wrapped_number(request.numbers));
        self.with_long(&short, request)
    }

    /// Clauses 8.2.4.2.3 and 8.2.4.2.4.
    fn by_order(&self, request: &Request<'_>, is_second: bool) -> List<T> {
        let is_field = request.field.is_some();
        let mut short = self.entries(Mark::Short, is_field);
        let newest_lost = (short.iter())
            .filter(|entry| entry.is_absent && request.skips_absent && request.needs_all)
            .map(|entry| entry.wrapped_number(request.numbers))
            .max();
        short.retain(|entry| !(entry.is_absent && request.skips_absent));
        let order = |entry: &&Stored<T>| entry.order();
        let (mut before, mut after): (Vec<_>, Vec<_>) = (short.into_iter()).partition(|entry| {
            let order = order(entry);
            // the first field of the current frame may have the same order count
            order < request.order || is_field && order == request.order
        });
        before.sort_by_key(|entry| std::cmp::Reverse(order(entry)));
        after.sort_by_key(order);
        let short = if is_second {
            [after, before].concat()
        } else {
            [before, after].concat()
        };
        let mut list = self.with_long(&short, request);
        // a lost picture could stand in the place of any that is older
        for entry in list.iter_mut().flatten().filter(|entry| !entry.is_long) {
            let number = if is_field { entry.number >> 1 } else { entry.number };
            if newest_lost.is_some_and(|lost| number < lost) {
                entry.presence = Presence::Lost;
            }
        }
        list
    }

    fn entries(&self, mark: Mark, is_field: bool) -> Vec<&Stored<T>> {
        (self.stored.iter())
            .filter(|entry| {
                if is_field {
                    entry.has(mark)
                } else {
                    entry.is_whole(mark)
                }
            })
            .collect()
    }

    fn with_long(&self, short: &[&Stored<T>], request: &Request<'_>) -> List<T> {
        let mut long = self.entries(Mark::Long, request.field.is_some());
        long.sort_by_key(|entry| entry.long_index);
        let parts = [(Mark::Short, short), (Mark::Long, &long)];
        match request.field {
            None => (parts.into_iter())
                .flat_map(|(mark, entries)| {
                    entries
                        .iter()
                        .map(move |entry| Some(listed(entry, mark, None, request)))
                })
                .collect(),
            Some(field) => (parts.into_iter())
                .flat_map(|(mark, entries)| alternate(entries, mark, field, request))
                .map(Some)
                .collect(),
        }
    }

    /// Clause 8.2.4.3.
    fn change(&self, list: &mut List<T>, changes: &[ListChange], request: &Request<'_>) {
        let (current, cycle) = picture_numbers(request);
        let mut predicted = current;
        for (index, change) in changes.iter().enumerate().take(list.len()) {
            let (mark, number) = match *change {
                ListChange::Short(difference) => {
                    predicted += difference;
                    if predicted < 0 {
                        predicted += cycle;
                    } else if predicted >= cycle {
                        predicted -= cycle;
                    }
                    let number = if predicted > current {
                        predicted - cycle
                    } else {
                        predicted
                    };
                    (Mark::Short, number)
                }
                ListChange::Long(number) => (Mark::Long, number as i32),
            };
            let picture = self.numbered(mark, number, request);
            let is_long = mark == Mark::Long;
            let length = list.len();
            list.insert(index, picture);
            let mut position = 0;
            list.retain(|entry| {
                position += 1;
                let is_moved = |entry: &Listed<T>| entry.is_long == is_long && entry.number == number;
                position <= index + 1 || !entry.as_ref().is_some_and(is_moved)
            });
            list.resize(length, None);
        }
    }

    fn numbered(&self, mark: Mark, number: i32, request: &Request<'_>) -> Option<Listed<T>> {
        let is_field = request.field.is_some();
        let entries = self.entries(mark, is_field);
        match request.field {
            None => (entries.into_iter())
                .map(|entry| listed(entry, mark, None, request))
                .find(|listed| listed.number == number),
            Some(_) => (entries.into_iter())
                .flat_map(|entry| Parity::BOTH.map(|parity| (entry, parity)))
                .filter(|(entry, parity)| entry.marks[*parity as usize] == mark)
                .map(|(entry, parity)| listed(entry, mark, Some(parity), request))
                .find(|listed| listed.number == number),
        }
    }
}

fn is_same<T>(first: &List<T>, second: &List<T>) -> bool {
    let key = |entry: &Option<Listed<T>>| entry.as_ref().map(|entry| (entry.is_long, entry.number));
    first.len() == second.len() && first.iter().map(key).eq(second.iter().map(key))
}

/// `CurrPicNum` and `MaxPicNum`
const fn picture_numbers(request: &Request<'_>) -> (i32, i32) {
    let Numbers { current, cycle } = request.numbers;
    if request.field.is_some() {
        (2 * current as i32 + 1, 2 * cycle)
    } else {
        (current as i32, cycle)
    }
}

fn listed<T: Clone>(entry: &Stored<T>, mark: Mark, field: Option<Parity>, request: &Request<'_>) -> Listed<T> {
    let number = match mark {
        Mark::Long => entry.long_index as i32,
        _ => entry.wrapped_number(request.numbers),
    };
    Listed {
        picture: entry.picture.clone(),
        field,
        orders: entry.orders,
        is_long: mark == Mark::Long,
        presence: match (entry.is_absent, request.needs_all) {
            (false, _) => Presence::Here,
            (true, false) => Presence::Unknown,
            (true, true) => Presence::Lost,
        },
        number: field.map_or(number, |_| 2 * number + i32::from(field == request.field)),
    }
}

/// Clause 8.2.4.2.5: fields of both parities in turn, for as long as there are both.
fn alternate<T: Clone>(entries: &[&Stored<T>], mark: Mark, first: Parity, request: &Request<'_>) -> Vec<Listed<T>> {
    let mut fields = [first, first.opposite()].map(|parity| {
        (entries.iter())
            .filter(move |entry| entry.marks[parity as usize] == mark)
            .map(move |entry| listed(entry, mark, Some(parity), request))
            .collect::<Vec<_>>()
            .into_iter()
    });
    let mut list = Vec::new();
    let mut turn = 0;
    loop {
        let Some(field) = fields[turn].next() else { break };
        list.push(field);
        turn ^= 1;
    }
    list.extend(fields.into_iter().flatten());
    list
}
