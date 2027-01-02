//! `Decode::repair` of bitmaps without their headers: the length of a row and the form of a pixel are found in the samples.
#![cfg(feature = "bmp")]
#![allow(clippy::unwrap_used)]

use imagia::{ColorType, Decode, Description, Encode, Error, FillMode, Format, Image, Repaired, Verdict};

const WIDTH: usize = 318;
const HEIGHT: usize = 200;
const HEADERS: usize = 54;
const GRAY_TABLE: usize = 1024;

/// Slopes of colour with texture, a disc and a bright border.
fn picture(color: ColorType) -> Image {
    let mut state = 7_u32;
    let mut data = Vec::with_capacity(WIDTH * HEIGHT * 3);
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            let noise = (state >> 16) as usize % 6;
            let disc = usize::from((x as i32 - 190).pow(2) + (y as i32 - 90).pow(2) < 2500) * 60;
            for value in [20 + x / 4 + disc, 90 + y / 3, 170 - x / 3 + disc / 2] {
                data.push((value + noise) as u8);
            }
        }
    }
    Image::from_u8(WIDTH as u32, HEIGHT as u32, ColorType::Rgb, data)
        .unwrap()
        .to_color(color)
}

fn repaired(damaged: &[u8]) -> Repaired {
    assert!(matches!(
        Decode::new(damaged).repair(FillMode::Gray),
        Err(Error::UnknownFormat)
    ));
    let fixed = Decode::new(damaged).format(Format::Bmp).repair(FillMode::Gray).unwrap();
    assert_eq!(fixed.verdict, Verdict::Partial);
    Decode::new(&fixed.bytes).strict(true).run().unwrap();
    fixed
}

fn noise(damaged: &mut [u8]) {
    let mut state = 99_u32;
    for byte in damaged {
        state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
        *byte = (state >> 16) as u8;
    }
}

#[test]
fn a_bitmap_with_destroyed_headers_comes_back_whole() {
    for (color, headers) in [
        (ColorType::Gray, 32),
        (ColorType::Gray, HEADERS + GRAY_TABLE),
        (ColorType::Rgb, 32),
        (ColorType::Rgb, HEADERS),
    ] {
        let original = picture(color);
        let mut damaged = original.encode(Encode::Bmp).unwrap();
        noise(&mut damaged[..headers]);
        let fixed = repaired(&damaged);
        assert_eq!(fixed.description, Description::Guessed);
        assert_eq!(Decode::new(&fixed.bytes).run().unwrap(), original);
    }
}

#[test]
fn a_bitmap_without_its_first_bytes_keeps_all_other_rows() {
    const CUT: usize = 20_001;
    for color in [ColorType::Gray, ColorType::Rgb, ColorType::Rgba] {
        let original = picture(color);
        let file = original.encode(Encode::Bmp).unwrap();
        let fixed = repaired(&file[CUT..]);
        assert_eq!(fixed.description, Description::Guessed);
        let found = Decode::new(&fixed.bytes).run().unwrap();
        let row_len = WIDTH * original.channels();
        let rows = (file.len() - CUT) / row_len.next_multiple_of(4);
        assert_eq!((found.width() as usize, found.height() as usize), (WIDTH, rows));
        assert_eq!(found.color(), color);
        assert_eq!(found.as_u8().unwrap(), &original.as_u8().unwrap()[..rows * row_len]);
    }
}

#[test]
fn the_second_header_is_enough_when_it_is_left() {
    let original = picture(ColorType::Rgb);
    let mut damaged = original.encode(Encode::Bmp).unwrap();
    damaged[..14].fill(0);
    for file in [&damaged[..], &damaged[9..]] {
        let fixed = repaired(file);
        assert_eq!(fixed.description, Description::Stored);
        assert_eq!(Decode::new(&fixed.bytes).run().unwrap(), original);
    }
}

#[test]
fn bytes_without_rows_are_no_bitmap() {
    let mut random = vec![0; 100_000];
    noise(&mut random);
    let slope: Vec<u8> = (0..100_000_usize).map(|at| (at / 400) as u8).collect();
    for bytes in [&random[..], &random[..30], &slope, &vec![0; 70_000], &[]] {
        let result = Decode::new(bytes).format(Format::Bmp).repair(FillMode::Gray);
        assert!(result.is_err(), "{} bytes", bytes.len());
    }
}
