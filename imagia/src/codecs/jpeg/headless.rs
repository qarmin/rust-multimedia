//! JPEG files whose first bytes are lost: every segment in front of the scan tells its length, so they are found by following each other.

use crate::prelude::*;

const SOF: core::ops::RangeInclusive<u8> = 0xC0..=0xCF;
const NOT_SOF: [u8; 3] = [0xC4, 0xC8, 0xCC];
const SOS: u8 = 0xDA;
/// How far into the file the segments are searched; an EXIF block with its preview ends before.
const SEARCHED: usize = 1 << 18;

/// The pictures tried: a preview comes with a header of its own.
const MOST_HEADERS: usize = 4;

/// The start of the scan to which the segments from `at` on lead, when one of them tells the size of the picture.
fn scan_behind(bytes: &[u8], mut at: usize) -> Option<usize> {
    let mut has_frame = false;
    while let Some(&[0xFF, marker, high, low]) = bytes.get(at..at + 4) {
        match marker {
            SOS => return has_frame.then_some(at),
            0xC0..=0xCF | 0xDB..=0xDF | 0xE0..=0xFE => {}
            _ => return None,
        }
        has_frame |= SOF.contains(&marker) && !NOT_SOF.contains(&marker);
        at += 2 + usize::from(u16::from_be_bytes([high, low])).max(2);
    }
    None
}

/// The file with a new start in front of the first segment that is left, for every header in it.
pub(crate) fn headless(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut files = Vec::new();
    let mut from = 0;
    while files.len() < MOST_HEADERS {
        let found = (from..bytes.len().min(SEARCHED))
            .filter(|&at| bytes[at] == 0xFF)
            .find_map(|at| Some((at, scan_behind(bytes, at)?)));
        let Some((at, scan)) = found else { break };
        let mut file = Vec::with_capacity(bytes.len() - at + 2);
        file.extend_from_slice(&[0xFF, 0xD8]);
        file.extend_from_slice(&bytes[at..]);
        files.push(file);
        from = scan;
    }
    files
}
