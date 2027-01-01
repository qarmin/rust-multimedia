//! `Decode::repair` of TIFF files whose directory is lost: the strips tell their compression, the samples the length of a row and the form of a pixel.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use imagia::{ColorType, Decode, Description, Encode, FillMode, Image, Pixels, Repaired, TiffCompression, Verdict};

const WIDTH: usize = 501;
const HEIGHT: usize = 430;
const START: usize = 8;
const COMPRESSIONS: [TiffCompression; 4] = [
    TiffCompression::None,
    TiffCompression::Lzw,
    TiffCompression::Deflate,
    TiffCompression::PackBits,
];

fn next_random(state: &mut u32) -> u32 {
    *state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
    *state >> 16
}

/// Slopes of colour with texture and a disc, with one sample of every pixel as opacity when there are four.
fn samples(channels: usize) -> Vec<u16> {
    let mut state = 7;
    let mut data = Vec::with_capacity(WIDTH * HEIGHT * channels);
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let noise = next_random(&mut state) as usize % 1500;
            let disc = usize::from((x as i32 - 290).pow(2) + (y as i32 - 190).pow(2) < 9000) * 15_000;
            let all = [5000 + x * 60 + disc, 23_000 + y * 60, 44_000 - x * 70 + disc / 2];
            data.extend(all[..channels.min(3)].iter().map(|value| (value + noise) as u16));
            if channels == 4 {
                data.push(u16::MAX);
            }
        }
    }
    data
}

fn pictures() -> Vec<Image> {
    let size = (WIDTH as u32, HEIGHT as u32);
    let narrow = [(1, ColorType::Gray), (3, ColorType::Rgb), (4, ColorType::Rgba)].map(|(channels, color)| {
        let data = samples(channels).iter().map(|value| (value >> 8) as u8).collect();
        Image::from_u8(size.0, size.1, color, data).unwrap()
    });
    let wide = [(1, ColorType::Gray), (3, ColorType::Rgb)]
        .map(|(channels, color)| Image::from_u16(size.0, size.1, 16, color, samples(channels)).unwrap());
    narrow.into_iter().chain(wide).collect()
}

fn number(file: &[u8], at: usize, size: usize) -> usize {
    file[at..at + size]
        .iter()
        .rev()
        .fold(0, |sum, &byte| sum << 8 | usize::from(byte))
}

fn values(file: &[u8], wanted: usize) -> Vec<usize> {
    let directory = number(file, 4, 4);
    let entry = (0..number(file, directory, 2))
        .map(|n| directory + 2 + n * 12)
        .find(|&entry| number(file, entry, 2) == wanted)
        .unwrap();
    let size = if number(file, entry + 2, 2) == 3 { 2 } else { 4 };
    let count = number(file, entry + 4, 4);
    let from = if count * size > 4 {
        number(file, entry + 8, 4)
    } else {
        entry + 8
    };
    (0..count).map(|n| number(file, from + n * size, size)).collect()
}

/// The header and the strips as libtiff writes them, without the directory that would follow, and where the strips begin.
fn without_directory(image: &Image, compression: TiffCompression) -> (Vec<u8>, Vec<usize>) {
    let file = image.encode(Encode::TiffWith { compression }).unwrap();
    let mut strips = Vec::new();
    let mut starts = Vec::new();
    for (at, len) in values(&file, 273).into_iter().zip(values(&file, 279)) {
        starts.push(START + strips.len());
        strips.extend_from_slice(&file[at..at + len]);
    }
    let mut out = b"II*\0".to_vec();
    out.extend(((START + strips.len()) as u32).to_le_bytes());
    out.extend(strips);
    (out, starts)
}

fn repaired(damaged: &[u8], name: &str) -> Repaired {
    let fixed = Decode::new(damaged).repair(FillMode::Gray).expect(name);
    assert_eq!(
        (fixed.verdict, fixed.description),
        (Verdict::Partial, Description::Guessed)
    );
    fixed
}

fn right_rows(fixed: &Repaired, original: &Image) -> usize {
    fn count<T: PartialEq>(a: &[T], b: &[T], len: usize) -> usize {
        a.chunks_exact(len)
            .zip(b.chunks_exact(len))
            .filter(|(a, b)| a == b)
            .count()
    }
    let found = Decode::new(&fixed.bytes).strict(true).run().unwrap();
    assert_eq!(
        (found.width(), found.color(), found.bits()),
        (original.width(), original.color(), original.bits())
    );
    let len = WIDTH * original.channels();
    match (found.pixels(), original.pixels()) {
        (Pixels::U8(a), Pixels::U8(b)) => count(a, b, len),
        (Pixels::U16(a), Pixels::U16(b)) => count(a, b, len),
        _ => 0,
    }
}

#[test]
fn a_cut_file_keeps_all_rows_in_front_of_the_cut() {
    for original in pictures() {
        for compression in COMPRESSIONS {
            let (file, _) = without_directory(&original, compression);
            for (share, least) in [(100, HEIGHT), (60, HEIGHT / 2)] {
                let form = (original.color(), original.bits(), compression, share);
                let fixed = repaired(&file[..file.len() * share / 100], &format!("{form:?}"));
                let rows = right_rows(&fixed, &original);
                assert!(rows >= least, "{form:?}: {rows} rows");
            }
        }
    }
}

#[test]
fn strips_behind_a_damaged_one_stay() {
    let original = &pictures()[1];
    for compression in [TiffCompression::Lzw, TiffCompression::Deflate] {
        let (mut file, starts) = without_directory(original, compression);
        let mut state = 3;
        for byte in &mut file[starts[3] + 2000..starts[3] + 4000] {
            *byte = next_random(&mut state) as u8;
        }
        let rows = right_rows(&repaired(&file, &format!("{compression:?}")), original);
        assert!(
            rows >= HEIGHT - 2 * HEIGHT / starts.len(),
            "{compression:?}: {rows} rows"
        );
    }
}

#[test]
fn what_has_no_rows_is_no_picture() {
    let mut state = 11;
    let noise: Vec<u8> = (0..300_000).map(|_| next_random(&mut state) as u8).collect();
    for strips in [&noise[..], &noise[..40], &vec![0; 100_000], &vec![0x80; 100_000], &[]] {
        let mut file = b"II*\0\0\0\0\x70".to_vec();
        file.extend_from_slice(strips);
        assert!(
            Decode::new(&file).repair(FillMode::Gray).is_err(),
            "{} bytes",
            strips.len()
        );
    }
}
