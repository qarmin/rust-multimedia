//! `Decode::repair_with` of JPEG files that lost their tables and their size, with another picture as the reference.
#![cfg(feature = "jpeg")]
#![allow(clippy::unwrap_used)]

use imagia::{ColorType, Decode, Description, Encode, FillMode, Image, RepairOptions, Repaired, Subsampling, Verdict};

const WIDTH: usize = 480;
const HEIGHT: usize = 368;
/// The largest mean difference of samples that a wrong guess of the brightness leaves.
const NEAR: f64 = 12.0;
const LOST_ROWS: usize = HEIGHT / 3;

/// Slopes of colour with texture and a black disc, at a place of its own for each `seed`.
fn picture(width: usize, height: usize, seed: u32) -> Image {
    let mut state = seed;
    let mut data = Vec::with_capacity(width * height * 3);
    for y in 0..height {
        for x in 0..width {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            let noise = (state >> 16) as usize % 16;
            let centre = 200 + seed as i32 * 20;
            let is_black = (x as i32 - centre).pow(2) + (y as i32 - 250).pow(2) < 3600;
            for value in [40 + x / 3, 60 + y / 2, 200 - x / 4] {
                data.push(if is_black { 0 } else { value + noise } as u8);
            }
        }
    }
    Image::from_u8(width as u32, height as u32, ColorType::Rgb, data).unwrap()
}

fn encoded(image: &Image, subsampling: Subsampling) -> Vec<u8> {
    let quality = 90;
    image.encode(Encode::Jpeg { quality, subsampling }).unwrap()
}

fn repaired(damaged: &[u8], references: &[&[u8]]) -> imagia::Result<Repaired> {
    let fill = FillMode::Gray;
    Decode::new(damaged).repair_with(&RepairOptions { fill, references })
}

fn check(name: &str, original: &[u8], fixed: &Repaired) {
    assert_eq!(fixed.verdict, Verdict::Partial, "{name}");
    assert_eq!(fixed.description, Description::Reference, "{name}");
    let (whole, image) = (
        Decode::new(original).run().unwrap(),
        Decode::new(&fixed.bytes).strict(true).run().unwrap(),
    );
    assert_eq!(
        (image.width(), image.height()),
        (whole.width(), whole.height()),
        "{name}"
    );
    let from = LOST_ROWS * whole.width() as usize * 3;
    let (a, b) = (&whole.as_u8().unwrap()[from..], &image.as_u8().unwrap()[from..]);
    let sum: u64 = a.iter().zip(b).map(|(&a, &b)| u64::from(a.abs_diff(b))).sum();
    let difference = sum as f64 / a.len() as f64;
    assert!(difference < NEAR, "{name}: {difference}");
}

#[test]
fn a_picture_without_its_start_is_read_with_the_tables_of_another_one() {
    for subsampling in [Subsampling::S420, Subsampling::S422, Subsampling::S444] {
        let original = encoded(&picture(WIDTH, HEIGHT, 1), subsampling);
        let reference = encoded(&picture(WIDTH, HEIGHT, 5), subsampling);
        let cut = &original[original.len() / 5..];
        repaired(cut, &[]).unwrap_err();
        let mut wiped = original.clone();
        wiped[..original.len() / 5].fill(0);
        for (name, damaged) in [("cut", cut), ("wiped", &wiped)] {
            let fixed = repaired(damaged, &[&reference]).unwrap();
            check(&format!("{subsampling:?} {name}"), &original, &fixed);
        }
    }
}

#[test]
fn a_picture_that_lost_only_its_tables_comes_back_whole() {
    let original = encoded(&picture(WIDTH, HEIGHT, 1), Subsampling::S420);
    let reference = encoded(&picture(WIDTH, HEIGHT, 5), Subsampling::S420);
    let scan = original.windows(2).position(|pair| pair == [0xFF, 0xDA]).unwrap();
    let fixed = repaired(&original[scan..], &[&reference]).unwrap();
    assert_eq!(fixed.verdict, Verdict::Partial);
    let image = Decode::new(&fixed.bytes).run().unwrap();
    assert_eq!(image, Decode::new(&original).run().unwrap());
}

#[test]
fn a_turned_reference_fits_as_well_and_the_right_one_of_several_is_taken() {
    let original = encoded(&picture(WIDTH, HEIGHT, 1), Subsampling::S420);
    let turned = encoded(&picture(HEIGHT, WIDTH, 5), Subsampling::S420);
    let other = encoded(&picture(WIDTH - 80, HEIGHT, 5), Subsampling::S420);
    let cut = &original[original.len() / 5..];
    let fixed = repaired(cut, &[&other, b"no picture", &turned]).unwrap();
    check("turned", &original, &fixed);
}

#[test]
fn a_reference_changes_nothing_for_files_that_describe_themselves() {
    let original = encoded(&picture(WIDTH, HEIGHT, 1), Subsampling::S420);
    let reference = encoded(&picture(WIDTH, HEIGHT, 5), Subsampling::S420);
    let fixed = repaired(&original, &[&reference]).unwrap();
    assert_eq!((fixed.verdict, &fixed.bytes), (Verdict::Intact, &original));
    let cut = &original[..original.len() / 2];
    let (with, without) = (repaired(cut, &[&reference]).unwrap(), repaired(cut, &[]).unwrap());
    assert_eq!(with.bytes, without.bytes);
    assert_eq!(with.description, Description::Stored);
}
