//! The pictures the files are made of: the photograph of the repository and a drawn screen with windows and text.

use imagia::{ColorType, Filter, Image};

use crate::Result;

const PHOTO: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../corpuss/photo_01.jpg");

/// Width and height of the small, the medium and the full size.
pub const SIZES: [(u32, u32); 3] = [(240, 320), (960, 1280), (3072, 4080)];

pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

impl Picture {
    fn of(image: &Image) -> Result<Self> {
        let rgb = image.to_color(ColorType::Rgb);
        Ok(Self {
            width: rgb.width(),
            height: rgb.height(),
            rgb: rgb.as_u8().ok_or("not an 8-bit picture")?.to_vec(),
        })
    }

    pub fn rgba(&self) -> Vec<u8> {
        self.rgb
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|&[r, g, b]| [r, g, b, u8::MAX])
            .collect()
    }

    pub fn gray(&self) -> Vec<u8> {
        self.rgb.as_chunks::<3>().0.iter().map(|px| px[1]).collect()
    }
}

pub fn photos() -> Result<Vec<Picture>> {
    let source = imagia::decode(&std::fs::read(PHOTO)?)?;
    SIZES
        .iter()
        .map(|&(w, h)| {
            if (w, h) == (source.width(), source.height()) {
                Picture::of(&source)
            } else {
                Picture::of(&source.resize(w, h, Filter::Lanczos3)?)
            }
        })
        .collect()
}

const BACKGROUND: [u8; 3] = [246, 247, 249];
const WINDOW: [u8; 3] = [255, 255, 255];
const TITLE: [u8; 3] = [52, 101, 164];
const INK: [u8; 3] = [33, 37, 41];
const GLYPHS: u32 = 64;
const GLYPH_WIDTH: u32 = 7;
const GLYPH_HEIGHT: u32 = 11;
const LINE_HEIGHT: u32 = 17;
const WINDOW_SIDE: u32 = 420;
const TITLE_HEIGHT: u32 = 26;
const MARGIN: u32 = 14;

/// Coverage of a made up letter: a few smooth strokes that depend only on its number.
fn glyph(number: u32, x: u32, y: u32) -> u8 {
    if x == 0 || y < 2 {
        return 0;
    }
    let seed = number.wrapping_mul(0x9E37_79B9) | 1;
    let stroke = |shift: u32, at: u32| (seed >> shift) % at;
    let vertical = x == 1 + stroke(3, GLYPH_WIDTH - 1) || x == 1 + stroke(9, GLYPH_WIDTH - 1);
    let horizontal = y == 2 + stroke(15, GLYPH_HEIGHT - 2) || y == 2 + stroke(21, GLYPH_HEIGHT - 2);
    match (vertical, horizontal) {
        (true, _) => 255,
        (false, true) => 190,
        _ if (x + y + seed % 5).is_multiple_of(7) => 70,
        _ => 0,
    }
}

fn mix(paper: [u8; 3], ink: [u8; 3], coverage: u8) -> [u8; 3] {
    std::array::from_fn(|c| {
        let cover = u32::from(coverage);
        ((u32::from(paper[c]) * (255 - cover) + u32::from(ink[c]) * cover) / 255) as u8
    })
}

fn screen_pixel(x: u32, y: u32) -> [u8; 3] {
    let (wx, wy) = (x % WINDOW_SIDE, y % WINDOW_SIDE);
    let window = y / WINDOW_SIDE * 31 + x / WINDOW_SIDE;
    if wx < MARGIN || wy < MARGIN {
        return BACKGROUND;
    }
    let (px, py) = (wx - MARGIN, wy - MARGIN);
    let (paper, ink) = if py < TITLE_HEIGHT {
        let shade = (py / 2) as u8;
        (TITLE.map(|v| v + shade), WINDOW)
    } else {
        (WINDOW, INK)
    };
    if px < MARGIN || px + MARGIN > WINDOW_SIDE - MARGIN {
        return paper;
    }
    let (line, column) = (py / LINE_HEIGHT, (px - MARGIN) / GLYPH_WIDTH);
    let text = window
        .wrapping_mul(7919)
        .wrapping_add(line.wrapping_mul(104_729))
        .wrapping_add(column.wrapping_mul(column).wrapping_mul(31))
        .wrapping_add(column * 17);
    let hash = text.wrapping_mul(0x85EB_CA6B) >> 15;
    let line_end = 20 + line.wrapping_mul(2_654_435_761) % 34;
    let in_line = py % LINE_HEIGHT;
    if column > line_end || hash % 6 == 0 || in_line >= GLYPH_HEIGHT {
        return paper;
    }
    mix(paper, ink, glyph(hash % GLYPHS, (px - MARGIN) % GLYPH_WIDTH, in_line))
}

pub fn screens() -> Vec<Picture> {
    SIZES
        .iter()
        .map(|&(width, height)| Picture {
            width,
            height,
            rgb: (0..height)
                .flat_map(|y| (0..width).flat_map(move |x| screen_pixel(x, y)))
                .collect(),
        })
        .collect()
}
