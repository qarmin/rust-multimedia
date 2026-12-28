//! Pictures that are hard for an encoder in different ways, made from their size and number alone.

use crate::encoders::common::{BT601, Frame};

pub type Scene = fn(u32, u32, usize) -> Frame;

pub const SCENES: [(&str, Scene); 6] = [
    ("moving", moving),
    ("noise and flat", noise_and_flat),
    ("checkerboard", checkerboard),
    ("cuts", cuts),
    ("parts", parts),
    ("slope", slope),
];

const PICTURES_IN_A_SCENE: usize = 3;

fn from_planes(width: u32, height: u32, sample: impl Fn(usize, usize, usize) -> u8) -> Frame {
    let (chroma_width, chroma_height) = Frame::chroma_size(width, height);
    let plane = |index: usize, width: usize, height: usize| {
        (0..width * height)
            .map(|at| sample(index, at % width, at / width))
            .collect::<Vec<u8>>()
    };
    Frame {
        width,
        height,
        planes: [
            plane(0, width as usize, height as usize),
            plane(1, chroma_width, chroma_height),
            plane(2, chroma_width, chroma_height),
        ],
        full_range: false,
        color_codes: BT601,
        alpha: None,
    }
}

fn hash(value: usize) -> u8 {
    let mixed = (value as u32).wrapping_add(0x9E37_79B9).wrapping_mul(0x85EB_CA6B);
    let mixed = (mixed ^ (mixed >> 13)).wrapping_mul(0xC2B2_AE35);
    (mixed >> 24) as u8
}

/// A textured background with rectangles that move over it.
pub fn moving(width: u32, height: u32, index: usize) -> Frame {
    from_planes(width, height, |plane, x, y| {
        let is_object = (x + index * 3) % 29 < 11 && (y + index) % 19 < 9;
        let texture = ((x * 31 + y * 17 + index * 5) % 13) as u8;
        let base = if is_object {
            200
        } else {
            40 + ((x * 2 + y) % 256) as u8 / 3
        };
        (base + texture).wrapping_add(plane as u8 * 60)
    })
}

/// The largest levels in every place, and between them pictures without any detail.
pub fn noise_and_flat(width: u32, height: u32, index: usize) -> Frame {
    from_planes(width, height, |plane, x, y| match index % 4 {
        0 | 1 => hash((index << 24) + (plane << 22) + (y << 11) + x),
        2 => 0,
        _ => 255,
    })
}

/// The extremes of the range next to each other, inverted from picture to picture.
pub fn checkerboard(width: u32, height: u32, index: usize) -> Frame {
    let side = 1 << (index % 4);
    from_planes(width, height, |_, x, y| {
        if (x / side + y / side + index).is_multiple_of(2) {
            0
        } else {
            255
        }
    })
}

/// Another picture every few frames.
pub fn cuts(width: u32, height: u32, index: usize) -> Frame {
    let scene = index / PICTURES_IN_A_SCENE;
    from_planes(width, height, |plane, x, y| {
        let grain = hash((scene << 20) + (plane << 18) + ((y / 5) << 9) + (x + index % PICTURES_IN_A_SCENE) / 7);
        grain / 2 + (scene * 50 % 128) as u8
    })
}

/// Textures that move in different directions in different parts, so that partitions of every kind pay off.
pub fn parts(width: u32, height: u32, index: usize) -> Frame {
    from_planes(width, height, |plane, x, y| {
        let (dx, dy) = match (
            x * 2 >= width as usize >> plane.min(1),
            y * 2 >= height as usize >> plane.min(1),
        ) {
            (false, false) => (index * 2, 0),
            (true, false) => (0, index),
            (false, true) => (index, index),
            (true, true) => (0, 0),
        };
        let (x, y) = ((x + 400 - dx) % 61, (y + 400 - dy) % 47);
        ((x * 37 + y * 101 + (x * y) % 29 * 11) % 251) as u8
    })
}

/// Smooth slopes that get brighter, down to steps of one between samples.
pub fn slope(width: u32, height: u32, index: usize) -> Frame {
    from_planes(width, height, |plane, x, y| match plane {
        0 => ((30 + x * 2 + y * 3 + index * 4) % 220) as u8,
        1 => (60 + y + index) as u8,
        _ => (200 - (x / 2) % 190) as u8,
    })
}
