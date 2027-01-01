//! Files whose directory is lost, which most programs write at the end: a cut file has all of its strips up to the cut and nothing that describes them.
//! The strips tell their compression and their length, and the samples in them the rest.

use core::{iter, ops::Range};

use self::{
    form::{Form, Pixel, RowLen, guessed},
    strips::{Compression, Strips, strips},
};
use super::{
    UNCOMPRESSED,
    ifd::Variant,
    rebase::{
        BITS_PER_SAMPLE, COMPRESSION, IMAGE_WIDTH, LONG, LONG8, SAMPLES_PER_PIXEL, SHORT, STRIP_OFFSETS, STRIP_SIZES,
        number,
    },
};
use crate::{Limits, prelude::*};

mod form;
mod packbits;
mod strips;

const IMAGE_LENGTH: u16 = 257;
const PHOTOMETRIC: u16 = 262;
const ROWS_PER_STRIP: u16 = 278;
const PREDICTOR: u16 = 317;
const EXTRA_SAMPLES: u16 = 338;
const PACKBITS: u64 = 32773;
const WITH_PREDICTOR: u64 = 2;
const BLACK_IS_ZERO: u64 = 1;
const RGB: u64 = 2;
const INKS: u64 = 5;
const OPACITY: u64 = 2;

struct Picture {
    compression: u64,
    form: Form,
    places: Vec<Range<usize>>,
    rows_per_strip: usize,
    height: usize,
    has_inks: bool,
}

/// Whether the fourth sample is more likely an ink than opacity, which is mostly full.
fn has_inks(samples: &[u8], form: Form) -> bool {
    const HALF: u8 = 128;
    if form.pixel != Pixel::Four || form.has_predictor {
        return false;
    }
    let pixels = samples.as_chunks::<4>().0;
    let covered = pixels.iter().filter(|pixel| pixel[3] >= HALF).count();
    covered * 2 < pixels.len()
}

fn compressed(compression: Compression, found: Strips, little: bool) -> Option<Picture> {
    let count = found.places.len();
    let row_len = if count > 1 || found.is_last_whole {
        RowLen::Divides(found.len)
    } else {
        RowLen::Unknown
    };
    let form = guessed(&found.samples, little, row_len, true)?;
    let height = ((count - 1) * found.len + found.last_len) / form.row_len;
    Some(Picture {
        compression: compression.tag_value(),
        has_inks: has_inks(&found.samples, form),
        places: found.places,
        rows_per_strip: if count > 1 { found.len / form.row_len } else { height },
        height,
        form,
    })
}

fn packed(data: &[u8], start: usize, little: bool, most: usize) -> Option<Picture> {
    let found = packbits::packed(data.get(start..)?, most)?;
    let form = guessed(&found.samples, little, RowLen::OneOf(found.row_lens), false)?;
    let height = found.samples.len() / form.row_len;
    Some(Picture {
        compression: PACKBITS,
        form,
        places: iter::once(start..data.len()).collect(),
        rows_per_strip: height,
        height,
        has_inks: has_inks(&found.samples, form),
    })
}

fn uncompressed(data: &[u8], start: usize, little: bool) -> Option<Picture> {
    let samples = data.get(start..)?;
    let form = guessed(samples, little, RowLen::Unknown, false)?;
    let height = samples.len() / form.row_len;
    Some(Picture {
        compression: UNCOMPRESSED,
        form,
        places: iter::once(start..start + height * form.row_len).collect(),
        rows_per_strip: height,
        height,
        has_inks: has_inks(samples, form),
    })
}

struct Writer {
    out: Vec<u8>,
    variant: Variant,
}

impl Writer {
    fn put(&mut self, value: u64, size: usize) {
        let bytes = value.to_le_bytes();
        if self.variant.little {
            self.out.extend_from_slice(&bytes[..size]);
        } else {
            self.out.extend(bytes[..size].iter().rev());
        }
    }

    const fn word(&self) -> usize {
        if self.variant.big { 8 } else { 4 }
    }

    /// The directory behind everything else, and the header that leads to it.
    fn finish(mut self, entries: &[(u16, Vec<u64>)]) -> Option<Vec<u8>> {
        let word = self.word();
        let kinds = [(SHORT, 2), (if self.variant.big { LONG8 } else { LONG }, word)];
        let kind_of = |values: &[u64]| {
            let is_small = values.iter().all(|&value| u16::try_from(value).is_ok());
            if is_small { kinds[0] } else { kinds[1] }
        };
        let mut places = Vec::new();
        for (_, values) in entries {
            let size = kind_of(values).1;
            if values.len() * size > word {
                self.out.resize(self.out.len().next_multiple_of(2), 0);
                places.push(self.out.len());
                for &value in values {
                    self.put(value, size);
                }
            }
        }
        self.out.resize(self.out.len().next_multiple_of(2), 0);
        let at = self.out.len() as u64;
        let (count_size, _) = self.variant.sizes();
        self.put(entries.len() as u64, count_size);
        let mut places = places.into_iter();
        for (tag, values) in entries {
            let (kind, size) = kind_of(values);
            self.put(u64::from(*tag), 2);
            self.put(u64::from(kind), 2);
            self.put(values.len() as u64, word);
            let end = self.out.len() + word;
            if values.len() * size > word {
                self.put(places.next()? as u64, word);
            } else {
                for &value in values {
                    self.put(value, size);
                }
                self.out.resize(end, 0);
            }
        }
        self.put(0, word);
        if !self.variant.big {
            u32::try_from(self.out.len()).ok()?;
        }
        let end = self.out.len();
        self.put(at, word);
        let pointer = self.out.split_off(end);
        self.out[word..word * 2].copy_from_slice(&pointer);
        Some(self.out)
    }
}

/// The file with a new directory for the strips at its start, `None` when nothing there looks like a picture or the directory was in front of them.
pub(crate) fn headless(data: &[u8], limits: &Limits) -> Option<Vec<u8>> {
    let variant = Variant::of(data)?;
    let start = if variant.big { 16 } else { 8 };
    let directory = usize::try_from(number(data, start / 2, start / 2, variant.little)?).unwrap_or(usize::MAX);
    let data = &data[..data.len().min(directory)];
    if data.len() <= start {
        return None;
    }
    let most = usize::try_from(limits.max_bytes).unwrap_or(usize::MAX);
    let found = [Compression::Deflate, Compression::Lzw]
        .into_iter()
        .find_map(|compression| Some((compression, strips(data, start, compression, most)?)));
    let picture = match found {
        Some((compression, found)) => compressed(compression, found, variant.little),
        None => packed(data, start, variant.little, most).or_else(|| uncompressed(data, start, variant.little)),
    }?;
    let Form {
        row_len,
        pixel,
        has_predictor,
    } = picture.form;
    if picture.height == 0 {
        return None;
    }
    let bits = if pixel.is_wide() { 16 } else { 8 };
    let photometric = match pixel {
        Pixel::Gray | Pixel::Gray16 => BLACK_IS_ZERO,
        Pixel::Four | Pixel::Four16 if picture.has_inks => INKS,
        _ => RGB,
    };
    let one = |value: usize| vec![value as u64];
    let mut entries = vec![
        (IMAGE_WIDTH, one(row_len / pixel.bytes())),
        (IMAGE_LENGTH, one(picture.height)),
        (BITS_PER_SAMPLE, vec![bits; pixel.samples()]),
        (COMPRESSION, vec![picture.compression]),
        (PHOTOMETRIC, vec![photometric]),
        (
            STRIP_OFFSETS,
            picture.places.iter().map(|place| place.start as u64).collect(),
        ),
        (SAMPLES_PER_PIXEL, one(pixel.samples())),
        (ROWS_PER_STRIP, one(picture.rows_per_strip)),
        (
            STRIP_SIZES,
            picture.places.iter().map(|place| place.len() as u64).collect(),
        ),
    ];
    if has_predictor {
        entries.push((PREDICTOR, vec![WITH_PREDICTOR]));
    }
    if matches!(pixel, Pixel::Four | Pixel::Four16) && !picture.has_inks {
        entries.push((EXTRA_SAMPLES, vec![OPACITY]));
    }
    let end = picture.places.last()?.end;
    let writer = Writer {
        out: data[..end].to_vec(),
        variant,
    };
    writer.finish(&entries)
}
