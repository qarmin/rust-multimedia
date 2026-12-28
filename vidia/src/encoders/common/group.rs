//! Which pictures of a group are coded before those that are shown earlier, and what each is predicted from.

/// Pictures between two anchors, with the second one, at most.
pub const LONGEST_GROUP: usize = 16;
/// Slots that a decoder keeps pictures in.
pub const SLOTS: usize = 8;
/// Slots of the anchors, taken in turn: two old ones and the next. Those behind them are for the pictures between anchors.
const ANCHORS: u8 = 3;

/// What a picture is for the others, which decides how well it is coded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    /// One of a row, each predicted from the one before it.
    Row,
    /// The last one of a row, which the next row looks back to.
    RowEnd,
    /// The last one of a group, coded first.
    Anchor,
    /// Between two others that are known, and more pictures are predicted from it. The depth is that of the halving.
    Inner(usize),
    /// No other picture is predicted from it.
    Leaf,
}

/// A picture that is coded, with the slots of the pictures around it.
#[derive(Debug, Clone, Copy)]
pub struct Coding {
    /// Number in the group from 1 on.
    pub number: usize,
    /// Pictures of the group.
    pub length: usize,
    pub layer: Layer,
    pub is_shown: bool,
    /// The slot that keeps the picture.
    pub keep: Option<u8>,
    /// The nearest known picture that is shown earlier.
    pub before: u8,
    /// An anchor before that one.
    pub older: Option<u8>,
    /// The nearest known picture that is shown later.
    pub after: Option<u8>,
}

/// What is sent for a group, in this order.
#[derive(Debug, Clone, Copy)]
pub enum Step {
    Code(Coding),
    /// A picture that was coded before is shown.
    Show {
        slot: u8,
    },
}

/// The order in which a group is coded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    /// Every picture after the one before it.
    Row,
    /// The last picture first, then the one in the middle of two that are known.
    Middles,
}

#[derive(Clone, Copy)]
struct Known {
    number: usize,
    slot: u8,
}

/// Plans the groups after a key picture, which fills all slots.
#[derive(Debug, Default, Clone)]
pub struct Groups {
    /// How many anchors there were since the key picture.
    anchors: u8,
}

/// Slots of the anchors before a group, and of its own.
struct Anchors {
    oldest: u8,
    before: u8,
    next: u8,
}

struct Plan {
    steps: Vec<Step>,
    before: u8,
    oldest: u8,
    length: usize,
}

impl Plan {
    /// The pictures between two that are coded.
    fn between(&mut self, before: Known, after: Known, depth: usize) {
        if after.number - before.number < 2 {
            return;
        }
        let number = before.number.midpoint(after.number);
        let is_inner = after.number - before.number > 2;
        let slot = ANCHORS + depth as u8;
        let older = if before.slot == self.before {
            self.oldest
        } else {
            self.before
        };
        self.steps.push(Step::Code(Coding {
            number,
            length: self.length,
            layer: if is_inner { Layer::Inner(depth) } else { Layer::Leaf },
            is_shown: !is_inner,
            keep: is_inner.then_some(slot),
            before: before.slot,
            older: (older != before.slot).then_some(older),
            after: Some(after.slot),
        }));
        if is_inner {
            let middle = Known { number, slot };
            self.between(before, middle, depth + 1);
            self.steps.push(Step::Show { slot });
            self.between(middle, after, depth + 1);
        }
    }
}

impl Groups {
    /// The next `count` pictures after the one that is shown.
    pub fn plan(&mut self, count: usize, order: Order) -> Vec<Step> {
        match order {
            Order::Middles if count > 1 => self.plan_middles(count),
            _ => self.plan_row(count),
        }
    }

    fn plan_row(&mut self, count: usize) -> Vec<Step> {
        let Anchors { oldest, before, next } = self.advance();
        let code = |number: usize| {
            let is_last = number == count;
            let (before, older) = if number == 1 {
                (before, oldest)
            } else {
                (ANCHORS, before)
            };
            Step::Code(Coding {
                number,
                length: count,
                layer: if is_last { Layer::RowEnd } else { Layer::Row },
                is_shown: true,
                keep: Some(if is_last { next } else { ANCHORS }),
                before,
                older: (older != before).then_some(older),
                after: None,
            })
        };
        (1..=count).map(code).collect()
    }

    /// Makes room for the next anchor.
    fn advance(&mut self) -> Anchors {
        let slot = |anchors: u8| anchors % ANCHORS;
        let before = slot(self.anchors);
        let oldest = slot(self.anchors.max(1) - 1);
        self.anchors += 1;
        let next = slot(self.anchors);
        if self.anchors >= 2 * ANCHORS {
            self.anchors -= ANCHORS;
        }
        Anchors { oldest, before, next }
    }

    fn plan_middles(&mut self, count: usize) -> Vec<Step> {
        let Anchors { oldest, before, next } = self.advance();
        let mut plan = Plan {
            steps: Vec::new(),
            before,
            oldest,
            length: count,
        };
        plan.steps.push(Step::Code(Coding {
            number: count,
            length: count,
            layer: Layer::Anchor,
            is_shown: false,
            keep: Some(next),
            before,
            older: (oldest != before).then_some(oldest),
            after: None,
        }));
        let start = Known {
            number: 0,
            slot: before,
        };
        let end = Known {
            number: count,
            slot: next,
        };
        plan.between(start, end, 0);
        plan.steps.push(Step::Show { slot: next });
        plan.steps
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_are_shown_in_order_and_references_are_known() {
        for (count, order) in (1..=LONGEST_GROUP).flat_map(|count| [(count, Order::Row), (count, Order::Middles)]) {
            let mut groups = Groups::default();
            let mut slots = [Some(0); 8];
            for group in 0..5 {
                let start = group * count;
                let mut shown = 0;
                for step in groups.plan(count, order) {
                    match step {
                        Step::Code(coding) => {
                            let own = start + coding.number;
                            let order_of = |slot: u8| slots[usize::from(slot)].unwrap();
                            let before = order_of(coding.before);
                            assert!(before < own);
                            assert!(coding.older.is_none_or(|older| order_of(older) < before));
                            assert!(coding.after.is_none_or(|after| order_of(after) > own));
                            for slot in [Some(coding.before), coding.older, coding.after].into_iter().flatten() {
                                assert!(order_of(slot).abs_diff(own) <= 2 * LONGEST_GROUP);
                            }
                            if let Some(slot) = coding.keep {
                                slots[usize::from(slot)] = Some(own);
                            }
                            if coding.is_shown {
                                shown += 1;
                                assert_eq!(coding.number, shown);
                            }
                        }
                        Step::Show { slot } => {
                            shown += 1;
                            assert_eq!(slots[usize::from(slot)], Some(start + shown));
                        }
                    }
                }
                assert_eq!(shown, count);
            }
        }
    }
}
