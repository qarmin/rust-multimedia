//! `Decode::repair` of JPEG files without restart markers: what follows the damage comes back in its place, and files without their first bytes are recognized.
#![cfg(feature = "jpeg")]
#![allow(clippy::unwrap_used)]

use imagia::{ColorType, Decode, Encode, FillMode, Image, Subsampling, Verdict};

const WIDTH: usize = 480;
const HEIGHT: usize = 360;
/// The largest mean difference of samples in the part that has to come back.
const NEAR: f64 = 4.0;

/// Slopes of colour with texture and a dark bar over the whole width, whose edges look like a seam.
fn picture() -> Image {
    let mut state = 7_u32;
    let mut data = Vec::with_capacity(WIDTH * HEIGHT * 3);
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            let noise = (state >> 16) as usize % 24;
            let disc = usize::from((x as i32 - 300).pow(2) + (y as i32 - 250).pow(2) < 3600) * 60;
            let bar = if (64..80).contains(&y) { 4 } else { 1 };
            for value in [40 + x / 4 + disc, 60 + y / 3, 150 - x / 8] {
                data.push(((value + noise) / bar) as u8);
            }
        }
    }
    Image::from_u8(WIDTH as u32, HEIGHT as u32, ColorType::Rgb, data).unwrap()
}

fn encoded(subsampling: Subsampling) -> Vec<u8> {
    let encode = Encode::Jpeg {
        quality: 85,
        subsampling,
    };
    picture().encode(encode).unwrap()
}

fn mean_difference(a: &Image, b: &Image, rows: core::ops::Range<usize>) -> f64 {
    let range = rows.start * WIDTH * 3..rows.end * WIDTH * 3;
    let (a, b) = (&a.as_u8().unwrap()[range.clone()], &b.as_u8().unwrap()[range]);
    let sum: u64 = a.iter().zip(b).map(|(&a, &b)| u64::from(a.abs_diff(b))).sum();
    sum as f64 / a.len() as f64
}

fn check(damage: &str, original: &[u8], damaged: &[u8]) {
    let whole = Decode::new(original).run().unwrap();
    let fixed = Decode::new(damaged).repair(FillMode::Gray).unwrap();
    assert_ne!(fixed.verdict, Verdict::Intact, "{damage}");
    let image = Decode::new(&fixed.bytes).strict(true).run().unwrap();
    for rows in [0..HEIGHT * 4 / 10, HEIGHT * 7 / 10..HEIGHT] {
        let difference = mean_difference(&whole, &image, rows.clone());
        assert!(difference < NEAR, "{damage}, rows {rows:?}: {difference}");
    }
}

fn noise(len: usize) -> Vec<u8> {
    let mut state = 99_u32;
    core::iter::repeat_with(|| {
        state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
        (state >> 16) as u8
    })
    .take(len)
    .collect()
}

#[test]
fn the_picture_behind_the_damage_comes_back_in_its_place() {
    const LOST: usize = 700;
    for subsampling in [Subsampling::S420, Subsampling::S422, Subsampling::S444] {
        let original = encoded(subsampling);
        let at = original.len() / 2;
        let (head, tail) = (&original[..at], &original[at..]);
        let cases = [
            ("bytes missing", [head, &tail[LOST..]].concat()),
            ("noise", [head, &noise(LOST), &tail[LOST..]].concat()),
            ("noise in between", [head, &noise(LOST), tail].concat()),
            ("zeros", [head, &[0; LOST], &tail[LOST..]].concat()),
        ];
        for (damage, damaged) in cases {
            check(&format!("{subsampling:?} {damage}"), &original, &damaged);
        }
    }
}

#[test]
fn a_cut_or_longer_file_gives_the_same_as_before() {
    let original = encoded(Subsampling::S420);
    let cut = &original[..original.len() * 6 / 10];
    let fixed = Decode::new(cut).repair(FillMode::Gray).unwrap();
    let image = Decode::new(&fixed.bytes).strict(true).run().unwrap();
    let partial = Decode::new(cut).partial(true).run().unwrap();
    assert_eq!(image.as_u8(), partial.as_u8());

    let longer = [&original[..], &noise(500)].concat();
    let fixed = Decode::new(&longer).repair(FillMode::Gray).unwrap();
    let image = Decode::new(&fixed.bytes).strict(true).run().unwrap();
    assert_eq!(image.as_u8(), Decode::new(&original).run().unwrap().as_u8());
}

#[test]
fn files_without_their_first_bytes_are_recognized() {
    const DESTROYED: usize = 32;
    let original = encoded(Subsampling::S420);
    let whole = Decode::new(&original).run().unwrap();
    let shifted = [&[7; 512], &original[..]].concat();
    let destroyed = [&[7; DESTROYED], &original[DESTROYED..]].concat();
    for (damaged, verdict) in [(shifted, Verdict::Tolerated), (destroyed, Verdict::Partial)] {
        let fixed = Decode::new(&damaged).repair(FillMode::Gray).unwrap();
        assert_eq!(fixed.verdict, verdict);
        let image = Decode::new(&fixed.bytes).strict(true).run().unwrap();
        assert_eq!(image.as_u8(), whole.as_u8());
    }
}

#[test]
fn damage_in_many_places_never_panics() {
    let original = encoded(Subsampling::S420);
    let random = noise(4000);
    for round in 0..150 {
        let mut damaged = original.clone();
        for n in 0..=round % 12 {
            let bytes = &random[(round * 13 + n * 7) % 3900..];
            let at = usize::from(u16::from_be_bytes([bytes[0], bytes[1]])) * original.len() / (1 << 16);
            let end = (at + usize::from(bytes[2])).min(damaged.len());
            match bytes[3] % 4 {
                0 => damaged[at.min(end)..end].fill(bytes[4]),
                1 => drop(damaged.drain(at.min(end)..end)),
                2 => drop(damaged.splice(at.min(end)..at.min(end), bytes[..60].iter().copied())),
                _ => damaged[at.min(end - 1)] ^= bytes[4],
            }
        }
        if let Ok(fixed) = Decode::new(&damaged).repair(FillMode::Gray) {
            Decode::new(&fixed.bytes).run().unwrap();
        }
    }
}
