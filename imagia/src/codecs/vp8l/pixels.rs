//! The coded pixels: prefix codes for parts of the picture, copies of earlier pixels and the colour cache.

use super::{
    codes::{Bits, Code, FIRST_CACHED, Group, LITERALS, peek_pixel},
    corrupt,
};
use crate::{Error, Limits, Result, prelude::*};

const CODE_LENGTH_ORDER: [usize; 19] = [17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];

fn read_lengths(bits: &mut Bits, alphabet: usize) -> Result<Vec<u8>> {
    let mut lengths = vec![0u8; alphabet];
    if bits.read(1) == 1 {
        let two = bits.read(1) == 1;
        let first_wide = bits.read(1) == 1;
        let s0 = bits.read(if first_wide { 8 } else { 1 }) as usize;
        *lengths.get_mut(s0).ok_or_else(|| corrupt("symbol out of range"))? = 1;
        if two {
            let s1 = bits.read(8) as usize;
            *lengths.get_mut(s1).ok_or_else(|| corrupt("symbol out of range"))? = 1;
        }
        bits.check()?;
        return Ok(lengths);
    }
    let count = 4 + bits.read(4) as usize;
    let mut meta = [0u8; 19];
    for &slot in CODE_LENGTH_ORDER.iter().take(count) {
        meta[slot] = bits.read(3) as u8;
    }
    bits.check()?;
    let length_code = Code::new(&meta)?;
    let mut max_symbol = if bits.read(1) == 1 {
        let nbits = 2 + 2 * bits.read(3);
        2 + bits.read(nbits) as usize
    } else {
        alphabet
    };
    let (mut symbol, mut previous) = (0usize, 8u8);
    while symbol < alphabet && max_symbol > 0 {
        max_symbol -= 1;
        let value = length_code.read(bits);
        bits.check()?;
        if value < 16 {
            lengths[symbol] = value as u8;
            symbol += 1;
            if value != 0 {
                previous = value as u8;
            }
        } else {
            let (repeat, fill) = match value {
                16 => (3 + bits.read(2) as usize, previous),
                17 => (3 + bits.read(3) as usize, 0),
                _ => (11 + bits.read(7) as usize, 0),
            };
            if symbol + repeat > alphabet {
                return Err(corrupt("code length run past the alphabet"));
            }
            lengths[symbol..symbol + repeat].fill(fill);
            symbol += repeat;
        }
    }
    bits.check()?;
    Ok(lengths)
}

const DISTANCE_PREFIXES: usize = 40;
/// What the tables of a group are counted as in the limit of memory.
const GROUP_BYTES: u64 = 5 * 1024 * 4;

/// Distance codes that stand for a pixel nearby: rows up in the upper half, 8 minus columns to the left in the lower one.
const NEARBY: [u8; 120] = [
    0x18, 0x07, 0x17, 0x19, 0x28, 0x06, 0x27, 0x29, 0x16, 0x1a, 0x26, 0x2a, 0x38, 0x05, 0x37, 0x39, 0x15, 0x1b, 0x36,
    0x3a, 0x25, 0x2b, 0x48, 0x04, 0x47, 0x49, 0x14, 0x1c, 0x35, 0x3b, 0x46, 0x4a, 0x24, 0x2c, 0x58, 0x45, 0x4b, 0x34,
    0x3c, 0x03, 0x57, 0x59, 0x13, 0x1d, 0x56, 0x5a, 0x23, 0x2d, 0x44, 0x4c, 0x55, 0x5b, 0x33, 0x3d, 0x68, 0x02, 0x67,
    0x69, 0x12, 0x1e, 0x66, 0x6a, 0x22, 0x2e, 0x54, 0x5c, 0x43, 0x4d, 0x65, 0x6b, 0x32, 0x3e, 0x78, 0x01, 0x77, 0x79,
    0x53, 0x5d, 0x11, 0x1f, 0x64, 0x6c, 0x42, 0x4e, 0x76, 0x7a, 0x21, 0x2f, 0x75, 0x7b, 0x31, 0x3f, 0x63, 0x6d, 0x52,
    0x5e, 0x00, 0x74, 0x7c, 0x41, 0x4f, 0x10, 0x20, 0x62, 0x6e, 0x30, 0x73, 0x7d, 0x51, 0x5f, 0x40, 0x72, 0x7e, 0x61,
    0x6f, 0x50, 0x71, 0x7f, 0x60, 0x70,
];

/// Offset and number of extra bits of the prefixes of lengths and distances.
const PREFIXES: [(u32, u32); DISTANCE_PREFIXES] = {
    let mut prefixes = [(0, 0); DISTANCE_PREFIXES];
    let mut i = 0;
    while i < DISTANCE_PREFIXES {
        let prefix = i as u32;
        prefixes[i] = if prefix < 4 {
            (prefix + 1, 0)
        } else {
            let extra = (prefix - 2) >> 1;
            (((2 + (prefix & 1)) << extra) + 1, extra)
        };
        i += 1;
    }
    prefixes
};

fn prefix_value(prefix: u16, bits: &mut Bits) -> usize {
    let (offset, extra) = PREFIXES[usize::from(prefix)];
    (offset + bits.read(extra)) as usize
}

#[inline(always)]
fn prefix_value_available(prefix: u16, bits: &mut Bits) -> usize {
    let (offset, extra) = PREFIXES[usize::from(prefix)];
    let value = bits.acc & ((1 << extra) - 1);
    bits.skip_available(extra);
    offset as usize + value as usize
}

#[inline(always)]
fn distance(code: usize, width: usize) -> usize {
    match NEARBY.get(code - 1) {
        Some(&nearby) => {
            let (rows, columns) = (usize::from(nearby >> 4), usize::from(nearby & 15));
            (rows * width + 8).saturating_sub(columns).max(1)
        }
        None => code - NEARBY.len(),
    }
}

/// Pixels that are copied at once.
const COPY_STEP: usize = 4;
/// Copies from here on are worth a call.
const LONG_COPY: usize = 64;

/// `length` pixels at `n` from `distance` before; up to [`COPY_STEP`] - 1 pixels behind them may change.
#[inline(always)]
fn copy_back(pixels: &mut [u32], n: usize, distance: usize, length: usize) -> Result<()> {
    if distance > n || n + length > pixels.len() {
        return Err(corrupt("backward reference out of range"));
    }
    let from = n - distance;
    if length >= LONG_COPY && distance >= length {
        pixels.copy_within(from..from + length, n);
    } else if distance >= COPY_STEP && n + length + COPY_STEP <= pixels.len() {
        for done in (0..length).step_by(COPY_STEP) {
            pixels.copy_within(from + done..from + done + COPY_STEP, n + done);
        }
    } else if distance == 1 {
        let last = pixels[from];
        pixels[n..n + length].fill(last);
    } else {
        for k in 0..length {
            pixels[n + k] = pixels[from + k];
        }
    }
    Ok(())
}

/// Pixels that are compared with those one before at once.
const FLAT: usize = 8;

/// The colour cache. Pixels get into it when it is asked for a colour.
struct Cache {
    /// A single one without a cache.
    colors: Vec<u32>,
    shift: u32,
    /// Pixels before this one are in the cache.
    until: usize,
}

impl Cache {
    fn new(bits: u32) -> Self {
        Self {
            colors: vec![0; 1 << bits],
            shift: (u32::BITS - bits) % u32::BITS,
            until: 0,
        }
    }

    const fn is_used(&self) -> bool {
        self.colors.len() > 1
    }

    /// Takes the rest of `pixels`.
    #[inline(always)]
    fn add(&mut self, pixels: &[u32]) {
        if pixels.len() - self.until < FLAT {
            for &pixel in &pixels[self.until..] {
                self.add_next(pixel);
            }
        } else {
            self.add_many(pixels);
        }
        self.until = pixels.len();
    }

    /// Skips areas of one colour.
    fn add_many(&mut self, pixels: &[u32]) {
        let pixels = &pixels[self.until..];
        self.add_next(pixels[0]);
        let (parts, rest) = pixels[1..].as_chunks::<FLAT>();
        for (part, before) in parts.iter().zip(pixels.as_chunks::<FLAT>().0) {
            if part != before {
                for &pixel in part {
                    self.add_next(pixel);
                }
            }
        }
        for &pixel in rest {
            self.add_next(pixel);
        }
    }

    /// Takes a pixel without counting it.
    #[inline(always)]
    fn add_next(&mut self, pixel: u32) {
        let index = pixel.wrapping_mul(0x1e35_a7bd) >> self.shift;
        let mask = self.colors.len() - 1;
        self.colors[index as usize & mask] = pixel;
    }

    /// The colour at `index`, which is taken modulo the size.
    #[inline(always)]
    fn get(&self, index: u32) -> u32 {
        self.colors[index as usize & (self.colors.len() - 1)]
    }
}

/// Which codes hold where.
struct Groups {
    list: Vec<Option<Group>>,
    /// Number of the group in the second and third byte for each tile; empty with a single group.
    tiles: Vec<u32>,
    tile_bits: u32,
    tiles_per_row: usize,
    width: usize,
    row: usize,
    row_start: usize,
    current: usize,
    /// The first pixel that needs another look at the tiles.
    end: usize,
}

const fn tile_group(tile: u32) -> usize {
    (tile >> 8 & 0xFFFF) as usize
}

impl Groups {
    fn read(
        bits: &mut Bits,
        [width, height]: [usize; 2],
        cache_size: usize,
        level0: bool,
        limits: &Limits,
    ) -> Result<Self> {
        let (tile_bits, tiles) = if level0 && bits.read(1) == 1 {
            let tile_bits = bits.read(3) + 2;
            let (tiles_per_row, rows) = (width.div_ceil(1 << tile_bits), height.div_ceil(1 << tile_bits));
            (tile_bits, read_small_image(bits, tiles_per_row, rows, limits)?)
        } else {
            (0, Vec::new())
        };
        let count = tiles.iter().map(|&tile| tile_group(tile)).max().unwrap_or(0) + 1;
        let mut pixels_of = vec![0usize; count];
        if tiles.is_empty() {
            pixels_of[0] = width * height;
        }
        for &tile in &tiles {
            pixels_of[tile_group(tile)] += 1 << (2 * tile_bits);
        }
        let tables = pixels_of.iter().filter(|&&pixels| pixels > 0).count() as u64 * GROUP_BYTES;
        if tables > limits.max_bytes {
            return Err(Error::LimitExceeded {
                what: "prefix tables",
                value: tables,
                limit: limits.max_bytes,
            });
        }
        let green_symbols = usize::from(FIRST_CACHED) + cache_size;
        let mut list = Vec::with_capacity(count);
        for pixels in pixels_of {
            let mut lengths = Vec::with_capacity(5);
            for alphabet in [green_symbols, 256, 256, 256, DISTANCE_PREFIXES] {
                lengths.push(read_lengths(bits, alphabet)?);
            }
            list.push(if pixels > 0 {
                let code = |i: usize| Code::new(&lengths[i]);
                Some(Group::new([code(0)?, code(1)?, code(2)?, code(3)?, code(4)?], pixels))
            } else {
                None
            });
        }
        Ok(Self {
            list,
            tiles,
            tile_bits,
            tiles_per_row: width.div_ceil(1 << tile_bits),
            width,
            row: 0,
            row_start: 0,
            current: 0,
            end: 0,
        })
    }

    /// The codes of pixel `n`, which is not before the last one that was asked for, and of those up to [`Self::end`].
    #[inline(always)]
    fn at(&mut self, n: usize) -> Result<&Group> {
        if n >= self.end {
            self.find(n);
        }
        self.list[self.current]
            .as_ref()
            .ok_or_else(|| corrupt("bad prefix group"))
    }

    fn find(&mut self, n: usize) {
        if self.tiles.is_empty() {
            self.end = usize::MAX;
            return;
        }
        while n - self.row_start >= self.width {
            self.row_start += self.width;
            self.row += 1;
        }
        let tiles = &self.tiles[(self.row >> self.tile_bits) * self.tiles_per_row..][..self.tiles_per_row];
        let first = (n - self.row_start) >> self.tile_bits;
        self.current = tile_group(tiles[first]);
        let same = tiles[first..]
            .iter()
            .take_while(|&&tile| tile_group(tile) == self.current)
            .count();
        self.end = self.row_start + ((first + same) << self.tile_bits).min(self.width);
    }
}

/// Reads the pixels of an image in steps.
pub(super) struct PixelReader {
    pub(super) pixels: Vec<u32>,
    /// Pixels that were read.
    done: usize,
    /// Pixels whose bits were all inside the data.
    valid: usize,
    width: usize,
    cache: Cache,
    groups: Groups,
}

impl PixelReader {
    /// `level0` is the picture itself, which may have more than one group of codes.
    pub(super) fn new(bits: &mut Bits, width: usize, height: usize, level0: bool, limits: &Limits) -> Result<Self> {
        let total = width.checked_mul(height).ok_or_else(|| corrupt("image too large"))?;
        limits.check(width as u32, height as u32, 4, 1)?;
        let cache_bits = if bits.read(1) == 1 {
            let n = bits.read(4);
            if !(1..=11).contains(&n) {
                return Err(corrupt("bad colour cache size"));
            }
            n
        } else {
            0
        };
        let cache = Cache::new(cache_bits);
        let cache_size = if cache.is_used() { cache.colors.len() } else { 0 };
        let groups = Groups::read(bits, [width, height], cache_size, level0, limits)?;
        Ok(Self {
            pixels: vec![0; total],
            done: 0,
            valid: 0,
            width,
            cache,
            groups,
        })
    }

    /// Goes on until at least `end` pixels are there. With `partial` the reader notes where the data ends.
    pub(super) fn read_until(&mut self, bits: &mut Bits, end: usize, partial: bool) -> Result<()> {
        while self.done < end {
            if bits.has_margin() {
                read_with_margin(self, bits, end)?;
            } else {
                self.read_symbol(bits, partial)?;
            }
        }
        if end == self.pixels.len() { bits.check() } else { Ok(()) }
    }

    /// After an error: whole rows whose bits were all inside the data, when anything was decoded. The pixels behind are cleared.
    pub(super) fn rows_before_error(&mut self) -> Option<usize> {
        let behind = self.pixels.len().min(self.done + COPY_STEP);
        self.pixels[self.done..behind].fill(0);
        (self.done > 0).then_some(self.valid / self.width)
    }

    /// One symbol of the first code with what belongs to it, anywhere in the data.
    fn read_symbol(&mut self, bits: &mut Bits, partial: bool) -> Result<()> {
        let n = self.done;
        let group = self.groups.at(n)?;
        let symbol = group.green.read(bits);
        if symbol < LITERALS {
            let red = u32::from(group.red.read(bits));
            let blue = u32::from(group.blue.read(bits));
            let alpha = u32::from(group.alpha.read(bits));
            self.pixels[n] = alpha << 24 | red << 16 | u32::from(symbol) << 8 | blue;
            self.done += 1;
            if !partial {
                // the check at the end finds it as well
                return Ok(());
            }
        } else if symbol < FIRST_CACHED {
            let length = prefix_value(symbol - LITERALS, bits);
            let distance_prefix = group.distance.read(bits);
            let distance = distance(prefix_value(distance_prefix, bits), self.width);
            copy_back(&mut self.pixels, n, distance, length)?;
            self.done += length;
        } else {
            self.cache.add(&self.pixels[..n]);
            self.pixels[n] = self.cache.get(u32::from(symbol - FIRST_CACHED));
            self.done += 1;
        }
        bits.check()?;
        self.valid = self.done;
        Ok(())
    }

    #[inline(always)]
    fn read_symbols_with_margin(&mut self, shared_bits: &mut Bits, end: usize) -> Result<()> {
        // a copy that can stay in registers
        let mut bits = shared_bits.clone();
        let mut n = self.done;
        let result = loop {
            if n >= end || !bits.has_margin() {
                break Ok(());
            }
            match self.read_run(&mut bits, &mut n, end) {
                Ok(()) => {}
                Err(error) => break Err(error),
            }
        };
        self.done = n;
        self.valid = n;
        *shared_bits = bits;
        result
    }

    /// Pixels from `n` on with the same codes, until the margin is used up.
    #[inline(always)]
    fn read_run(&mut self, bits: &mut Bits, n: &mut usize, end: usize) -> Result<()> {
        let Self {
            pixels,
            width,
            cache,
            groups,
            ..
        } = self;
        groups.at(*n)?;
        let end = groups.end.min(end);
        let Some(group) = &groups.list[groups.current] else {
            return Ok(());
        };
        'symbols: while *n < end && bits.has_margin() {
            bits.refill();
            let mut symbol = None;
            if let Some(table) = group.pixel_table() {
                let mut packed = peek_pixel(table, bits.acc);
                if cache.is_used() && packed.is_color() {
                    cache.add(&pixels[..*n]);
                    while packed.is_color() {
                        // both ways are about as likely, so there should be no branch
                        let color = core::hint::select_unpredictable(
                            packed.is_cached(),
                            cache.get(packed.value()),
                            packed.value(),
                        );
                        cache.add_next(color);
                        bits.skip_available(packed.length());
                        pixels[*n] = color;
                        *n += 1;
                        if *n >= end || bits.count < MAX_CODE_BITS {
                            cache.until = *n;
                            continue 'symbols;
                        }
                        packed = peek_pixel(table, bits.acc);
                    }
                    cache.until = *n;
                }
                while packed.is_color() {
                    bits.skip_available(packed.length());
                    pixels[*n] = packed.value();
                    *n += 1;
                    if *n >= end || bits.count < MAX_CODE_BITS {
                        continue 'symbols;
                    }
                    packed = peek_pixel(table, bits.acc);
                }
                if packed.length() > 0 {
                    bits.skip_available(packed.length());
                    symbol = Some(packed.value() as u16);
                }
            }
            let symbol = match symbol {
                Some(symbol) => symbol,
                None => group.green.read_available(bits),
            };
            // 56 bits: three codes, or a code and the extra bits of a length and of a distance
            bits.refill();
            if symbol < LITERALS {
                let red = u32::from(group.red.read_available(bits));
                let blue = u32::from(group.blue.read_available(bits));
                let alpha = u32::from(group.alpha.read_available(bits));
                pixels[*n] = alpha << 24 | red << 16 | u32::from(symbol) << 8 | blue;
                *n += 1;
            } else if symbol < FIRST_CACHED {
                let length = prefix_value_available(symbol - LITERALS, bits);
                let distance_prefix = group.distance.read_available(bits);
                let distance = distance(prefix_value_available(distance_prefix, bits), *width);
                copy_back(pixels, *n, distance, length)?;
                *n += length;
            } else {
                cache.add(&pixels[..*n]);
                pixels[*n] = cache.get(u32::from(symbol - FIRST_CACHED));
                *n += 1;
            }
        }
        Ok(())
    }
}

/// Bits of the longest prefix code.
const MAX_CODE_BITS: u32 = 15;

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "bmi1,bmi2")]
fn read_with_margin_bmi2(reader: &mut PixelReader, bits: &mut Bits, end: usize) -> Result<()> {
    reader.read_symbols_with_margin(bits, end)
}

/// Reads until there are `end` pixels or the end of the data is near.
fn read_with_margin(reader: &mut PixelReader, bits: &mut Bits, end: usize) -> Result<()> {
    #[cfg(target_arch = "x86_64")]
    if crate::cpu::cpu_has!("bmi1") && crate::cpu::cpu_has!("bmi2") {
        // SAFETY: both features were detected on this processor.
        return unsafe { read_with_margin_bmi2(reader, bits, end) };
    }
    reader.read_symbols_with_margin(bits, end)
}

/// An image that belongs to the coding, not the picture.
pub(super) fn read_small_image(bits: &mut Bits, width: usize, height: usize, limits: &Limits) -> Result<Vec<u32>> {
    let mut reader = PixelReader::new(bits, width, height, false, limits)?;
    let total = reader.pixels.len();
    reader.read_until(bits, total, false)?;
    Ok(reader.pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skipping_flat_areas_leaves_the_same_cache() {
        let mut state = 1u32;
        let mut pixels = vec![0u32; 4000];
        for i in 1..pixels.len() {
            state = state.wrapping_mul(0x915F_77F5).wrapping_add(1);
            pixels[i] = if state >> 24 < 20 {
                state >> 20 & 7
            } else {
                pixels[i - 1]
            };
        }
        let (mut one_by_one, mut at_once) = (Cache::new(3), Cache::new(3));
        let mut done = 0;
        for length in (0..80).cycle().take(90) {
            for &pixel in &pixels[done..done + length] {
                one_by_one.add_next(pixel);
            }
            done += length;
            at_once.add(&pixels[..done]);
            assert_eq!(at_once.colors, one_by_one.colors, "{done} pixels");
        }
    }
}
