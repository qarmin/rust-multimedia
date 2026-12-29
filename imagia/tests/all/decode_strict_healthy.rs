//! `Decode::strict` accepts what healthy files of cameras, phones and old programs hold besides the picture.
#![cfg(all(feature = "jpeg", feature = "png", feature = "gif", feature = "bmp", feature = "tga"))]
#![allow(clippy::unwrap_used)]

use std::path::Path;

use imagia::{ColorType, Decode, ErrorKind, FloatImage};

fn corpus(file: &str) -> Vec<u8> {
    std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus").join(file)).unwrap()
}

fn verdict(bytes: &[u8]) -> Result<(), ErrorKind> {
    assert_eq!(
        Decode::new(bytes).strict(true).run().is_ok(),
        Decode::new(bytes).check().is_ok()
    );
    Decode::new(bytes).check().map_err(|error| error.kind())
}

fn jpeg() -> Vec<u8> {
    corpus("jpeg/src00-61x37-420-q90.jpg")
}

fn film() -> Vec<u8> {
    [&24u32.to_be_bytes()[..], b"ftypisom\0\0\0\0isommp42", &[7; 100]].concat()
}

#[test]
fn jpeg_with_more_pictures_or_a_film_behind_it_is_healthy() {
    let preview = corpus("jpeg/src00-61x37-444-q90.jpg");
    let samsung = [b"\0\0\x30\x0aImage_UTC_Data".as_slice(), &[9; 20], b"SEFT"].concat();
    let canon = [b"CANON OPTIONAL DATA\0".as_slice(), &[1; 60]].concat();
    for (name, parts) in [
        ("preview", vec![preview.clone()]),
        ("padding and two pictures", vec![vec![0; 300], preview.clone(), preview]),
        ("motion photo", vec![film()]),
        ("padding and a film", vec![vec![0; 64], film()]),
        ("Samsung", vec![samsung]),
        ("Canon", vec![canon]),
        ("line end", vec![b"\r\n".to_vec()]),
        ("erased flash", vec![vec![0xFF; 512]]),
    ] {
        assert_eq!(verdict(&[jpeg(), parts.concat()].concat()), Ok(()), "{name}");
    }
}

#[test]
fn own_ultra_hdr_file_is_healthy() {
    let hdr = FloatImage::new(16, 16, ColorType::Rgb, vec![2.0; 16 * 16 * 3]).unwrap();
    let file = imagia::encode_ultra_hdr(&hdr, 90).unwrap();
    assert_eq!(verdict(&file), Ok(()));
    assert_eq!(verdict(&file[..file.len() - 20]), Err(ErrorKind::Truncated));
}

#[test]
fn unknown_data_behind_a_picture_has_its_own_kind() {
    for file in [
        "jpeg/src00-61x37-420-q90.jpg",
        "gif/src00-61x37-gif87.gif",
        "bmp/src00-61x37-rgb24.bmp",
        "tga/src00-61x37-rgb-rle.tga",
    ] {
        let padded = [corpus(file), b"unknown".to_vec()].concat();
        assert_eq!(verdict(&padded), Err(ErrorKind::TrailingData), "{file}");
    }
}

#[test]
fn restart_marker_after_the_last_interval_is_healthy() {
    let file = corpus("jpeg/src00-61x37-420-restart-rows.jpg");
    let last = file
        .array_windows()
        .filter_map(|&[lead, marker]| (lead == 0xFF && (0xD0..=0xD7).contains(&marker)).then_some(marker))
        .next_back()
        .unwrap();
    let next = 0xD0 + (last - 0xD0 + 1) % 8;
    let data = &file[..file.len() - 2];
    let end = [0xFF, 0xD9];
    assert_eq!(verdict(&[data, &[0xFF, next], &end].concat()), Ok(()));
    let after = 0xD0 + (next - 0xD0 + 1) % 8;
    assert!(verdict(&[data, &[0xFF, next, 0xFF, after], &end].concat()).is_err());
}

#[test]
fn zero_padding_behind_png_and_gif_is_healthy() {
    for file in [
        corpus("gif/src00-61x37-gif87.gif"),
        corpus("png/src00-61x37-explicit-rgb8.png"),
    ] {
        assert_eq!(verdict(&[file, vec![0; 100]].concat()), Ok(()));
    }
}

/// Programs that store the size of the headers, or forget the palette, in the field for the size of the file.
#[test]
fn bmp_size_field_too_small_for_the_pixels_says_nothing() {
    let file = corpus("bmp/src00-61x37-gray8-palette.bmp");
    for size in [26, 54, file.len() as u32 - 1024] {
        let mut other = file.clone();
        other[2..6].copy_from_slice(&size.to_le_bytes());
        assert_eq!(verdict(&other), Ok(()), "{size}");
        assert_eq!(verdict(&other[..other.len() - 70]), Err(ErrorKind::Truncated), "{size}");
    }
}

/// A version 2 file with a developer area and an extension area whose postage stamp lies in front of it, as the files of Truevision's test suite.
#[test]
fn tga_areas_with_tables_of_their_own_are_healthy() {
    const EXTENSION: usize = 495;
    const STAMP_FIELD: usize = 486;
    let pixels_end = 18 + 4 * 4 * 3;
    let mut file = vec![0u8; pixels_end];
    file[2] = 2;
    (file[12], file[14], file[16]) = (4, 4, 24);
    let field = file.len() as u32;
    file.extend([5; 11]);
    let directory = file.len() as u32;
    file.extend([1, 0, 1, 0]);
    file.extend(field.to_le_bytes());
    file.extend(11u32.to_le_bytes());
    let stamp = file.len() as u32;
    file.extend([2, 2]);
    file.extend([3; 2 * 2 * 3]);
    let extension = file.len();
    file.resize(extension + EXTENSION, 0);
    file[extension..extension + 2].copy_from_slice(&(EXTENSION as u16).to_le_bytes());
    file[extension + STAMP_FIELD..extension + STAMP_FIELD + 4].copy_from_slice(&stamp.to_le_bytes());
    file.extend((extension as u32).to_le_bytes());
    file.extend(directory.to_le_bytes());
    file.extend(b"TRUEVISION-XFILE.\0");
    assert_eq!(verdict(&file), Ok(()));

    let mut outside = file.clone();
    outside[extension + STAMP_FIELD + 2] = 1;
    assert_eq!(verdict(&outside), Err(ErrorKind::Truncated));
    file.splice(pixels_end..pixels_end, [0; 4]);
    assert!(verdict(&file).is_err());
}

/// GIMP writes one channel of a gray picture under a header that announces three.
#[cfg(feature = "psd")]
#[test]
fn gray_psd_of_gimp_is_healthy() {
    let mut file = b"8BPS\0\x01\0\0\0\0\0\0\0\x03\0\0\0\x04\0\0\0\x05\0\x08\0\x01".to_vec();
    file.extend([0; 8]);
    let one_layer = [0, 0, 0, 2, 0, 1];
    file.extend([0, 0, 0, one_layer.len() as u8]);
    file.extend(one_layer);
    file.extend([0, 0]);
    file.extend([100; 4 * 5]);
    assert_eq!(verdict(&file), Ok(()));
    assert!(verdict(&file[..file.len() - 1]).is_err());
}
