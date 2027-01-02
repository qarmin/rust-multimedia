//! GIF files whose signature and screen descriptor are lost: their frames say where they are, and the global colour table is right in front of the first block.

use super::{
    EXTENSION, Reader, SIGNATURE_LEN,
    repair::{CODE_SIZES, HAS_TABLE, TABLE_SIZE},
};
use crate::prelude::*;

const SIGNATURE: &[u8; SIGNATURE_LEN] = b"GIF89a";
const MOST_SIDE: usize = u16::MAX as usize;
/// How far in front of the first image its extensions are looked for.
const EXTENSIONS_REACH: usize = 4096;
/// Attempts at images that only look like one.
const MOST_FAILURES: usize = 64;
/// Labels of the extensions: plain text, control, comment and application.
const LABELS: [u8; 4] = [0x01, 0xF9, 0xFE, 0xFF];

/// The file with a new header; `None` without an image that can be read to its end.
pub(crate) fn headless(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut r = Reader::new(bytes, true);
    r.at = 0;
    let (mut first, mut depth, mut screen) = (None, None, (0, 0));
    let (mut from, mut failures) = (0, 0);
    while failures < MOST_FAILURES && r.find_image(from, (MOST_SIDE, MOST_SIDE)).is_some() {
        let start = r.at;
        let mut image = Reader::new(bytes, false);
        image.at = start + 1;
        let Some((frame_end, own_table, code_size)) = whole_image(&mut image) else {
            from = start + 1;
            failures += 1;
            continue;
        };
        first.get_or_insert(start);
        screen = (screen.0.max(frame_end.0), screen.1.max(frame_end.1));
        if !own_table && depth.is_none() {
            depth = Some(code_size);
        }
        from = image.at;
    }
    let first_block = first_block(bytes, first?);
    let mut out = SIGNATURE.to_vec();
    for side in <[usize; 2]>::from(screen) {
        out.extend_from_slice(&(side as u16).to_le_bytes());
    }
    let size = depth.map(|depth| (depth - 1) & TABLE_SIZE);
    out.extend_from_slice(&[size.map_or(0, |size| HAS_TABLE | size), 0, 0]);
    if let Some(size) = size {
        let len = 3_usize << (size + 1);
        let stored = &bytes[first_block.saturating_sub(len)..first_block];
        out.resize(out.len() + len - stored.len(), 0);
        out.extend_from_slice(stored);
    }
    out.extend_from_slice(&bytes[first_block..]);
    Some(out)
}

/// The right and lower edge of an image, whether it has its own colours, and its code size, which is the depth of its colours.
fn whole_image(r: &mut Reader) -> Option<((usize, usize), bool, u8)> {
    let mut header = r.image_header((MOST_SIDE, MOST_SIDE), &[]).ok()?;
    let frame = header.frame;
    crate::Limits::default()
        .check(frame.w as u32, frame.h as u32, 1, 1)
        .ok()?;
    let code_size = r.u8().ok().filter(|size| CODE_SIZES.contains(size))?;
    r.indices(code_size, &mut header, (MOST_SIDE, MOST_SIDE)).ok()?;
    let edge = (frame.left + frame.w, frame.top + frame.h);
    (edge.0 <= MOST_SIDE && edge.1 <= MOST_SIDE).then_some((edge, header.flags & HAS_TABLE != 0, code_size))
}

/// Where the extensions in front of the image at `image` start.
fn first_block(bytes: &[u8], image: usize) -> usize {
    let leads_to_image = |start: usize| {
        let mut r = Reader::new(&bytes[..image], false);
        r.at = start;
        while r.at < image {
            let is_extension =
                r.u8().is_ok_and(|byte| byte == EXTENSION) && r.u8().is_ok_and(|label| LABELS.contains(&label));
            if !is_extension || r.blocks().is_err() {
                return false;
            }
        }
        true
    };
    (image.saturating_sub(EXTENSIONS_REACH)..image)
        .find(|&start| leads_to_image(start))
        .unwrap_or(image)
}
