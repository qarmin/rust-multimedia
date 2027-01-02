//! `Decode::repair` and `Decode::strict` of progressive JPEG files with damage in the middle of one of their scans.
#![cfg(feature = "jpeg")]
#![allow(clippy::unwrap_used)]

use imagia::{ColorType, Decode, Encode, FillMode, Image, Subsampling, Verdict};

const WIDTH: usize = 640;
const HEIGHT: usize = 480;
const LOST: usize = 600;

fn noise(len: usize) -> Vec<u8> {
    let mut state = 99_u32;
    core::iter::repeat_with(|| {
        state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
        (state >> 16) as u8
    })
    .take(len)
    .collect()
}

/// Waves of changing height with patches of texture, as no part of a photo looks like another.
fn picture() -> Image {
    let random = noise(WIDTH * HEIGHT);
    let mut data = Vec::with_capacity(WIDTH * HEIGHT * 3);
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let wave = ((x * x / 97 + y * 3) % 256).abs_diff(128) + ((y * y / 61 + x * 2) % 200).abs_diff(100);
            let is_rough = (x / 80 + y / 60 * 3) % 4 == 0;
            let texture = usize::from(random[y * WIDTH + x]) / if is_rough { 5 } else { 60 };
            for base in [20 + x / 20, 10 + y / 16, 40 - x / 20] {
                data.push((base + wave * 2 / 3 + texture) as u8);
            }
        }
    }
    Image::from_u8(WIDTH as u32, HEIGHT as u32, ColorType::Rgb, data).unwrap()
}

fn encoded(subsampling: Subsampling) -> Vec<u8> {
    let encode = Encode::JpegProgressive {
        quality: 85,
        subsampling,
    };
    picture().encode(encode).unwrap()
}

/// The share of samples in percent that are more than a little off.
fn wrong(a: &Image, b: &Image) -> usize {
    const A_LITTLE: u8 = 10;
    let (a, b) = (a.as_u8().unwrap(), b.as_u8().unwrap());
    let count = a.iter().zip(b).filter(|&(&a, &b)| a.abs_diff(b) > A_LITTLE).count();
    count * 100 / a.len()
}

fn repaired(damaged: &[u8]) -> Image {
    let fixed = Decode::new(damaged).repair(FillMode::Gray).unwrap();
    assert_ne!(fixed.verdict, Verdict::Intact);
    Decode::new(&fixed.bytes).strict(true).run().unwrap()
}

#[test]
fn only_what_was_in_the_damaged_bytes_is_lost() {
    for subsampling in [Subsampling::S420, Subsampling::S444] {
        let original = encoded(subsampling);
        let whole = Decode::new(&original).run().unwrap();
        for percent in [10, 20, 35, 50, 65, 80, 92] {
            let at = original.len() * percent / 100;
            let (head, tail) = (&original[..at], &original[at..]);
            let cases = [
                ("bytes missing", [head, &tail[LOST..]].concat()),
                ("noise", [head, &noise(LOST), &tail[LOST..]].concat()),
                ("zeros", [head, &[0; LOST], &tail[LOST..]].concat()),
            ];
            for (damage, damaged) in cases {
                let share = wrong(&whole, &repaired(&damaged));
                let most = match (percent, damage) {
                    (10, _) => 20,
                    (_, "zeros") => 25,
                    _ => 14,
                };
                assert!(
                    share <= most,
                    "{subsampling:?}, {damage} at {percent}%: {share}% are wrong"
                );
            }
        }
    }
}

#[test]
fn a_duplicated_part_costs_nothing() {
    let original = encoded(Subsampling::S420);
    let whole = Decode::new(&original).run().unwrap();
    let length = original.len() / 3;
    let at = original.len() / 4;
    let damaged = [&original[..at + length], &original[at..]].concat();
    assert_eq!(wrong(&whole, &repaired(&damaged)), 0);
}

#[test]
fn strict_notices_missing_bytes_in_every_scan() {
    let original = encoded(Subsampling::S420);
    Decode::new(&original).strict(true).run().unwrap();
    for percent in 3..97 {
        let at = original.len() * percent / 100;
        let damaged = [&original[..at], &original[at + 100..]].concat();
        assert!(Decode::new(&damaged).strict(true).run().is_err(), "{percent}%");
    }
}

#[test]
fn a_cut_file_keeps_what_was_read() {
    let original = encoded(Subsampling::S420);
    for percent in [20, 50, 80] {
        let cut = &original[..original.len() * percent / 100];
        let partial = Decode::new(cut).partial(true).run().unwrap();
        assert_eq!(wrong(&partial, &repaired(cut)), 0, "{percent}%");
    }
}

#[test]
fn damage_in_many_places_never_panics() {
    let original = encoded(Subsampling::S422);
    let random = noise(4000);
    for round in 0..12 {
        let mut damaged = original.clone();
        for step in 0..=round % 5 {
            let place = usize::from(random[round * 9 + step]) << 8 | usize::from(random[round * 9 + step + 1]);
            let at = place * (damaged.len() - 1) / 0xFFFF;
            let end = (at + 1 + (round * 37 + step * 211) % 900).min(damaged.len());
            match (round + step) % 3 {
                0 => drop(damaged.drain(at..end)),
                1 => damaged[at..end].copy_from_slice(&random[..end - at]),
                _ => damaged[at] ^= 0x10,
            }
        }
        if let Ok(fixed) = Decode::new(&damaged).repair(FillMode::Gray) {
            Decode::new(&fixed.bytes).strict(true).run().unwrap();
        }
    }
}
