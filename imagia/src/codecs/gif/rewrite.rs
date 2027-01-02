//! A damaged GIF written back as a GIF: whole frames as they are stored, what can be read of the others encoded again with their own palette.

use super::{
    EXTENSION, IMAGE, INTERLACED, ImageHeader, Indices, LzwEnd, Reader, TRAILER, conceal_missing_rows, lzw_encode,
    lzw_fill,
    repair::{CONTROL_LABEL, CONTROL_LEN, Control, Frame, HAS_TABLE, PADDING},
    screen_or_frame, write_ext_blocks,
};
use crate::{
    FillMode, Limits,
    prelude::*,
    repair::{FrameCounts, RewrittenFrames},
};

/// Offset of the width and the height in the screen descriptor.
const SCREEN_SIZE_AT: usize = 6;
/// The extension that repeats an animation, with the length and the kind of its data but without the count.
const LOOP_EXTENSION: &[u8] = b"\x21\xFF\x0BNETSCAPE2.0\x03\x01";
/// The count and the end of the blocks.
const LOOP_COUNT_LEN: usize = 3;
const MIN_CODE_SIZE: u8 = 2;

struct Rewriter<'a> {
    bytes: &'a [u8],
    screen: (usize, usize),
    global: Vec<[u8; 3]>,
    fill: FillMode,
    limits: Limits,
    /// Pixels that may still be encoded again.
    pixels_left: u64,
    blocks: Vec<u8>,
    /// Where the delay of the last frame is in `blocks`.
    last_delay: Option<usize>,
    has_loop: bool,
    frames: FrameCounts,
}

/// The parts of the file that were found as a new file; `None` when no frame can be read.
pub(crate) fn rewrite(bytes: &[u8], fill: FillMode, limits: &Limits) -> Option<RewrittenFrames> {
    let mut r = Reader::new(bytes, true);
    let screen = (r.u16().ok()?, r.u16().ok()?);
    let packed = r.u8().ok()?;
    r.take(2).ok()?;
    let global = if packed & HAS_TABLE != 0 {
        r.palette(packed).ok()?
    } else {
        Vec::new()
    };
    let mut out = bytes[..r.at].to_vec();
    let mut rewriter = Rewriter {
        bytes,
        screen,
        global,
        fill,
        limits: *limits,
        pixels_left: limits.max_bytes,
        blocks: Vec::new(),
        last_delay: None,
        has_loop: false,
        frames: FrameCounts::default(),
    };
    let is_gapless = rewriter.all_frames(&mut r);
    if rewriter.frames.written() == 0 {
        return None;
    }
    for (side, at) in [
        (rewriter.screen.0, SCREEN_SIZE_AT),
        (rewriter.screen.1, SCREEN_SIZE_AT + 2),
    ] {
        out[at..at + 2].copy_from_slice(&(side as u16).to_le_bytes());
    }
    if !is_gapless && !rewriter.has_loop && rewriter.frames.written() > 1 {
        out.extend_from_slice(loop_extension(bytes).unwrap_or_default());
    }
    out.extend_from_slice(&rewriter.blocks);
    out.push(TRAILER);
    Some(RewrittenFrames {
        bytes: out,
        is_animation: rewriter.has_loop || rewriter.frames.written() + rewriter.frames.lost > 1,
        frames: rewriter.frames,
        is_gapless,
    })
}

fn loop_extension(bytes: &[u8]) -> Option<&[u8]> {
    let len = LOOP_EXTENSION.len() + LOOP_COUNT_LEN;
    bytes
        .windows(len)
        .find(|window| window.starts_with(LOOP_EXTENSION) && window.ends_with(&[0]))
}

impl Rewriter<'_> {
    /// Whether every byte up to the trailer belongs to a block.
    fn all_frames(&mut self, r: &mut Reader) -> bool {
        let mut is_gapless = true;
        loop {
            let start = r.at;
            let is_first = self.frames.written() == 0;
            let Ok(control) = r.seek_image(self.screen, is_first) else {
                let end = self.copy_extensions(start, self.bytes.len());
                return is_gapless && self.bytes.get(end) == Some(&TRAILER);
            };
            let end = self.copy_extensions(start, r.at - 1);
            is_gapless &= end == r.at - 1 && self.bytes[end] == IMAGE;
            if let Some(end) = self.end_of_whole_image(r.at) {
                self.write_control(control);
                self.blocks.push(IMAGE);
                self.blocks.extend_from_slice(&self.bytes[r.at..end]);
                r.at = end;
                self.frames.whole += 1;
            } else if let Some((header, indices)) = self.read_again(r) {
                self.write_control(control);
                self.write_image(&header, &indices);
                self.frames.damaged += 1;
            } else {
                self.prolong_last_frame(control.delay);
                self.frames.lost += 1;
            }
        }
    }

    /// Writes the extensions between two images other than those with the time and disposal of an image, and gives the end of the last one.
    fn copy_extensions(&mut self, from: usize, to: usize) -> usize {
        let mut at = from;
        while at < to && self.bytes[at] == EXTENSION {
            let mut r = Reader::new(&self.bytes[..to], false);
            r.at = at + 2;
            if r.blocks().is_err() {
                break;
            }
            let block = &self.bytes[at..r.at];
            if block[1] != CONTROL_LABEL {
                self.has_loop |= block.starts_with(LOOP_EXTENSION);
                self.blocks.extend_from_slice(block);
            }
            at = r.at;
        }
        at
    }

    /// The end of the image whose descriptor (without its first byte) is at `at`, when nothing in it is damaged.
    fn end_of_whole_image(&mut self, at: usize) -> Option<usize> {
        let mut r = Reader::new(self.bytes, false);
        r.at = at;
        let header = r.image_header(self.screen, &self.global).ok()?;
        self.check_size(&header)?;
        let min_code = r.u8().ok()?;
        let data = r.blocks().ok()?;
        let count = header.frame.w * header.frame.h;
        let mut values = Vec::new();
        let end = lzw_fill(&data, min_code, count + 1, &mut values, false);
        // what follows may be damaged as well, but the data that ends where it says is whole
        let ends_itself = values.len() == count && matches!(end, Ok(LzwEnd::Code { unread: 0..=PADDING }));
        (ends_itself || values.len() >= count && r.at_block(r.at)).then_some(r.at)
    }

    /// Refuses empty and too large images; a screen without a size takes that of its first image.
    fn check_size(&mut self, header: &ImageHeader) -> Option<()> {
        let Frame { left, top, w, h, .. } = header.frame;
        if w == 0 || h == 0 {
            return None;
        }
        self.limits.check(w as u32, h as u32, 1, 1).ok()?;
        let screen = screen_or_frame(self.screen, (left, top, w, h));
        self.screen = (screen.0.min(usize::from(u16::MAX)), screen.1.min(usize::from(u16::MAX)));
        Some(())
    }

    /// The rows of a damaged image that can be read; the first image, which has no other below it, is filled up.
    fn read_again(&mut self, r: &mut Reader) -> Option<(ImageHeader, Vec<u8>)> {
        let mut header = r.image_header(self.screen, &self.global).ok()?;
        self.check_size(&header)?;
        let min_code = r.u8().ok()?;
        let mut indices = r.indices(min_code, &mut header, self.screen).ok()?;
        let Frame { w, h, interlaced, .. } = header.frame;
        self.pixels_left = self.pixels_left.checked_sub((w * h) as u64)?;
        let rows = indices.read / w;
        if rows == 0 {
            return None;
        }
        if rows < h {
            let is_first = self.frames.written() == 0;
            if interlaced {
                conceal_missing_rows(&mut indices, w, h, interlaced);
            } else if is_first && self.fill != FillMode::Transparent {
                self.fill_rows(&mut indices, w, rows, &header.palette);
            } else {
                header.frame.h = rows;
                indices.values.truncate(rows * w);
            }
        }
        Some((header, indices.values))
    }

    fn fill_rows(&self, indices: &mut Indices, w: usize, rows: usize, palette: &[[u8; 3]]) {
        let end = rows * w;
        if self.fill == FillMode::PreviousRow {
            for row in end / w..indices.values.len() / w {
                indices.values.copy_within(end - w..end, row * w);
            }
            return;
        }
        let wanted = if self.fill == FillMode::Gray { 128 } else { 0_u8 };
        let distance = |colour: &[u8; 3]| -> u32 { colour.iter().map(|&c| u32::from(c.abs_diff(wanted)).pow(2)).sum() };
        let nearest = (0..palette.len()).min_by_key(|&i| distance(&palette[i])).unwrap_or(0);
        indices.values[end..].fill(nearest as u8);
    }

    fn write_control(&mut self, control: Control) {
        self.last_delay = None;
        if control == Control::default() {
            return;
        }
        let packed = control.disposal << 2 | u8::from(control.transparent.is_some());
        self.blocks
            .extend_from_slice(&[EXTENSION, CONTROL_LABEL, CONTROL_LEN, packed]);
        self.last_delay = Some(self.blocks.len());
        self.blocks.extend_from_slice(&control.hundredths().to_le_bytes());
        self.blocks.extend_from_slice(&[control.transparent.unwrap_or(0), 0]);
    }

    /// The time of a lost frame goes to the one that stays on the screen, so that the others come when they should.
    fn prolong_last_frame(&mut self, delay: u32) {
        if let Some(at) = self.last_delay {
            let field = &mut self.blocks[at..at + 2];
            let own = u16::from_le_bytes([field[0], field[1]]);
            let lost = Control {
                delay,
                ..Control::default()
            };
            field.copy_from_slice(&own.saturating_add(lost.hundredths()).to_le_bytes());
        }
    }

    fn write_image(&mut self, header: &ImageHeader, indices: &[u8]) {
        let Frame {
            left,
            top,
            w,
            h,
            interlaced,
        } = header.frame;
        self.blocks.push(IMAGE);
        for value in [left, top, w, h] {
            self.blocks.extend_from_slice(&(value as u16).to_le_bytes());
        }
        let depth = bits_of(header.palette.len().max(2) - 1);
        let own_table = header.palette != self.global;
        let mut flags = if interlaced { INTERLACED } else { 0 };
        if own_table {
            flags |= HAS_TABLE | (depth - 1);
        }
        self.blocks.push(flags);
        if own_table {
            self.blocks.extend(header.palette.iter().flatten());
            let missing = (1 << depth) - header.palette.len();
            self.blocks.extend([0; 3].repeat(missing));
        }
        let largest = indices.iter().max().copied().unwrap_or(0);
        let code_size = bits_of(usize::from(largest)).max(depth).max(MIN_CODE_SIZE);
        self.blocks.push(code_size);
        write_ext_blocks(&mut self.blocks, &lzw_encode(indices, code_size));
        self.blocks.push(0);
    }
}

const fn bits_of(value: usize) -> u8 {
    (usize::BITS - value.leading_zeros()) as u8
}
