//! Colour specifications of JP2 files other than sRGB, and a component mapping that some programs write wrong.
#![cfg(feature = "jpeg2000")]
#![allow(clippy::unwrap_used)]

use imagia::{ColorType, Encode, Image, Jpeg2000Request, decode, decode_jpeg2000_components};

const SIDE: u32 = 4;
const CIELAB: u32 = 14;
const SRGB: u32 = 16;
const ES_YCC: u32 = 24;
const D65: u32 = 0x0044_3635;

fn jp2_box(kind: [u8; 4], body: &[u8]) -> Vec<u8> {
    [&(body.len() as u32 + 8).to_be_bytes()[..], &kind, body].concat()
}

/// A JP2 file with one colour, given as the codes of its channels.
fn file(codes: &[u8], colourspace: u32, parameters: &[u32], more: &[Vec<u8>]) -> Vec<u8> {
    let color = if codes.len() == 1 {
        ColorType::Gray
    } else {
        ColorType::Rgb
    };
    let image = Image::from_u8(SIDE, SIDE, color, codes.repeat((SIDE * SIDE) as usize)).unwrap();
    let encoded = image
        .encode(Encode::Jpeg2000 {
            resolutions: 1,
            codeblock: 64,
        })
        .unwrap();
    let start = encoded.windows(4).position(|w| w == [0xFF, 0x4F, 0xFF, 0x51]).unwrap();
    let size = SIDE.to_be_bytes();
    let ihdr = [&size[..], &size, &[0, codes.len() as u8, 7, 7, 0, 0]].concat();
    let mut colr = vec![1, 0, 0];
    colr.extend(colourspace.to_be_bytes());
    colr.extend(parameters.iter().flat_map(|v| v.to_be_bytes()));
    let header = [jp2_box(*b"ihdr", &ihdr), jp2_box(*b"colr", &colr), more.concat()].concat();
    [
        jp2_box(*b"jP  ", &[0x0D, 0x0A, 0x87, 0x0A]),
        jp2_box(*b"ftyp", b"jp2 \0\0\0\0jp2 "),
        jp2_box(*b"jp2h", &header),
        jp2_box(*b"jp2c", &encoded[start..]),
    ]
    .concat()
}

#[track_caller]
fn check_colour(file: &[u8], expected: [u8; 3]) {
    let image = decode(file).unwrap();
    assert_eq!(image.color(), ColorType::Rgb);
    let components = decode_jpeg2000_components(file, Jpeg2000Request::default()).unwrap();
    for (channel, &wanted) in expected.iter().enumerate() {
        let got = image.samples_u16()[channel];
        assert_eq!(got, components.planes[channel][0]);
        assert!(
            got.abs_diff(u16::from(wanted)) <= 2,
            "channel {channel}: {got}, not {wanted}"
        );
    }
}

#[test]
fn cielab_becomes_srgb() {
    let red = [255, 0, 0];
    check_colour(&file(&[138, 249, 185], CIELAB, &[], &[]), red);
    check_colour(&file(&[255, 128, 96], CIELAB, &[], &[]), [255, 255, 255]);
    let centred = [100, 0, 255, 128, 255, 128, D65];
    check_colour(&file(&[136, 208, 195], CIELAB, &centred, &[]), red);
}

#[test]
fn ycc_of_e_srgb_becomes_rgb() {
    check_colour(&file(&[76, 85, 255], ES_YCC, &[], &[]), [254, 0, 0]);
}

#[test]
fn mapping_that_names_only_the_first_palette_column_is_corrected() {
    let palette = jp2_box(*b"pclr", &[0, 2, 3, 7, 7, 7, 1, 2, 3, 200, 100, 50]);
    let mapping = |entries: [[u8; 4]; 3]| jp2_box(*b"cmap", entries.as_flattened());
    let right = mapping([[0, 0, 1, 0], [0, 0, 1, 1], [0, 0, 1, 2]]);
    let wrong = mapping([[0, 0, 1, 0], [0; 4], [0; 4]]);
    for map in [right, wrong] {
        check_colour(&file(&[1], SRGB, &[], &[palette.clone(), map]), [200, 100, 50]);
    }
}
