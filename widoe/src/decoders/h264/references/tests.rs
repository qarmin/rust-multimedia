use super::{
    Finished, Numbers, References,
    lists::{List, Presence, Request},
};
use crate::decoders::h264::slice_header::{ListChange, Marking, Markings, Parity, SliceKind};

const CYCLE: i32 = 16;
static NO_CHANGES: [Vec<ListChange>; 2] = [Vec::new(), Vec::new()];

/// Pictures are named by their order count.
fn finish(references: &mut References<i32>, number: u32, order: i32, markings: &Markings) {
    let finished = Finished {
        numbers: Numbers {
            current: number,
            cycle: CYCLE,
        },
        field: None,
        orders: [order; 2],
        is_second_field: false,
        is_absent: false,
    };
    references.finish(order, &finished, markings);
}

fn lose(references: &mut References<i32>, number: u32) {
    let finished = Finished {
        numbers: Numbers {
            current: number,
            cycle: CYCLE,
        },
        field: None,
        orders: [0; 2],
        is_second_field: false,
        is_absent: true,
    };
    references.finish(-1, &finished, &Markings::SlidingWindow);
}

fn stored(frames: u32, pictures: &[(u32, i32)]) -> References<i32> {
    let mut references = References::default();
    references.set_capacity(frames);
    for &(number, order) in pictures {
        finish(&mut references, number, order, &Markings::SlidingWindow);
    }
    references
}

fn request(kind: SliceKind, number: u32, order: i32, changes: &[Vec<ListChange>; 2]) -> Request<'_> {
    Request {
        kind,
        numbers: Numbers {
            current: number,
            cycle: CYCLE,
        },
        field: None,
        order,
        lengths: if kind == SliceKind::B { [3, 3] } else { [3, 0] },
        changes,
        skips_absent: true,
        needs_all: true,
    }
}

fn names(list: &List<i32>) -> Vec<Option<i32>> {
    list.iter()
        .map(|entry| entry.as_ref().map(|entry| entry.picture))
        .collect()
}

#[test]
fn the_window_slides_over_the_end_of_the_numbers() {
    let references = stored(3, &[(14, 0), (15, 8), (0, 16), (1, 24)]);
    let [list, _] = references.lists(&request(SliceKind::P, 2, 32, &NO_CHANGES));
    assert_eq!(names(&list), [Some(24), Some(16), Some(8)]);
}

#[test]
fn lists_of_b_slices_go_by_distance() {
    let references = stored(4, &[(0, 0), (1, 16), (2, 8)]);
    let [first, second] = references.lists(&request(SliceKind::B, 3, 12, &NO_CHANGES));
    assert_eq!(names(&first), [Some(8), Some(0), Some(16)]);
    assert_eq!(names(&second), [Some(16), Some(8), Some(0)]);
    // lists that are the same differ in their first two pictures
    let [first, second] = references.lists(&request(SliceKind::B, 3, 20, &NO_CHANGES));
    assert_eq!(names(&first), [Some(16), Some(8), Some(0)]);
    assert_eq!(names(&second), [Some(8), Some(16), Some(0)]);
}

#[test]
fn commands_make_and_forget_long_references() {
    let mut references = stored(4, &[(0, 0), (1, 8), (2, 16)]);
    let commands = vec![
        Marking::ForgetShort { difference: 1 },
        Marking::MakeLong {
            difference: 2,
            index: 0,
        },
    ];
    finish(&mut references, 3, 24, &Markings::Commands(commands));
    let changes = [vec![ListChange::Long(0)], Vec::new()];
    let [list, _] = references.lists(&request(SliceKind::P, 4, 32, &changes));
    assert_eq!(names(&list), [Some(8), Some(24), Some(0)]);
}

#[test]
fn what_is_older_than_a_lost_picture_is_not_trusted() {
    let mut references = stored(4, &[(0, 0), (1, 8)]);
    lose(&mut references, 2);
    finish(&mut references, 3, 24, &Markings::SlidingWindow);
    let [first, second] = references.lists(&request(SliceKind::B, 4, 20, &NO_CHANGES));
    let presence = |list: &List<i32>| -> Vec<_> { list.iter().flatten().map(|entry| entry.presence).collect() };
    assert_eq!(names(&first), [Some(8), Some(0), Some(24)]);
    assert_eq!(presence(&first), [Presence::Lost, Presence::Lost, Presence::Here]);
    assert_eq!(presence(&second), [Presence::Here, Presence::Lost, Presence::Lost]);
    let [list, _] = references.lists(&request(SliceKind::P, 4, 32, &NO_CHANGES));
    assert_eq!(presence(&list), [Presence::Here, Presence::Lost, Presence::Here]);
}

#[test]
fn fields_of_both_parities_take_turns() {
    let references = stored(4, &[(0, 0), (1, 8)]);
    let mut fields = request(SliceKind::P, 2, 16, &NO_CHANGES);
    fields.field = Some(Parity::Bottom);
    fields.lengths = [4, 0];
    let [list, _] = references.lists(&fields);
    let found: Vec<_> = list
        .iter()
        .flatten()
        .map(|entry| (entry.picture, entry.field))
        .collect();
    let (top, bottom) = (Some(Parity::Top), Some(Parity::Bottom));
    assert_eq!(found, [(8, bottom), (8, top), (0, bottom), (0, top)]);
}
