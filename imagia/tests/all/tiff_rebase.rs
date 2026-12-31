//! `Decode::repair` of TIFF files that lost or gained bytes or whose header is destroyed: strips behind the damage are found where they are now.
#![allow(clippy::unwrap_used)]

use imagia::{ColorType, Decode, Encode, FillMode, Image, TiffCompression, Verdict};

const SIDE: usize = 192;
const HEADER: usize = 32;

fn picture() -> Image {
    let mut state = 5_u32;
    let mut data = Vec::with_capacity(SIDE * SIDE * 3);
    for y in 0..SIDE {
        for x in 0..SIDE {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            let noise = (state >> 16) as usize % 6;
            data.extend([x + noise, y / 2 + x / 4 + noise, 200 - y + noise].map(|value| value as u8));
        }
    }
    Image::from_u8(SIDE as u32, SIDE as u32, ColorType::Rgb, data).unwrap()
}

fn right_rows(fixed: &[u8]) -> usize {
    let image = Decode::new(fixed).strict(true).run().unwrap();
    let original = picture();
    assert_eq!((image.width(), image.height()), (original.width(), original.height()));
    let rows = |image: &Image| -> Vec<Vec<u8>> {
        image
            .as_u8()
            .unwrap()
            .as_chunks::<{ SIDE * 3 }>()
            .0
            .iter()
            .map(|row| row.to_vec())
            .collect()
    };
    rows(&image)
        .iter()
        .zip(&rows(&original))
        .filter(|(a, b)| a == b)
        .count()
}

fn files() -> Vec<(String, Vec<u8>)> {
    [TiffCompression::None, TiffCompression::Deflate, TiffCompression::Lzw]
        .into_iter()
        .flat_map(|compression| {
            [
                Encode::TiffWith { compression },
                Encode::TiffTiled { compression, tile: 32 },
            ]
            .map(|encode| (format!("{encode:?}"), picture().encode(encode).unwrap()))
        })
        .collect()
}

fn number(file: &[u8], at: usize, size: usize) -> usize {
    file[at..at + size]
        .iter()
        .rev()
        .fold(0, |sum, &byte| sum << 8 | usize::from(byte))
}

/// The file with its directory and the lists of strips at the end, where most programs write them.
fn with_directory_last(mut file: Vec<u8>) -> Vec<u8> {
    const ENTRY: usize = 12;
    let at = number(&file, 4, 4);
    let count = number(&file, at, 2);
    let mut directory = file[at..at + 2 + count * ENTRY + 4].to_vec();
    for entry in (2..2 + count * ENTRY).step_by(ENTRY) {
        let size = match number(&directory, entry + 2, 2) {
            3 => 2,
            4 => 4,
            5 => 8,
            _ => 1,
        } * number(&directory, entry + 4, 4);
        if size > 4 {
            let from = number(&directory, entry + 8, 4);
            directory[entry + 8..entry + 12].copy_from_slice(&(file.len() as u32).to_le_bytes());
            file.extend_from_within(from..from + size);
            file[from..from + size].fill(0);
        }
    }
    file[at..at + directory.len()].fill(0);
    let new = file.len() as u32;
    file[4..8].copy_from_slice(&new.to_le_bytes());
    file.extend(directory);
    file
}

#[test]
fn strips_behind_missing_or_added_bytes_come_back() {
    const CHANGED: usize = 300;
    let last = files()
        .into_iter()
        .map(|(name, file)| (name, with_directory_last(file)));
    // uncompressed samples do not tell that they are moved when the directory is in front of them
    let first = files().into_iter().filter(|(name, _)| !name.contains("None"));
    for (name, original) in last.chain(first) {
        let at = original.len() / 2;
        let missing = [&original[..at], &original[at + CHANGED..]].concat();
        let added = [&original[..at], &[0x5A; CHANGED], &original[at..]].concat();
        for (damage, damaged) in [("missing", missing), ("added", added)] {
            let fixed = Decode::new(&damaged).repair(FillMode::Gray);
            let fixed = fixed.unwrap_or_else(|error| panic!("{name}, {damage}: {error}"));
            assert_eq!(fixed.verdict, Verdict::Partial, "{name}, {damage}");
            let right = right_rows(&fixed.bytes);
            // where the damage begins is only a guess without rows as wide as the picture
            let is_guess = name.contains("Tiled { compression: None");
            let least = if is_guess { SIDE * 2 / 5 } else { SIDE * 3 / 5 };
            assert!(right >= least, "{name}, {damage}: {right} rows");
        }
    }
}

#[test]
fn a_destroyed_header_costs_the_first_strip_at_most() {
    for (name, original) in files() {
        let original = with_directory_last(original);
        let destroyed = [&[0x5A; HEADER], &original[HEADER..]].concat();
        let cut = original[HEADER..].to_vec();
        for (damage, damaged) in [("destroyed", destroyed), ("cut", cut)] {
            let fixed = Decode::new(&damaged).repair(FillMode::Gray);
            let fixed = fixed.unwrap_or_else(|error| panic!("{name}, {damage}: {error}"));
            assert_eq!(fixed.verdict, Verdict::Partial, "{name}, {damage}");
            let right = right_rows(&fixed.bytes);
            assert!(right >= SIDE * 3 / 5, "{name}, {damage}: {right} rows");
        }
    }
}

#[test]
fn a_damaged_strip_does_not_cost_those_behind_it() {
    let original = picture()
        .encode(Encode::TiffWith {
            compression: TiffCompression::Deflate,
        })
        .unwrap();
    let mut damaged = original;
    let at = damaged.len() / 3;
    damaged[at..at + 40].fill(0xFF);
    let fixed = Decode::new(&damaged).repair(FillMode::Gray).unwrap();
    assert!(right_rows(&fixed.bytes) >= SIDE / 2);
}

#[test]
fn a_directory_without_a_depth_is_no_reason_to_panic() {
    const BITS_ENTRY: usize = 2;
    for (_, original) in files() {
        let mut damaged = with_directory_last(original);
        let count_at = number(&damaged, 4, 4) + 2 + BITS_ENTRY * 12 + 4;
        damaged[count_at..count_at + 4].fill(0);
        damaged[..HEADER].fill(0x5A);
        let _ = Decode::new(&damaged).repair(FillMode::Gray);
    }
}
