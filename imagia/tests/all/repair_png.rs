//! `Decode::repair` of PNG files keeps their palette, depth and chunks.
#![cfg(feature = "png")]
#![allow(clippy::unwrap_used)]

use std::{fs, path::Path};

use imagia::{
    Decode, FillMode, Format, Verdict,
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
