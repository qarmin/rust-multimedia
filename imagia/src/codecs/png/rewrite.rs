//! A damaged APNG written back as an APNG: whole frames as they are stored, the readable rows of the others compressed again in the layout of the file.

use super::{
    AnimFrame, Chunks, DEFAULT, Info, SIGNATURE, be32, compress_rows, crc32, decode_pixels, parse,
    placed::{FCTL_LEN, delay_fraction},
    raw::{RawOptions, RawPng, decode_rows},
    write_chunk,
};
use crate::{
    FillMode, Limits, Result,
    codecs::DecodeOptions,
    prelude::*,
    repair::{FrameCounts, RewrittenFrames},
};

const IHDR: [u8; 4] = *b"IHDR";
const IDAT: [u8; 4] = *b"IDAT";
const IEND: [u8; 4] = *b"IEND";
const PLTE: [u8; 4] = *b"PLTE";
const ACTL: [u8; 4] = *b"acTL";
const FCTL: [u8; 4] = *b"fcTL";
const FDAT: [u8; 4] = *b"fdAT";
const ACTL_LEN: usize = 8;
const SEQUENCE_LEN: usize = 4;
const CRC_LEN: usize = 4;
const DEFAULT_DELAY_DENOMINATOR: u32 = 100;
const MS_PER_SECOND: u32 = 1000;

struct Animation {
    loops: u32,
    found: Vec<AnimFrame>,
    is_gapless: bool,
}

impl AnimFrame {
    fn new(body: &[u8], uses_idat: bool) -> Self {
        let short = |at: usize| u16::from_be_bytes([body[at], body[at + 1]]);
        Self {
            width: be32(body, 4),
            height: be32(body, 8),
            x: be32(body, 12),
            y: be32(body, 16),
            delay_num: short(20),
            delay_den: short(22),
            dispose: body[24],
            blend: body[25],
            uses_idat,
            data: Vec::new(),
        }
    }

    fn fits(&self, info: &Info) -> bool {
        let ends_inside =
            |at: u32, size: u32, side: u32| size > 0 && at.checked_add(size).is_some_and(|end| end <= side);
        ends_inside(self.x, self.width, info.width) && ends_inside(self.y, self.height, info.height)
    }

    fn delay_ms(&self) -> u32 {
        let denominator = match self.delay_den {
            0 => DEFAULT_DELAY_DENOMINATOR,
            denominator => u32::from(denominator),
        };
        u32::from(self.delay_num) * MS_PER_SECOND / denominator
    }

    fn add_delay(&mut self, ms: u32) {
        let [a, b, c, d] = delay_fraction(self.delay_ms().saturating_add(ms));
        (self.delay_num, self.delay_den) = (u16::from_be_bytes([a, b]), u16::from_be_bytes([c, d]));
    }

    fn control(&self, sequence: u32) -> [u8; FCTL_LEN] {
        let mut out = [0; FCTL_LEN];
        for (at, value) in [sequence, self.width, self.height, self.x, self.y]
            .into_iter()
            .enumerate()
        {
            out[at * 4..at * 4 + 4].copy_from_slice(&value.to_be_bytes());
        }
        out[20..22].copy_from_slice(&self.delay_num.to_be_bytes());
        out[22..24].copy_from_slice(&self.delay_den.to_be_bytes());
        out[24..].copy_from_slice(&[self.dispose, self.blend]);
        out
    }
}

/// Whether the checksum behind `body`, a part of `bytes`, is right.
fn has_right_checksum(bytes: &[u8], kind: [u8; 4], body: &[u8]) -> bool {
    let end = body.as_ptr() as usize - bytes.as_ptr() as usize + body.len();
    bytes.get(end..end + CRC_LEN) == Some(&crc32(&[&kind, body]).to_be_bytes())
}

/// The frames of the file, whose parts are numbered; `None` for a file that is not an animation.
fn read(bytes: &[u8]) -> Option<Animation> {
    let (mut loops, mut announced, mut is_gapless) = (0, 0, true);
    let mut found: Vec<AnimFrame> = Vec::new();
    let (mut has_image, mut has_end, mut is_open, mut is_first_control_lost) = (false, false, false, false);
    let mut next_number = 0;
    for chunk in Chunks::new(bytes).ok()?.lenient(true) {
        let (kind, body) = chunk.ok()?;
        match kind {
            ACTL if body.len() == ACTL_LEN => (announced, loops) = (be32(body, 0) as usize, be32(body, 4)),
            FCTL if body.len() == FCTL_LEN => {
                let number = be32(body, 0);
                is_first_control_lost |= has_image && found.is_empty() && number > 0;
                is_gapless &= number == next_number;
                next_number = number.wrapping_add(1);
                is_open = true;
                found.push(AnimFrame::new(body, false));
            }
            IDAT => {
                if !has_image
                    && is_open
                    && let Some(last) = found.last_mut()
                {
                    last.uses_idat = last.data.is_empty();
                }
                has_image = true;
            }
            FDAT if body.len() >= SEQUENCE_LEN => {
                // data behind a lost chunk continues nothing, or another frame
                is_open &= be32(body, 0) == next_number;
                is_gapless &= is_open;
                next_number = be32(body, 0).wrapping_add(1);
                if is_open && let Some(last) = found.last_mut() {
                    last.data.extend_from_slice(&body[SEQUENCE_LEN..]);
                }
            }
            IEND => {
                has_end = true;
                break;
            }
            _ => {}
        }
        is_gapless &= !matches!(kind, ACTL | FCTL | FDAT) || has_right_checksum(bytes, kind, body);
    }
    if is_first_control_lost && let Some(next) = found.first() {
        let mut first = AnimFrame::new(&[0; FCTL_LEN], true);
        (first.delay_num, first.delay_den) = (next.delay_num, next.delay_den);
        found.insert(0, first);
    }
    is_gapless &= has_end && found.len() >= announced;
    (!found.is_empty()).then_some(Animation {
        loops,
        found,
        is_gapless,
    })
}

struct Rewriter<'a> {
    info: &'a Info,
    palette: Option<&'a [u8]>,
    fill: FillMode,
    limits: Limits,
    /// Bytes of rows that may still be compressed again.
    bytes_left: u64,
}

impl Rewriter<'_> {
    fn is_whole(&self, frame: &AnimFrame, data: &[u8]) -> bool {
        let options = DecodeOptions {
            limits: self.limits,
            strict: true,
            ..DecodeOptions::default()
        };
        frame.fits(self.info) && decode_pixels(self.info, frame.width, frame.height, data, &options).is_ok()
    }

    /// The rows that can be read of image data in the layout of the file.
    fn rows(&mut self, width: u32, height: u32, data: &[u8]) -> Option<RawPng> {
        self.limits.check(width, height, 4, 2).ok()?;
        let mut file = SIGNATURE.to_vec();
        let mut header = [width.to_be_bytes(), height.to_be_bytes()].concat();
        header.extend_from_slice(&[self.info.depth, self.info.kind, 0, 0, u8::from(self.info.interlaced)]);
        write_chunk(&mut file, IHDR, &header);
        if let Some(palette) = self.palette {
            write_chunk(&mut file, PLTE, palette);
        }
        write_chunk(&mut file, IDAT, data);
        write_chunk(&mut file, IEND, &[]);
        let options = RawOptions {
            ignore_checksums: true,
            max_bytes: self.bytes_left,
        };
        let rows = decode_rows(&file, &options).ok()?;
        self.bytes_left = self
            .bytes_left
            .checked_sub(rows.row_bytes() as u64 * u64::from(height))?;
        (rows.readable_rows() > 0).then_some(rows)
    }

    fn compressed(&self, rows: &RawPng, height: u32) -> Option<Vec<u8>> {
        let stride = rows.row_bytes();
        let samples = rows.rows.get(..stride * height as usize)?;
        let pixel = self.info.bits_per_pixel().div_ceil(8);
        Some(compress_rows(samples, height as usize, stride, pixel, DEFAULT))
    }

    /// What can be read of a frame behind the first one; the rows that are missing show the frames below it.
    fn read_again(&mut self, frame: &mut AnimFrame) -> Option<()> {
        if !frame.fits(self.info) {
            return None;
        }
        let data = core::mem::take(&mut frame.data);
        let rows = self.rows(frame.width, frame.height, &data)?;
        let rows = if rows.interlaced {
            rows.completed(self.fill)
        } else {
            frame.height = rows.rows_recovered.min(frame.height);
            rows
        };
        frame.data = self.compressed(&rows, frame.height)?;
        Some(())
    }
}

/// The parts of the file that were found as a new file; `None` for a file that is not an animation or whose first picture cannot be read.
pub(crate) fn rewrite(bytes: &[u8], fill: FillMode, limits: &Limits) -> Option<RewrittenFrames> {
    let mut animation = read(bytes)?;
    let options = DecodeOptions {
        limits: *limits,
        partial: true,
        ..DecodeOptions::default()
    };
    let parsed = parse(bytes, false, &options).ok()?;
    let info = &parsed.info;
    let raw_options = RawOptions {
        ignore_checksums: true,
        max_bytes: limits.max_bytes,
    };
    let image = decode_rows(bytes, &raw_options).ok()?;
    if image.readable_rows() == 0 {
        return None;
    }
    let still = image.completed(fill).encode(info.height).ok()?;
    let chunks: Vec<_> = Chunks::new(&still).ok()?.collect::<Result<_>>().ok()?;
    let mut rewriter = Rewriter {
        info,
        palette: chunks.iter().find(|chunk| chunk.0 == PLTE).map(|chunk| chunk.1),
        fill,
        limits: *limits,
        bytes_left: limits.max_bytes,
    };
    let whole_image = AnimFrame {
        width: info.width,
        height: info.height,
        x: 0,
        y: 0,
        ..AnimFrame::new(&[0; FCTL_LEN], true)
    };
    let is_image_whole = rewriter.is_whole(&whole_image, &parsed.idat);
    let mut frames = FrameCounts::default();
    let mut kept: Vec<AnimFrame> = Vec::new();
    for mut frame in animation.found.drain(..) {
        if frame.uses_idat {
            (frame.width, frame.height, frame.x, frame.y) = (info.width, info.height, 0, 0);
        }
        if frame.uses_idat && !kept.is_empty() {
            // only the first frame of a file can have its image
            frame.uses_idat = false;
            frame.data.clone_from(&parsed.idat);
        }
        let is_whole = if frame.uses_idat {
            is_image_whole
        } else {
            rewriter.is_whole(&frame, &frame.data)
        };
        // a new file is not interlaced, whatever this one is
        let stays = is_whole && !info.interlaced || frame.uses_idat;
        if stays || rewriter.read_again(&mut frame).is_some() {
            *(if is_whole {
                &mut frames.whole
            } else {
                &mut frames.damaged
            }) += 1;
            kept.push(frame);
        } else {
            frames.lost += 1;
            if let Some(last) = kept.last_mut() {
                last.add_delay(frame.delay_ms());
            }
        }
    }
    if kept.is_empty() {
        return None;
    }
    let mut out = SIGNATURE.to_vec();
    let mut is_image_written = false;
    for (kind, body) in chunks {
        if kind == IDAT && !is_image_written {
            let image = if is_image_whole && !info.interlaced {
                &parsed.idat
            } else {
                body
            };
            write_animation(&mut out, &kept, animation.loops, image);
            is_image_written = true;
        } else if kind != IDAT {
            write_chunk(&mut out, kind, body);
        }
    }
    Some(RewrittenFrames {
        bytes: out,
        frames,
        is_gapless: animation.is_gapless,
        is_animation: true,
    })
}

/// Everything from the chunk with the number of frames to the data of the last one; `image` is that of the file itself.
fn write_animation(out: &mut Vec<u8>, frames: &[AnimFrame], loops: u32, image: &[u8]) {
    let mut control = (frames.len() as u32).to_be_bytes().to_vec();
    control.extend_from_slice(&loops.to_be_bytes());
    write_chunk(out, ACTL, &control);
    let mut sequence = 0..;
    let mut number = || sequence.next().unwrap_or(u32::MAX);
    let (first, others) = match frames.split_first() {
        Some((first, others)) if first.uses_idat => (Some(first), others),
        _ => (None, frames),
    };
    if let Some(first) = first {
        write_chunk(out, FCTL, &first.control(number()));
    }
    write_chunk(out, IDAT, image);
    for frame in others {
        write_chunk(out, FCTL, &frame.control(number()));
        let mut data = number().to_be_bytes().to_vec();
        data.extend_from_slice(&frame.data);
        write_chunk(out, FDAT, &data);
    }
}
