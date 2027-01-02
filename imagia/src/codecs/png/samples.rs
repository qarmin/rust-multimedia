//! From unfiltered rows, as the file has them, to samples of the output.

use super::{Info, adam7::Pass};
use crate::prelude::*;

/// Output channels of a stored sample or of a whole pixel; those that the output does not have are 0.
type Entry = [u8; 4];
/// Pixels of a byte with one bit each, with as many channels as there can be.
type ByteEntry = [u8; 32];

/// How the samples of a picture are converted.
enum Conversion {
    /// Only the order of the bytes of 16-bit samples changes.
    Stored,
    /// Every stored value has its entry: palettes, and gray of up to eight bits that is scaled or has a transparent value.
    Table {
        entries: Box<[Entry; 256]>,
        bytes: Vec<ByteEntry>,
    },
    /// Pixels of `N` samples with a transparent value.
    Keyed { key: Vec<u16> },
}

pub(super) struct Samples {
    depth: u8,
    stored_channels: usize,
    channels: usize,
    conversion: Conversion,
}

/// A sample of the output.
pub(super) trait Sample: Copy + Default {
    /// A row of the file into one of the output.
    fn convert(samples: &Samples, row: &[u8], out: &mut [Self]);
}

impl Samples {
    /// `pixels` tells whether preparing tables pays off.
    pub(super) fn new(info: &Info, pixels: usize) -> Self {
        /// A table of whole bytes takes as long as that many pixels.
        const MIN_PIXELS: usize = 8192;
        let channels = info.out_color().channels();
        let key: Vec<u16> = info
            .trns
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&bytes| u16::from_be_bytes(bytes))
            .collect();
        let conversion = if info.kind != 3 && info.depth >= 8 && channels == info.channels() {
            Conversion::Stored
        } else if info.kind == 3 || info.kind == 0 && info.depth <= 8 {
            let entries = Box::new(entries(info, &key));
            let bytes = if info.depth < 8 && pixels >= MIN_PIXELS {
                byte_entries(&entries, info.depth, channels)
            } else {
                Vec::new()
            };
            Conversion::Table { entries, bytes }
        } else {
            Conversion::Keyed { key }
        };
        Self {
            depth: info.depth,
            stored_channels: info.channels(),
            channels,
            conversion,
        }
    }

    /// Converts row `number` of a pass and puts its pixels into `out`, a picture `width` pixels wide. `line` is scratch memory.
    pub(super) fn place<T: Sample>(
        &self,
        row: &[u8],
        (pass, number): (&Pass, usize),
        (out, width): (&mut [T], usize),
        line: &mut Vec<T>,
    ) {
        let y = pass.y0 + number * pass.dy;
        let out = &mut out[y * width * self.channels..][..width * self.channels];
        if pass.dx == 1 {
            T::convert(self, row, out);
            return;
        }
        line.resize(pass.width * self.channels, T::default());
        T::convert(self, row, line);
        let out = &mut out[pass.x0 * self.channels..];
        match self.channels {
            1 => scatter::<T, 1>(line, out, pass.dx),
            2 => scatter::<T, 2>(line, out, pass.dx),
            3 => scatter::<T, 3>(line, out, pass.dx),
            _ => scatter::<T, 4>(line, out, pass.dx),
        }
    }
}

/// Every pixel of `line` to every `distance`-th one of `out`.
fn scatter<T: Copy, const CHANNELS: usize>(line: &[T], out: &mut [T], distance: usize) {
    let pixels = line.as_chunks::<CHANNELS>().0;
    let places = out.as_chunks_mut::<CHANNELS>().0.iter_mut().step_by(distance);
    for (place, pixel) in places.zip(pixels) {
        *place = *pixel;
    }
}

/// The output of every value of a sample of up to eight bits.
fn entries(info: &Info, key: &[u16]) -> [Entry; 256] {
    let mut entries = [[0; 4]; 256];
    let values = 1_usize << info.depth;
    for (value, entry) in entries[..values].iter_mut().enumerate() {
        *entry = if info.kind == 3 {
            let [r, g, b] = info.palette.get(value).copied().unwrap_or([0; 3]);
            let alpha = if info.trns.is_empty() {
                0
            } else {
                info.trns.get(value).copied().unwrap_or(u8::MAX)
            };
            [r, g, b, alpha]
        } else {
            let scale = usize::from(u8::MAX) / (values - 1);
            let alpha = match key.first() {
                Some(&key) if usize::from(key) != value => u8::MAX,
                _ => 0,
            };
            [(value * scale) as u8, alpha, 0, 0]
        };
    }
    entries
}

/// The output of every byte with several samples.
fn byte_entries(entries: &[Entry; 256], depth: u8, channels: usize) -> Vec<ByteEntry> {
    (0..=u8::MAX)
        .map(|byte| {
            let mut pixels = [0; 32];
            for (number, pixel) in pixels
                .chunks_exact_mut(channels)
                .take(8 / usize::from(depth))
                .enumerate()
            {
                pixel.copy_from_slice(&entries[value_in(byte, number, depth)][..channels]);
            }
            pixels
        })
        .collect()
}

/// Sample `number` of a byte, the first one in the highest bits.
fn value_in(byte: u8, number: usize, depth: u8) -> usize {
    let shift = 8 - usize::from(depth) * (number + 1);
    usize::from(byte) >> shift & ((1 << depth) - 1)
}

impl Sample for u8 {
    fn convert(samples: &Samples, row: &[u8], out: &mut [Self]) {
        match &samples.conversion {
            Conversion::Stored => out.copy_from_slice(&row[..out.len()]),
            Conversion::Table { entries, bytes } if samples.depth < 8 => {
                let pixels = 8 / usize::from(samples.depth) * samples.channels;
                if bytes.is_empty() {
                    let width = out.len() / samples.channels;
                    let per_byte = 8 / usize::from(samples.depth);
                    for (number, out) in (0..width).zip(out.chunks_exact_mut(samples.channels)) {
                        let value = value_in(row[number / per_byte], number % per_byte, samples.depth);
                        out.copy_from_slice(&entries[value][..samples.channels]);
                    }
                    return;
                }
                match pixels {
                    2 => copy_entries::<2>(bytes, row, out),
                    4 => copy_entries::<4>(bytes, row, out),
                    6 => copy_entries::<6>(bytes, row, out),
                    8 => copy_entries::<8>(bytes, row, out),
                    12 => copy_entries::<12>(bytes, row, out),
                    16 => copy_entries::<16>(bytes, row, out),
                    24 => copy_entries::<24>(bytes, row, out),
                    _ => copy_entries::<32>(bytes, row, out),
                }
            }
            Conversion::Table { entries, .. } => match samples.channels {
                1 => look_up::<1>(entries, row, out),
                2 => look_up::<2>(entries, row, out),
                3 => look_up_rgb(entries, row, out),
                _ => look_up::<4>(entries, row, out),
            },
            Conversion::Keyed { key } => {
                let key = [0, 1, 2].map(|channel| key.get(channel).copied().unwrap_or_default());
                for (out, &[r, g, b]) in out.as_chunks_mut::<4>().0.iter_mut().zip(row.as_chunks::<3>().0) {
                    let is_clear = [r, g, b].map(u16::from) == key;
                    *out = [r, g, b, if is_clear { 0 } else { Self::MAX }];
                }
            }
        }
    }
}

/// `N` bytes of output for each byte of the row; the last one may have less.
fn copy_entries<const N: usize>(entries: &[ByteEntry], row: &[u8], out: &mut [u8]) {
    let (chunks, rest) = out.as_chunks_mut::<N>();
    for (out, &byte) in chunks.iter_mut().zip(row) {
        out.copy_from_slice(&entries[usize::from(byte)][..N]);
    }
    if let Some(&byte) = row.get(chunks.len()) {
        rest.copy_from_slice(&entries[usize::from(byte)][..rest.len()]);
    }
}

fn look_up<const CHANNELS: usize>(entries: &[Entry; 256], row: &[u8], out: &mut [u8]) {
    for (out, &value) in out.as_chunks_mut::<CHANNELS>().0.iter_mut().zip(row) {
        out.copy_from_slice(&entries[usize::from(value)][..CHANNELS]);
    }
}

/// Four pixels at a time, in three words without gaps.
fn look_up_rgb(entries: &[Entry; 256], row: &[u8], out: &mut [u8]) {
    let (groups, rest) = out.as_chunks_mut::<12>();
    let (values, _) = row.as_chunks::<4>();
    for (out, values) in groups.iter_mut().zip(values) {
        let [a, b, c, d] = values.map(|value| u32::from_le_bytes(entries[usize::from(value)]));
        out[..4].copy_from_slice(&(a | b << 24).to_le_bytes());
        out[4..8].copy_from_slice(&(b >> 8 | c << 16).to_le_bytes());
        out[8..].copy_from_slice(&(c >> 16 | d << 8).to_le_bytes());
    }
    look_up::<3>(entries, &row[groups.len() * 4..], rest);
}

impl Sample for u16 {
    fn convert(samples: &Samples, row: &[u8], out: &mut [Self]) {
        let stored = row.as_chunks::<2>().0;
        if let Conversion::Keyed { key } = &samples.conversion {
            let rows = stored.chunks_exact(samples.stored_channels);
            for (out, pixel) in out.chunks_exact_mut(samples.channels).zip(rows) {
                let mut is_clear = true;
                for ((out, &sample), &key) in out.iter_mut().zip(pixel).zip(key) {
                    *out = Self::from_be_bytes(sample);
                    is_clear &= *out == key;
                }
                out[samples.stored_channels] = if is_clear { 0 } else { Self::MAX };
            }
            return;
        }
        for (out, &sample) in out.iter_mut().zip(stored) {
            *out = Self::from_be_bytes(sample);
        }
    }
}
