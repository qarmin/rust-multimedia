//! `Decode::repair` of PNG files keeps their palette, depth and chunks.
#![cfg(feature = "png")]
#![allow(clippy::unwrap_used)]

use std::{fs, path::Path};

use imagia::{
    ColorType, Decode, Encode, FillMode, Format, Image, PngFilter, Verdict,
    png_raw::{RawChunk, RawOptions, RawPng, decode_rows},
};

const SAMPLES: [&str; 9] = [
    "gray1bit",
    "gray2bit",
    "gray4bit",
    "palette4bit",
    "palette-transparent",
    "palette",
    "rgb-interlaced",
    "rgba16-interlaced",
    "gray16-interlaced",
];

fn sample(name: &str) -> Vec<u8> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/png");
    fs::read(folder.join(format!("src00-64x48-{name}.png"))).unwrap()
}

fn raw(bytes: &[u8]) -> RawPng {
    decode_rows(bytes, &RawOptions::default()).unwrap()
}

fn lenient(bytes: &[u8]) -> RawPng {
    let options = RawOptions {
        ignore_checksums: true,
        ..RawOptions::default()
    };
    decode_rows(bytes, &options).unwrap()
}

fn repaired(bytes: &[u8], fill: FillMode) -> Vec<u8> {
    let fixed = Decode::new(bytes).format(Format::Png).repair(fill).unwrap();
    assert!(fixed.lossless && fixed.verdict != Verdict::Intact);
    let again = Decode::new(&fixed.bytes).repair(fill).unwrap();
    assert_eq!(again.verdict, Verdict::Intact);
    fixed.bytes
}

fn place(bytes: &[u8], name: &[u8]) -> usize {
    bytes.windows(name.len()).position(|found| found == name).unwrap()
}

#[test]
fn a_cut_file_keeps_its_colour_model_and_its_rows() {
    for name in SAMPLES {
        let whole = sample(name);
        let start = place(&whole, b"IDAT") + 40;
        for end in (start..whole.len() - 20).step_by(97) {
            let cut = &whole[..end];
            let before = lenient(cut);
            if before.readable_rows() == 0 {
                continue;
            }
            let after = raw(&repaired(cut, FillMode::Gray));
            assert_eq!(
                (after.bit_depth, after.color),
                (before.bit_depth, before.color),
                "{name} {end}"
            );
            assert_eq!((after.width, after.height), (64, 48));
            assert_eq!(after.chunks, before.chunks);
            assert!(!after.interlaced);
            let known = before.readable_rows() as usize * before.row_bytes();
            assert_eq!(
                after.rows[..known],
                before.completed(FillMode::Zeros).rows[..known],
                "{name} {end}"
            );
        }
    }
}

#[test]
fn the_picture_is_that_of_the_partial_decoder() {
    for name in SAMPLES.into_iter().filter(|name| !name.starts_with("palette")) {
        let whole = sample(name);
        let start = place(&whole, b"IDAT") + 40;
        for end in (start..whole.len() - 20).step_by(131) {
            let cut = &whole[..end];
            let mut report = Decode::new(cut).format(Format::Png).run_report();
            report.fill_unrecovered(FillMode::PreviousRow);
            let Some(old) = report.image else { continue };
            let new = Decode::new(&repaired(cut, FillMode::PreviousRow)).run().unwrap();
            assert_eq!((new.as_u8(), new.as_u16()), (old.as_u8(), old.as_u16()), "{name} {end}");
        }
    }
}

#[test]
fn a_wrong_length_or_name_of_a_chunk_costs_nothing() {
    let mut source = raw(&sample("palette"));
    source.chunks.push(RawChunk {
        kind: *b"tEXt",
        data: b"Title\0a picture".to_vec(),
    });
    let whole = source.encode(source.height).unwrap();
    for (name, at) in [
        ("length of a text", place(&whole, b"tEXt") - 1),
        ("checksum of the palette", place(&whole, b"tEXt") - 5),
        ("letter of the end", place(&whole, b"IEND") + 1),
    ] {
        let mut damaged = whole.clone();
        damaged[at] ^= 1;
        let fixed = raw(&repaired(&damaged, FillMode::Gray));
        assert_eq!(fixed.rows, source.rows, "{name}");
        assert_eq!(fixed.chunks, source.chunks, "{name}");
    }
}

#[test]
fn chunks_that_do_not_fit_their_kind_are_left_out() {
    let mut source = raw(&sample("palette"));
    let good = source.chunks.clone();
    let bad: [(&[u8; 4], &[u8]); 7] = [
        (b"gAMA", &[0, 1]),
        (b"PLTE", &[1, 2, 3]),
        (b"tIME", &[7; 6]),
        (b"tEXt", b"no keyword"),
        (b"iCCP", b"name\0\0no zlib"),
        (b"sBIT", &[9, 9, 9]),
        (b"ABCD", &[1]),
    ];
    source.chunks.extend(bad.map(|(kind, data)| RawChunk {
        kind: *kind,
        data: data.to_vec(),
    }));
    assert_eq!(raw(&source.encode(source.height).unwrap()).chunks, good);
}

#[test]
fn chunks_behind_the_picture_stay_there() {
    let mut source = raw(&sample("palette"));
    source.chunks_behind = vec![RawChunk {
        kind: *b"tIME",
        data: vec![7, 0xEA, 12, 30, 15, 0, 0],
    }];
    let whole = source.encode(source.height).unwrap();
    assert_eq!(raw(&whole).chunks_behind, source.chunks_behind);
    let mut damaged = whole;
    let end = damaged.len();
    damaged[end - 1] ^= 1;
    assert_eq!(
        raw(&repaired(&damaged, FillMode::Gray)).chunks_behind,
        source.chunks_behind
    );
}

/// A picture whose deflate stream has several blocks of 32 KiB and more.
fn drawing(filter: PngFilter) -> (Image, Vec<u8>) {
    const SIDE: u32 = 360;
    let mut state = 1_u32;
    let samples = (0..SIDE * SIDE * 3)
        .map(|at| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let (x, y) = (at / 3 % SIDE, at / 3 / SIDE);
            (40 + (x + y) / 5 + at % 3 * 9 + (state >> 26)) as u8
        })
        .collect();
    let image = Image::from_u8(SIDE, SIDE, ColorType::Rgb, samples).unwrap();
    let encoder = Encode::PngWith { level: 6, filter };
    let file = image.encode(encoder).unwrap();
    (image, file)
}

/// How far the samples of every row are from those of the picture, in the mean.
fn distances(file: &[u8], image: &Image) -> Vec<f64> {
    let found = Decode::new(file).strict(true).run().unwrap();
    assert_eq!((found.width(), found.height()), (image.width(), image.height()));
    let stride = image.width() as usize * 3;
    let rows = found
        .as_u8()
        .unwrap()
        .chunks(stride)
        .zip(image.as_u8().unwrap().chunks(stride));
    rows.map(|(a, b)| {
        let sum: u32 = a.iter().zip(b).map(|(a, b)| u32::from(a.abs_diff(*b))).sum();
        f64::from(sum) / stride as f64
    })
    .collect()
}

#[test]
fn wrong_bits_are_put_right_by_the_checksum_of_their_chunk() {
    let whole = sample("palette");
    let data = place(&whole, b"IDAT");
    for places in [vec![data + 30], vec![data + 9, data + 200], vec![data + 2], vec![18]] {
        let mut damaged = whole.clone();
        for &at in &places {
            damaged[at] ^= 4;
        }
        let fixed = Decode::new(&damaged).repair(FillMode::Gray).unwrap();
        assert_eq!(fixed.verdict, Verdict::Tolerated, "{places:?}");
        assert_eq!(raw(&fixed.bytes).rows, raw(&whole).rows, "{places:?}");
    }
}

#[test]
fn rows_behind_a_hole_come_back() {
    let (image, whole) = drawing(PngFilter::Sub);
    let hole = whole.len() / 3..whole.len() / 3 + 5000;
    let mut damaged = whole.clone();
    damaged.drain(hole.clone());
    let fixed = repaired(&damaged, FillMode::Gray);
    let distances_of_hole = distances(&fixed, &image);
    let exact = distances_of_hole.iter().filter(|distance| **distance == 0.0).count();
    assert!(exact > 290, "{exact}");
    assert!(*distances_of_hole.last().unwrap() == 0.0);

    // noise of the same length instead
    let mut damaged = whole;
    for (at, byte) in damaged[hole].iter_mut().enumerate() {
        *byte = (at * at / 7 + at * 31) as u8;
    }
    let distances = distances(&repaired(&damaged, FillMode::Gray), &image);
    let exact = distances.iter().filter(|distance| **distance == 0.0).count();
    assert!(exact > 290, "{exact}");
}

#[test]
fn rows_that_build_on_a_missing_one_are_shown() {
    for filter in [PngFilter::Up, PngFilter::Paeth, PngFilter::Average] {
        let (image, mut damaged) = drawing(filter);
        let third = damaged.len() / 3;
        damaged.drain(third..third + 5000);
        let fixed = repaired(&damaged, FillMode::Gray);
        let furthest = distances(&fixed, &image).into_iter().fold(0.0, f64::max);
        assert!(furthest < 70.0, "{filter:?} {furthest}");
        let rows = raw(&fixed).rows;
        let empty = rows
            .chunks(360 * 3)
            .filter(|row| row.iter().all(|&sample| sample == 128));
        assert!(empty.count() < 40, "{filter:?}");
    }
}

#[test]
fn two_holes_leave_the_ends_in_their_place() {
    let (image, mut damaged) = drawing(PngFilter::Sub);
    let fifth = damaged.len() / 5;
    damaged.drain(3 * fifth..3 * fifth + 3000);
    damaged.drain(fifth..fifth + 3000);
    let distances = distances(&repaired(&damaged, FillMode::Gray), &image);
    assert!(distances[..60].iter().all(|distance| *distance == 0.0));
    let exact = distances[300..].iter().filter(|distance| **distance == 0.0).count();
    assert!(exact > 50, "{exact}");
}
