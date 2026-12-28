//! What pictures are predicted from, decided before any of them is coded.

use std::sync::Arc;

use super::{
    group::Role,
    headers::{FRAME_NUM_MASK, MAX_REFERENCES, kept_pictures},
    picture::Picture,
    reference::Stored,
};

/// Where a reference comes from.
#[derive(Clone)]
pub(super) enum Link {
    Coded(Arc<Stored>),
    /// Another one of the pictures that are coded together.
    Task(usize),
}

/// A picture that a decoder keeps.
#[derive(Clone)]
struct Known {
    number: i64,
    frame_num: u32,
    link: Link,
}

/// What the coding of a picture changes for the later ones.
#[derive(Clone, Default)]
pub(super) struct State {
    /// In the order of coding.
    known: Vec<Known>,
    /// Pictures that others may be predicted from since the last key picture.
    frame_num: u32,
    idr_id: u32,
    pub(super) last_key: i64,
}

/// How a picture is coded.
pub(super) struct Task {
    pub(super) source: Arc<Picture>,
    /// Position among the pictures as they are shown, and since the last key picture.
    pub(super) number: i64,
    pub(super) position: i64,
    pub(super) role: Role,
    pub(super) lists: [Vec<Link>; 2],
    /// The numbers of the first list for a P picture unless it is what a decoder expects.
    pub(super) order: Option<Vec<u32>>,
    pub(super) frame_num: u32,
    pub(super) idr_id: u32,
    /// Quantiser of every macroblock, in raster order.
    pub(super) qps: Vec<i32>,
    /// How much the errors of every macroblock count.
    pub(super) weights: Option<Vec<f32>>,
}

/// The settings that a plan depends on.
#[derive(Clone, Copy)]
pub(super) struct Reach {
    pub(super) reorders: bool,
    /// Pictures of a list that are searched.
    pub(super) references: usize,
}

/// The pictures before and behind a position, the nearest first.
fn lists(known: &[Known], number: i64, role: Role, references: usize) -> [Vec<&Known>; 2] {
    let mut sorted: Vec<&Known> = known.iter().collect();
    sorted.sort_by_key(|known| (known.number - number).abs());
    let (mut before, mut behind): (Vec<_>, Vec<_>) = sorted.into_iter().partition(|known| known.number < number);
    before.truncate(if role.is_between() { 1 } else { references });
    behind.truncate(1);
    [before, behind]
}

/// The numbers of a list for a P picture unless it is what a decoder expects, the pictures coded last first.
fn unusual_order(known: &[Known], list: &[&Known]) -> Option<Vec<u32>> {
    let number = |known: &Known| known.frame_num & FRAME_NUM_MASK;
    let wanted: Vec<u32> = list.iter().map(|known| number(known)).collect();
    let expected = known.iter().rev().map(number);
    (!expected.take(wanted.len()).eq(wanted.iter().copied())).then_some(wanted)
}

impl State {
    /// Adds the next picture to the tasks.
    pub(super) fn plan(
        &mut self,
        tasks: &mut Vec<Task>,
        (number, role): (i64, Role),
        source: Arc<Picture>,
        (qps, weights): (Vec<i32>, Option<Vec<f32>>),
        reach: Reach,
    ) {
        if role == Role::Key {
            self.known.clear();
            self.frame_num = 0;
            self.idr_id = (self.idr_id + 1) & 0xFFFF;
            self.last_key = number;
        }
        let lists = lists(&self.known, number, role, reach.references.min(MAX_REFERENCES));
        let order = (role == Role::Forward)
            .then(|| unusual_order(&self.known, &lists[0]))
            .flatten();
        tasks.push(Task {
            source,
            number,
            position: number - self.last_key,
            role,
            lists: lists.map(|list| list.iter().map(|known| known.link.clone()).collect()),
            order,
            frame_num: self.frame_num & FRAME_NUM_MASK,
            idr_id: self.idr_id,
            qps,
            weights,
        });
        if role.is_reference() {
            if self.known.len() == kept_pictures(reach.reorders) {
                self.known.remove(0);
            }
            self.known.push(Known {
                number,
                frame_num: self.frame_num,
                link: Link::Task(tasks.len() - 1),
            });
            self.frame_num += 1;
        }
    }

    /// Puts the coded pictures in place of the tasks.
    pub(super) fn settle(&mut self, coded: impl Fn(usize) -> Arc<Stored>) {
        for known in &mut self.known {
            if let Link::Task(task) = known.link {
                known.link = Link::Coded(coded(task));
            }
        }
    }
}
