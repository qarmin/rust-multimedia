//! What the tests of decoders share that make other frames out of damaged ones.

#![expect(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    reason = "a test fails here when something is wrong"
)]

use std::{fs, path::Path};

use super::{References, VideoDecoder, media::Packet};
use crate::{Cancel, Limits, containers};

const ROUNDS: usize = 7;
/// One of so many packets is damaged.
const DISTANCE: usize = 7;
/// One of so many packets that have a fault after a single bit is wrong may stay without it being found.
const FEWEST_FOR_ONE_LEFT: usize = 5;
const FEWEST_STAND_INS: usize = 100;
/// So many frames have another one for each that has none.
const FEWEST_FOR_ONE_WITHOUT: usize = 20;

fn random(state: &mut u32) -> usize {
    *state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
    (*state >> 8) as usize
}

/// Changes a few bytes anywhere, cuts the end off or puts noise there.
fn damaged(data: &[u8], state: &mut u32) -> Vec<u8> {
    let mut data = data.to_vec();
    let place = random(state) % data.len();
    match random(state) % 4 {
        0 => data.truncate(place),
        1 => data[place..].fill_with(|| random(state) as u8),
        2 => data[place..].fill(0),
        _ => data[place] ^= 1 << (random(state) % 8),
    }
    data
}

/// Goes through samples of the corpus as a repair does.
pub fn assert_stand_ins_have_no_faults<D: VideoDecoder>(names: &[&str], new: impl Fn() -> D) {
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let mut state = 1;
    let (mut count, mut without) = (0, 0);
    for name in names {
        let file = fs::read(corpus.join(name)).unwrap();
        let mut demuxer = containers::open(&file, Limits::default(), &Cancel::default()).unwrap();
        let packets: Vec<Packet<'_>> = std::iter::from_fn(|| demuxer.next_packet().unwrap()).collect();
        for round in 0..ROUNDS {
            let (mut checker, mut decoder) = (new(), new());
            checker.only_check();
            for (index, packet) in packets.iter().enumerate() {
                let mut packet = packet.clone();
                if index % DISTANCE == round % DISTANCE && !packet.data.is_empty() {
                    packet.data = damaged(&packet.data, &mut state).into();
                }
                if checker.references(&packet) == References::Missing {
                    continue;
                }
                if checker.send(&packet).is_err() {
                    let Some(stand_in) = checker.stand_in(&packet) else {
                        without += 1;
                        let _faulty = decoder.send(&packet);
                        continue;
                    };
                    packet.data = stand_in.data.into();
                    count += 1;
                    if let Some(share) = checker.unknown_share() {
                        assert!((0.0..=1.0).contains(&share), "{name}");
                    }
                    decoder.send(&packet).expect(name);
                } else {
                    let _unnoticed = decoder.send(&packet);
                }
            }
        }
    }
    assert!(count > FEWEST_STAND_INS, "{count}");
    assert!(without < count / FEWEST_FOR_ONE_WITHOUT, "{without} of {count}");
}

/// Goes through samples of the corpus as a repair does, with a single wrong bit in some packets. Most of them come back as they were.
pub fn assert_wrong_bits_are_found<D: VideoDecoder>(names: &[&str], new: impl Fn() -> D) {
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let mut state = 1;
    let (mut noticed, mut left) = (0, 0);
    for name in names {
        let file = fs::read(corpus.join(name)).unwrap();
        let mut demuxer = containers::open(&file, Limits::default(), &Cancel::default()).unwrap();
        let packets: Vec<Packet<'_>> = std::iter::from_fn(|| demuxer.next_packet().unwrap()).collect();
        let mut checker = new();
        checker.only_check();
        for (index, packet) in packets.iter().enumerate() {
            let mut damaged = packet.data.to_vec();
            if index % DISTANCE == 0 && !damaged.is_empty() {
                let place = random(&mut state) % damaged.len();
                damaged[place] ^= 1 << (random(&mut state) % 8);
            }
            let damaged = Packet {
                data: damaged.into(),
                ..packet.clone()
            };
            if checker.send(&damaged).is_ok() {
                continue;
            }
            noticed += 1;
            let stand_in = checker.stand_in(&damaged).map(|stand_in| stand_in.data);
            if stand_in.is_none_or(|data| *data != *packet.data) {
                left += 1;
                // what follows depends on a whole packet
                checker = new();
                checker.only_check();
                for packet in &packets[..=index] {
                    checker.send(packet).unwrap();
                }
            }
        }
    }
    assert!(noticed > FEWEST_FOR_ONE_LEFT, "{noticed}");
    assert!(left <= noticed / FEWEST_FOR_ONE_LEFT, "{left} of {noticed}");
}
