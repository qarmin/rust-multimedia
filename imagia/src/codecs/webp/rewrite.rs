//! A damaged WebP written back as a WebP: the bitstreams that are whole as they are stored, what can be read of the other frames of an animation as lossless ones.

use core::ops::Range;

use super::{
    Bitstream, Chunks, DecodeOptions, MAX_PARTITION_FLUSH_BYTES, decode_bitstream, frame_bounds, plausible_fourcc,
    push_chunk, riff, riff_sub_chunks, still_bitstream, u24,
};
use crate::{
    FillMode, Limits,
    codecs::{vp8l_enc, webp_lossy},
    prelude::*,
    repair::{FrameCounts, RewrittenFrames},
    report::separately,
};

const FILE_HEADER_LEN: usize = 12;
const CHUNK_HEADER_LEN: usize = 8;
const FRAME_HEADER_LEN: usize = 16;
const EXTENDED_LEN: usize = 10;
const ANIMATION_LEN: usize = 6;

const EXTENDED: [u8; 4] = *b"VP8X";
const ANIMATION: [u8; 4] = *b"ANIM";
const FRAME: [u8; 4] = *b"ANMF";
const ALPHA: [u8; 4] = *b"ALPH";
const LOSSY: [u8; 4] = *b"VP8 ";
const LOSSLESS: [u8; 4] = *b"VP8L";
const PROFILE: [u8; 4] = *b"ICCP";
const EXIF: [u8; 4] = *b"EXIF";
const XMP: [u8; 4] = *b"XMP ";
/// Chunks that are not part of another one, in the order in which a file has them.
const OUTER: [[u8; 4]; 9] = [EXTENDED, PROFILE, ANIMATION, FRAME, ALPHA, LOSSY, LOSSLESS, EXIF, XMP];

const HAS_ANIMATION: u8 = 0x02;
const HAS_XMP: u8 = 0x04;
const HAS_EXIF: u8 = 0x08;
const HAS_ALPHA: u8 = 0x10;
const HAS_PROFILE: u8 = 0x20;

const CHANNELS: usize = 4;
const MAX_DELAY: u32 = 0xFF_FFFF;

const START_CODE: [u8; 3] = [0x9D, 0x01, 0x2A];
const START_CODE_AT: usize = 3;
const LOSSLESS_SIGNATURE: u8 = 0x2F;

fn tag_at(bytes: &[u8], at: usize) -> Option<[u8; 4]> {
    bytes.get(at..at + 4)?.try_into().ok()
}

fn size_at(bytes: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(tag_at(bytes, at + 4)?) as usize)
}

/// Whether the bytes at `at` start a chunk of a WebP file and its data is of the kind that the name says.
fn is_outer_chunk(bytes: &[u8], at: usize) -> bool {
    let (Some(tag), Some(size)) = (tag_at(bytes, at), size_at(bytes, at)) else {
        return false;
    };
    let body = &bytes[at + CHUNK_HEADER_LEN..];
    match tag {
        EXTENDED => size == EXTENDED_LEN && body.len() >= EXTENDED_LEN,
        ANIMATION => size == ANIMATION_LEN && body.len() >= ANIMATION_LEN,
        FRAME => tag_at(body, FRAME_HEADER_LEN).is_some_and(|inner| matches!(inner, ALPHA | LOSSY | LOSSLESS)),
        LOSSY => body
            .get(START_CODE_AT..)
            .is_some_and(|rest| rest.starts_with(&START_CODE)),
        LOSSLESS => body.first() == Some(&LOSSLESS_SIGNATURE),
        ALPHA | PROFILE | EXIF | XMP => size <= body.len(),
        _ => false,
    }
}

fn next_outer_chunk(bytes: &[u8], from: usize) -> Option<usize> {
    (from..bytes.len().saturating_sub(CHUNK_HEADER_LEN)).find(|&at| is_outer_chunk(bytes, at))
}

/// The file behind a lost header: a new one in front of the first chunk that is still there.
pub(crate) fn headless(bytes: &[u8]) -> Option<Vec<u8>> {
    Some(riff(&bytes[next_outer_chunk(bytes, 0)?..]))
}

struct Chunk {
    tag: [u8; 4],
    body: Range<usize>,
}

/// The chunks of a file, also behind damaged sizes and names, and whether nothing is lost between them.
fn outer_chunks(bytes: &[u8]) -> (Vec<Chunk>, bool) {
    let len = bytes.len();
    let end = size_at(bytes, 0).map_or(len, |size| size.saturating_add(CHUNK_HEADER_LEN));
    let (mut chunks, mut is_gapless) = (Vec::new(), end <= len);
    let mut at = FILE_HEADER_LEN;
    while at != end
        && let (Some(tag), Some(size)) = (tag_at(bytes, at), size_at(bytes, at))
    {
        let start = at + CHUNK_HEADER_LEN;
        let next = start.saturating_add(size).saturating_add(size & 1);
        // a writer may forget the padding of the last chunk
        let is_followed = start.saturating_add(size) <= len
            && (next == end
                || next >= len
                || is_outer_chunk(bytes, next)
                || tag_at(bytes, next).is_some_and(|tag| plausible_fourcc(&tag) && !OUTER.contains(&tag)));
        let has_wrong_size = matches!(tag, EXTENDED | ANIMATION) && !is_outer_chunk(bytes, at);
        if is_followed && !has_wrong_size && plausible_fourcc(&tag) {
            if OUTER.contains(&tag) {
                let body = start..start + size;
                chunks.push(Chunk { tag, body });
            }
            at = next;
            continue;
        }
        is_gapless = false;
        let mut found = next_outer_chunk(bytes, start);
        if is_outer_chunk(bytes, at) {
            while tag == FRAME
                && let Some(inner) = found
                && matches!(tag_at(bytes, inner), Some(ALPHA | LOSSY | LOSSLESS))
            {
                found = next_outer_chunk(bytes, inner + CHUNK_HEADER_LEN);
            }
            let body = start..found.unwrap_or(len).min(start.saturating_add(size));
            chunks.push(Chunk { tag, body });
        }
        match found {
            Some(found) => at = found,
            None => break,
        }
    }
    (chunks, is_gapless)
}

/// The file without wrong bits that were found in its lossy pictures, and whether no other bits could have been the wrong ones; `None` when
/// there are none.
pub(crate) fn corrected(bytes: &[u8], limits: &Limits) -> Option<(Vec<u8>, bool)> {
    let options = DecodeOptions {
        limits: *limits,
        strict: true,
        ..DecodeOptions::default()
    };
    let mut fixed = None::<Vec<u8>>;
    let mut is_certain = true;
    for chunk in outer_chunks(bytes).0 {
        let frame = &bytes[chunk.body.clone()];
        let picture = match chunk.tag {
            LOSSY => chunk.body,
            FRAME => {
                let Some(found) = lossy_part(frame) else { continue };
                chunk.body.start + found.start..chunk.body.start + found.end
            }
            _ => continue,
        };
        let data = &bytes[picture.clone()];
        if stated_size(LOSSY, data).is_none() || decode_bitstream(LOSSY, data, None, &options, true).is_ok() {
            continue;
        }
        if let Some(right) = webp_lossy::corrected::corrected(data, MAX_PARTITION_FLUSH_BYTES) {
            fixed.get_or_insert_with(|| bytes.to_vec())[picture].copy_from_slice(&right.data);
            is_certain &= right.is_certain;
        }
    }
    Some((fixed?, is_certain))
}

/// Where the lossy bitstream of a frame is in it.
fn lossy_part(frame: &[u8]) -> Option<Range<usize>> {
    let inner = riff_sub_chunks(frame.get(FRAME_HEADER_LEN..)?);
    let data = inner.iter().find(|chunk| chunk.0 == LOSSY)?.1;
    let start = data.as_ptr().addr() - frame.as_ptr().addr();
    Some(start..start + data.len())
}

/// The place, time and flags of a frame as they are in front of its bitstream.
struct FrameHeader {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    delay: u32,
    flags: u8,
}

impl FrameHeader {
    fn new(b: &[u8]) -> Self {
        Self {
            x: u24(b) as usize * 2,
            y: u24(&b[3..]) as usize * 2,
            width: u24(&b[6..]) as usize + 1,
            height: u24(&b[9..]) as usize + 1,
            delay: u24(&b[12..]),
            flags: b[15],
        }
    }

    const fn fits(&self, (width, height): (usize, usize)) -> bool {
        self.x + self.width <= width && self.y + self.height <= height
    }

    fn write(&self, out: &mut Vec<u8>) {
        for value in [self.x / 2, self.y / 2, self.width - 1, self.height - 1] {
            out.extend_from_slice(&(value as u32).to_le_bytes()[..3]);
        }
        out.extend_from_slice(&self.delay.to_le_bytes()[..3]);
        out.push(self.flags);
    }
}

fn frame_bitstream(body: &[u8], options: &DecodeOptions) -> Option<Bitstream> {
    let inner = riff_sub_chunks(body.get(FRAME_HEADER_LEN..)?);
    let find = |tag: [u8; 4]| inner.iter().find(|chunk| chunk.0 == tag).map(|chunk| chunk.1);
    let decoded = match find(LOSSLESS) {
        Some(data) => decode_bitstream(LOSSLESS, data, None, options, false),
        None => decode_bitstream(LOSSY, find(LOSSY)?, find(ALPHA), options, false),
    };
    decoded.ok()
}

struct Rewriter {
    canvas: (usize, usize),
    fill: FillMode,
    limits: Limits,
    /// Pixels that may still be encoded again.
    pixels_left: u64,
    /// Bodies of the frames that stay.
    out: Vec<Vec<u8>>,
    has_alpha: bool,
    frames: FrameCounts,
}

impl Rewriter {
    fn options(&self, partial: bool) -> DecodeOptions {
        DecodeOptions {
            limits: self.limits,
            partial,
            strict: !partial,
            ..DecodeOptions::default()
        }
    }

    fn add(&mut self, body: &[u8]) {
        let whole = frame_bitstream(body, &self.options(false)).filter(|picture| {
            let header = FrameHeader::new(body);
            header.fits(self.canvas)
                && (header.width, header.height) == (picture.width as usize, picture.height as usize)
        });
        if let Some(picture) = whole {
            self.has_alpha |= picture.has_alpha;
            self.out.push(body.to_vec());
            self.frames.whole += 1;
        } else if let Some(body) = self.read_again(body) {
            self.out.push(body);
            self.frames.damaged += 1;
        } else {
            self.frames.lost += 1;
            if let (Some(last), Some(lost)) = (self.out.last_mut(), body.get(..FRAME_HEADER_LEN)) {
                let mut header = FrameHeader::new(last);
                let lost = FrameHeader::new(lost);
                // the header of a lost frame is only believed when its place is possible
                if lost.fits(self.canvas) {
                    header.delay = (header.delay + lost.delay).min(MAX_DELAY);
                    let mut fixed = Vec::with_capacity(last.len());
                    header.write(&mut fixed);
                    last[..FRAME_HEADER_LEN].copy_from_slice(&fixed);
                }
            }
        }
    }

    /// The rows of a damaged frame that can be read; the first one, which has no other below it, is filled up.
    fn read_again(&mut self, body: &[u8]) -> Option<Vec<u8>> {
        let options = self.options(true);
        let (picture, extent) = separately(|| frame_bitstream(body, &options));
        let mut picture = picture?;
        let (width, height) = (picture.width as usize, picture.height as usize);
        self.pixels_left = self.pixels_left.checked_sub((width * height) as u64)?;
        let rows = extent.map_or(height, |extent| extent.valid_rows.min(height));
        if rows == 0 || width > self.canvas.0 || height > self.canvas.1 {
            return None;
        }
        let mut header = FrameHeader::new(body);
        if (header.width, header.height) != (width, height) || !header.fits(self.canvas) {
            header.x = header.x.min(self.canvas.0 - width) & !1;
            header.y = header.y.min(self.canvas.1 - height) & !1;
            header.delay = self
                .out
                .last()
                .map_or(header.delay, |last| FrameHeader::new(last).delay);
        }
        if self.out.is_empty() && self.fill != FillMode::Transparent {
            self.fill_rows(&mut picture.rgba, rows, width);
        } else {
            picture.rgba.truncate(rows * width * CHANNELS);
        }
        (header.width, header.height) = (width, picture.rgba.len() / CHANNELS / width);
        let pixels: Vec<u32> = picture
            .rgba
            .as_chunks::<CHANNELS>()
            .0
            .iter()
            .map(|&[r, g, b, a]| u32::from_be_bytes([a, r, g, b]))
            .collect();
        self.has_alpha |= picture.has_alpha;
        let mut out = Vec::new();
        header.write(&mut out);
        let data = vp8l_enc::encode(width, header.height, &pixels, picture.has_alpha, 1, false);
        push_chunk(&mut out, LOSSLESS, &data);
        Some(out)
    }

    fn fill_rows(&self, rgba: &mut [u8], rows: usize, width: usize) {
        let row = width * CHANNELS;
        let pixel = match self.fill {
            FillMode::Gray => [128, 128, 128, 255],
            _ => [0, 0, 0, 255],
        };
        let (read, missing) = rgba.split_at_mut(rows * row);
        for out in missing.chunks_exact_mut(row) {
            if self.fill == FillMode::PreviousRow {
                out.copy_from_slice(&read[read.len() - row..]);
            } else {
                out.as_chunks_mut::<CHANNELS>().0.fill(pixel);
            }
        }
    }
}

/// The parts of the file that were found as a new file; `None` when that has no picture, or only one that is damaged.
pub(crate) fn rewrite(bytes: &[u8], fill: FillMode, limits: &Limits) -> Option<RewrittenFrames> {
    let (chunks, mut is_gapless) = outer_chunks(bytes);
    let find = |tag: [u8; 4]| chunks.iter().find(|chunk| chunk.tag == tag);
    let body = |tag: [u8; 4]| find(tag).map(|chunk| &bytes[chunk.body.clone()]);
    let extended = body(EXTENDED).and_then(|body| body.get(..EXTENDED_LEN));
    let is_animated = find(FRAME).is_some();
    let mut out = Vec::new();
    let (canvas, has_alpha, frames, pictures) = if is_animated {
        let bodies: Vec<&[u8]> = (chunks.iter().filter(|chunk| chunk.tag == FRAME))
            .map(|chunk| &bytes[chunk.body.clone()])
            .collect();
        let mut rewriter = Rewriter {
            canvas: canvas_of(extended, &bodies, limits)?,
            fill,
            limits: *limits,
            pixels_left: limits.max_bytes,
            out: Vec::new(),
            has_alpha: false,
            frames: FrameCounts::default(),
        };
        for body in bodies {
            rewriter.add(body);
        }
        let mut pictures = Vec::new();
        for body in &rewriter.out {
            push_chunk(&mut pictures, FRAME, body);
        }
        (rewriter.canvas, rewriter.has_alpha, rewriter.frames, pictures)
    } else {
        let options = DecodeOptions {
            limits: *limits,
            strict: true,
            ..DecodeOptions::default()
        };
        let known: Chunks = (chunks.iter())
            .map(|chunk| (chunk.tag, &bytes[chunk.body.clone()]))
            .collect();
        let picture = still_bitstream(&known, &options, false).ok()?;
        let mut pictures = Vec::new();
        if let Some(data) = body(LOSSLESS) {
            push_chunk(&mut pictures, LOSSLESS, data);
        } else {
            if let Some(data) = body(ALPHA) {
                push_chunk(&mut pictures, ALPHA, data);
            }
            push_chunk(&mut pictures, LOSSY, body(LOSSY)?);
        }
        let canvas = (picture.width as usize, picture.height as usize);
        (
            canvas,
            picture.has_alpha,
            FrameCounts {
                whole: 1,
                ..FrameCounts::default()
            },
            pictures,
        )
    };
    // without these a reader shows one frame, or not all of them
    let is_announced = extended.is_some_and(|head| head[0] & HAS_ANIMATION != 0 && stated_canvas(head) == canvas);
    is_gapless &= !is_animated || is_announced;
    if frames.written() == 0 {
        return None;
    }
    let mut flags = extended.map_or(0, |head| head[0] & HAS_ALPHA);
    for (is_set, flag) in [
        (has_alpha, HAS_ALPHA),
        (is_animated, HAS_ANIMATION),
        (find(PROFILE).is_some(), HAS_PROFILE),
        (find(EXIF).is_some(), HAS_EXIF),
        (find(XMP).is_some(), HAS_XMP),
    ] {
        flags |= if is_set { flag } else { 0 };
    }
    if extended.is_some() || flags & !HAS_ALPHA != 0 || find(ALPHA).is_some() {
        let mut head = vec![flags, 0, 0, 0];
        for side in <[usize; 2]>::from(canvas) {
            head.extend_from_slice(&(side as u32 - 1).to_le_bytes()[..3]);
        }
        push_chunk(&mut out, EXTENDED, &head);
    }
    if let Some(profile) = body(PROFILE) {
        push_chunk(&mut out, PROFILE, profile);
    }
    if is_animated {
        let animation = body(ANIMATION).and_then(|body| body.get(..ANIMATION_LEN));
        push_chunk(&mut out, ANIMATION, animation.unwrap_or(&[0; ANIMATION_LEN]));
    }
    out.extend_from_slice(&pictures);
    for tag in [EXIF, XMP] {
        if let Some(data) = body(tag) {
            push_chunk(&mut out, tag, data);
        }
    }
    Some(RewrittenFrames {
        bytes: riff(&out),
        frames,
        is_gapless,
        is_animation: is_animated,
    })
}

/// The size in the header, or a larger one when a frame that is whole does not fit in it.
fn canvas_of(extended: Option<&[u8]>, bodies: &[&[u8]], limits: &Limits) -> Option<(usize, usize)> {
    let options = DecodeOptions {
        limits: *limits,
        ..DecodeOptions::default()
    };
    let is_known = |body: &&[u8]| {
        let inner = body.get(FRAME_HEADER_LEN..).map(riff_sub_chunks).unwrap_or_default();
        let size = inner.iter().find_map(|&(tag, data)| stated_size(tag, data));
        size.is_some_and(|size| {
            let header = FrameHeader::new(body);
            (header.width, header.height) == size
        })
    };
    let known: Vec<&[u8]> = bodies.iter().copied().filter(|body| is_known(body)).collect();
    let bounds = frame_bounds(&known, &options);
    let stated = extended.map_or((1, 1), stated_canvas);
    let canvas = (stated.0.max(bounds.0), stated.1.max(bounds.1));
    if limits.check(canvas.0 as u32, canvas.1 as u32, CHANNELS, 1).is_ok() {
        return Some(canvas);
    }
    limits.check(bounds.0 as u32, bounds.1 as u32, CHANNELS, 1).ok()?;
    Some(bounds)
}

fn stated_canvas(head: &[u8]) -> (usize, usize) {
    (u24(&head[4..]) as usize + 1, u24(&head[7..]) as usize + 1)
}

/// The size of a picture in the header of its bitstream.
fn stated_size(tag: [u8; 4], data: &[u8]) -> Option<(usize, usize)> {
    const SIDE_MASK: u32 = 0x3FFF;
    const LOSSY_SIZE_AT: usize = 6;
    match tag {
        LOSSLESS if data.first() == Some(&LOSSLESS_SIGNATURE) => {
            let bits = u32::from_le_bytes(tag_at(data, 1)?);
            Some(((bits & SIDE_MASK) as usize + 1, ((bits >> 14) & SIDE_MASK) as usize + 1))
        }
        LOSSY if data.get(START_CODE_AT..)?.starts_with(&START_CODE) => {
            let bits = u32::from_le_bytes(tag_at(data, LOSSY_SIZE_AT)?);
            Some(((bits & SIDE_MASK) as usize, ((bits >> 16) & SIDE_MASK) as usize))
        }
        _ => None,
    }
}
