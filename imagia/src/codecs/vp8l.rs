//! WebP lossless (VP8L, RFC 9649): prefix codes with meta prefix images, the colour cache, LZ77 backward references
//! and the four transforms. Returns RGBA; `webp.rs` uses it for simple lossless files and VP8X files with a VP8L chunk.

mod codes;
mod pixels;
mod transforms;
#[cfg(target_arch = "x86_64")]
mod transforms_avx2;

use codes::Bits;
use pixels::{PixelReader, read_small_image};
use transforms::{OPAQUE, Transform, Transforms, add_pixels, store_rgb, store_rgba};

use crate::{Error, Limits, Result, prelude::*};

const CODEC: &str = "webp";
/// Rows that are read before their transforms are undone, so that they are still in the cache.
const ROWS_AT_ONCE: usize = 16;

fn corrupt(m: &str) -> Error {
    Error::corrupt(CODEC, format!("VP8L: {m}"))
}

/// The transforms and the width of the rows that are left after them.
fn read_transforms(bits: &mut Bits, width: usize, height: usize, limits: &Limits) -> Result<(Transforms, usize)> {
    let mut transforms = Vec::new();
    let mut coded_width = width;
    let mut seen = [false; 4];
    while bits.read(1) == 1 {
        let kind = bits.read(2);
        if core::mem::replace(&mut seen[kind as usize], true) {
            return Err(corrupt("transform used twice"));
        }
        let before = coded_width;
        let transform = match kind {
            0 | 1 => {
                let size_bits = bits.read(3) + 2;
                let (columns, rows) = (coded_width.div_ceil(1 << size_bits), height.div_ceil(1 << size_bits));
                let tiles = read_small_image(bits, columns, rows, limits)?;
                if kind == 0 {
                    Transform::Predictor { bits: size_bits, tiles }
                } else {
                    Transform::CrossColor { bits: size_bits, tiles }
                }
            }
            2 => Transform::SubtractGreen,
            _ => {
                let size = bits.read(8) as usize + 1;
                let differences = read_small_image(bits, size, 1, limits)?;
                // indices behind the palette are transparent black
                let mut table = Box::new([0; 256]);
                let mut color = 0;
                for (entry, difference) in table.iter_mut().zip(differences) {
                    color = add_pixels(color, difference);
                    *entry = color;
                }
                let pack_bits = match size {
                    0..=2 => 3,
                    3..=4 => 2,
                    5..=16 => 1,
                    _ => 0,
                };
                coded_width = coded_width.div_ceil(1 << pack_bits);
                Transform::ColorIndexing { table, bits: pack_bits }
            }
        };
        transforms.push((transform, before));
        bits.check()?;
    }
    Ok((Transforms::new(transforms), coded_width))
}

/// Gives the rows from top to bottom as ARGB to `store`.
fn decode_body(
    bits: &mut Bits,
    width: usize,
    height: usize,
    partial: bool,
    limits: &Limits,
    mut store: impl FnMut(&[u32]),
) -> Result<()> {
    let (mut transforms, coded_width) = read_transforms(bits, width, height, limits)?;
    let mut reader = PixelReader::new(bits, coded_width, height, true, limits)?;
    let mut is_readable = true;
    for start in (0..height).step_by(ROWS_AT_ONCE) {
        let end = (start + ROWS_AT_ONCE).min(height);
        if is_readable && let Err(error) = reader.read_until(bits, end * coded_width, partial) {
            let Some(rows) = reader.rows_before_error().filter(|_| partial) else {
                return Err(error);
            };
            crate::report::record_rows(rows, height);
            is_readable = false;
        }
        for row in reader.pixels[start * coded_width..end * coded_width].chunks_exact(coded_width) {
            store(transforms.undo(row));
        }
    }
    Ok(())
}

pub(crate) struct Decoded {
    pub width: u32,
    pub height: u32,
    pub has_alpha: bool,
    pub rgba: Vec<u8>,
    pub packed_rgb: bool,
    pub unused_bytes: usize,
}

/// With `partial`, damaged or truncated pixel data keeps the pixels decoded so far and zeroes the rest.
pub(crate) fn decode(chunk: &[u8], limits: &Limits, partial: bool, rgb_ok: bool) -> Result<Decoded> {
    if chunk.first() != Some(&0x2F) {
        return Err(corrupt("bad signature").with_kind(crate::ErrorKind::BadHeader));
    }
    let mut bits = Bits::new(&chunk[1..]);
    let width = bits.read(14) as usize + 1;
    let height = bits.read(14) as usize + 1;
    let has_alpha = bits.read(1) == 1;
    if bits.read(3) != 0 {
        return Err(Error::unsupported(CODEC, "VP8L version"));
    }
    limits.check(width as u32, height as u32, 4, 1)?;
    let packed_rgb = rgb_ok && !has_alpha;
    let mut rgba = vec![0u8; width * height * if packed_rgb { 3 } else { 4 }];
    if packed_rgb {
        let mut rows = rgba.as_chunks_mut().0.chunks_exact_mut(width);
        decode_body(&mut bits, width, height, partial, limits, |row| {
            if let Some(out) = rows.next() {
                store_rgb(out, row);
            }
        })?;
    } else {
        let mask = if has_alpha { 0 } else { OPAQUE };
        let mut rows = rgba.as_chunks_mut().0.chunks_exact_mut(width);
        decode_body(&mut bits, width, height, partial, limits, |row| {
            if let Some(out) = rows.next() {
                store_rgba(out, row, mask);
            }
        })?;
    }
    Ok(Decoded {
        width: width as u32,
        height: height as u32,
        has_alpha,
        rgba,
        packed_rgb,
        unused_bytes: bits.unused_bytes(),
    })
}

/// The green channel of a headerless VP8L stream (the compressed form of the WebP `ALPH` chunk) and the number of bytes left over after it.
pub(crate) fn decode_alpha_plane(
    data: &[u8],
    width: usize,
    height: usize,
    limits: &Limits,
) -> Result<(Vec<u8>, usize)> {
    let mut bits = Bits::new(data);
    let mut plane = Vec::new();
    decode_body(&mut bits, width, height, false, limits, |row| {
        if plane.is_empty() {
            plane.reserve_exact(width * height);
        }
        plane.extend(row.iter().map(|pixel| (pixel >> 8) as u8));
    })?;
    Ok((plane, bits.unused_bytes()))
}
