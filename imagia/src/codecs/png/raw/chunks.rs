//! Which chunks of a damaged file can be written into a new one.

use super::{super::text, NOT_COPIED, RawChunk, RawColor};
use crate::prelude::*;

/// Chunks that may be there more than once.
const REPEATED: [[u8; 4]; 4] = [*b"tEXt", *b"zTXt", *b"iTXt", *b"sPLT"];
const PALETTE: [u8; 4] = *b"PLTE";

/// The chunks without those that a strict reader refuses: with a content that does not fit their kind, there twice, or of a kind that
/// nobody knows but that claims to be needed.
pub(super) fn sound(chunks: &[RawChunk], color: RawColor, depth: u8) -> Vec<&RawChunk> {
    let mut kept: Vec<&RawChunk> = Vec::new();
    let mut entries = 0;
    for chunk in chunks {
        let is_there = kept.iter().any(|other| other.kind == chunk.kind) && !REPEATED.contains(&chunk.kind);
        if !is_there && is_sound(chunk, color, depth, entries) {
            if chunk.kind == PALETTE {
                entries = chunk.data.len() / 3;
            }
            kept.push(chunk);
        }
    }
    kept
}

fn is_sound(chunk: &RawChunk, color: RawColor, depth: u8, entries: usize) -> bool {
    let length = chunk.data.len();
    let is_gray = matches!(color, RawColor::Gray | RawColor::GrayAlpha);
    match &chunk.kind {
        kind if NOT_COPIED.contains(kind) => false,
        b"PLTE" => {
            let most = if color == RawColor::Indexed { 1 << depth } else { 256 };
            !is_gray && length.is_multiple_of(3) && (1..=most).contains(&(length / 3))
        }
        b"tRNS" => match color {
            RawColor::Gray => length == 2,
            RawColor::Rgb => length == 6,
            RawColor::Indexed => (1..=entries).contains(&length),
            RawColor::GrayAlpha | RawColor::Rgba => false,
        },
        b"bKGD" => match color {
            RawColor::Gray | RawColor::GrayAlpha => length == 2,
            RawColor::Rgb | RawColor::Rgba => length == 6,
            RawColor::Indexed => length == 1 && chunk.data.iter().all(|&entry| usize::from(entry) < entries),
        },
        b"sBIT" => {
            let samples = if color == RawColor::Indexed { 3 } else { color.samples() };
            let most = if color == RawColor::Indexed { 8 } else { depth };
            length == samples && chunk.data.iter().all(|bits| (1..=most).contains(bits))
        }
        b"hIST" => entries > 0 && length == entries * 2,
        b"gAMA" => length == 4 && chunk.data.iter().any(|&byte| byte != 0),
        b"cHRM" => length == 32,
        b"sRGB" => matches!(chunk.data[..], [0..=3]),
        b"cICP" | b"gIFg" => length == 4,
        b"mDCV" => length == 24,
        b"cLLI" => length == 8,
        b"pHYs" | b"oFFs" => length == 9,
        b"tIME" => length == 7,
        b"iCCP" => text::is_profile(&chunk.data),
        b"eXIf" => chunk.data.starts_with(b"II*\0") || chunk.data.starts_with(b"MM\0*"),
        b"tEXt" | b"zTXt" | b"iTXt" => text::is_sound(chunk.kind, &chunk.data),
        // the case of the first letter tells whether a reader can do without it, that of the third one is reserved
        [first, second, third, fourth] => {
            first.is_ascii_lowercase()
                && second.is_ascii_alphabetic()
                && third.is_ascii_uppercase()
                && fourth.is_ascii_alphabetic()
        }
    }
}
