//! Lossy WebP files with wrong bits, which no decoder notices: everything behind one is noise.
#![allow(clippy::unwrap_used)]

use imagia::{ColorType, Decode, Encode, FillMode, Frame, Image, Repaired, Verdict};

const SIDE: usize = 512;
/// Where the picture starts in a file without other chunks.
const DATA_START: usize = 20;

/// Ground of different roughness, so that the data of its parts differs as in a photograph.
fn picture() -> Image {
    let mut state = 1_u32;
    let pixels = (0..SIDE * SIDE).flat_map(|i| {
        let (x, y) = (i % SIDE, i / SIDE);
        state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
        let roughness = ((x / 64 * 5 + y / 64 * 3) % 8) as u32 * 10;
        let noise = (state >> 16) % (roughness + 1);
        let shade = (x * y / 2048) as u32 + noise;
        [shade as u8, (shade / 2 + 60) as u8, (200 - shade / 2) as u8]
    });
    Image::from_u8(SIDE as u32, SIDE as u32, ColorType::Rgb, pixels.collect()).unwrap()
}

fn file() -> Vec<u8> {
    picture().encode(Encode::WebpLossy { quality: 75 }).unwrap()
}

fn repaired(file: &[u8]) -> Repaired {
    Decode::new(file).repair(FillMode::Gray).unwrap()
}

/// The rows from the top that are the same in both.
fn equal_rows(a: &Image, b: &Image) -> usize {
    let rows = |image: &Image| image.as_u8().unwrap().to_vec();
    let (a, b) = (rows(a), rows(b));
    let len = SIDE * 3;
    (a.chunks(len).zip(b.chunks(len))).take_while(|(a, b)| a == b).count()
}

#[test]
fn rows_of_noise_are_not_counted_as_read() {
    let file = file();
    let whole = Decode::new(&file).run().unwrap();
    for eighth in 3..8 {
        let mut damaged = file.clone();
        let at = file.len() * eighth / 8;
        damaged[at..at + 64].iter_mut().for_each(|byte| *byte ^= 0x5A);
        let report = Decode::new(&damaged).run_report();
        assert_eq!(report.verdict, Verdict::Partial, "{eighth}");
        let rows = report.extent.unwrap().valid_rows;
        let right = equal_rows(&whole, &report.image.unwrap());
        assert!(rows.abs_diff(right) <= 32, "{eighth}: {rows} rows, {right} are right");
        let file = repaired(&damaged);
        assert_eq!(file.verdict, Verdict::Partial);
        assert!(equal_rows(&whole, &Decode::new(&file.bytes).run().unwrap()) + 32 > right);
    }
}

#[test]
fn filler_is_no_picture() {
    let file = file();
    let whole = Decode::new(&file).run().unwrap();
    for (from, to, pattern) in [
        (file.len() / 2, file.len() / 2 + 2000, &[0x55][..]),
        (file.len() / 3, file.len() / 2, &[0xDE, 0xAD, 0xBE, 0xEF]),
        (file.len() * 3 / 4, file.len(), &[0]),
    ] {
        let mut damaged = file.clone();
        for (byte, filler) in damaged[from..to].iter_mut().zip(pattern.iter().cycle()) {
            *byte = *filler;
        }
        let repaired = repaired(&damaged);
        assert_eq!(repaired.verdict, Verdict::Partial, "{pattern:?}");
        let rows = repaired.extent.unwrap().valid_rows;
        let right = equal_rows(&whole, &Decode::new(&repaired.bytes).run().unwrap());
        assert!(rows <= right, "{pattern:?}: {rows} rows, {right} are right");
        assert!(right + 48 > SIDE * from / file.len(), "{pattern:?}: {right} rows");
    }
}

#[test]
fn wrong_bits_are_put_right() {
    let file = file();
    let whole = Decode::new(&file).run().unwrap();
    for bits in [1, 3] {
        for first in [DATA_START + 400, file.len() * 2 / 9] {
            let mut damaged = file.clone();
            for index in 0..bits {
                damaged[first + index * file.len() / 8] ^= 0x10;
            }
            Decode::new(&damaged).strict(true).run().unwrap_err();
            let repaired = repaired(&damaged);
            assert_eq!(repaired.verdict, Verdict::Tolerated, "{bits} from {first}");
            assert!(
                Decode::new(&repaired.bytes).run().unwrap() == whole,
                "{bits} from {first}"
            );
        }
    }
}

/// Other bits of this place give a picture as likely.
#[test]
fn a_guessed_bit_is_no_whole_picture() {
    let mut damaged = file();
    let at = damaged.len() / 15;
    damaged[at] ^= 0x10;
    assert_eq!(repaired(&damaged).verdict, Verdict::Partial);
}

#[test]
fn a_wrong_bit_in_a_frame_is_put_right() {
    let frames: Vec<Frame> = (0..3)
        .map(|n| Frame {
            image: picture().crop(n * 8, 0, 256, 256).unwrap(),
            delay_ms: 100,
        })
        .collect();
    let file = imagia::encode_frames(&frames, Encode::WebpLossy { quality: 75 }, 0).unwrap();
    let mut damaged = file.clone();
    damaged[file.len() / 2] ^= 0x10;
    let repaired = repaired(&damaged);
    assert_eq!(repaired.verdict, Verdict::Tolerated);
    assert!(Decode::new(&repaired.bytes).frames().unwrap() == Decode::new(&file).frames().unwrap());
}
