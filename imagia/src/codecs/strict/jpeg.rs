use super::broken;
use crate::{Error, Result, prelude::*};

/// What fills up a file or ends a text transfer.
const PADDING: [u8; 5] = [0, 0xFF, b'\r', b'\n', b' '];
const FILM_BOX: &[u8] = b"ftyp";
const CANON_VRD: &[u8] = b"CANON OPTIONAL DATA\0";
const SAMSUNG_TRAILER: &[u8] = b"SEFT";

/// Walks the markers: the entropy-coded data of every scan ends at a marker and the last one is EOI; bytes after EOI are reported unless they belong to the file ([`rest_after`]).
#[allow(dead_code, reason = "unused when only JPEG-LS is enabled")]
pub(super) fn check(bytes: &[u8]) -> Result<()> {
    anomalies(bytes).into_iter().next().map_or(Ok(()), Err)
}

/// JPEG-LS stuffs a zero bit after `FF` instead of a zero byte, so a byte below `0x80` after `FF` is entropy-coded data.
#[cfg(feature = "jpeg-ls")]
pub(super) fn check_jpeg_ls(bytes: &[u8]) -> Result<()> {
    walk(bytes, Stuffing::Bit).into_iter().next().map_or(Ok(()), Err)
}

#[derive(Clone, Copy, PartialEq)]
#[allow(dead_code, reason = "unused when only JPEG-LS is enabled")]
enum Stuffing {
    Byte,
    Bit,
}

/// A bad restart count of a scan does not stop the walk, so every scan is listed; a structural error ends the list.
#[allow(dead_code, reason = "unused when only JPEG-LS is enabled")]
pub(super) fn anomalies(bytes: &[u8]) -> Vec<Error> {
    walk(bytes, Stuffing::Byte)
}

fn walk(bytes: &[u8], stuffing: Stuffing) -> Vec<Error> {
    let (mut found, end) = picture(bytes, stuffing);
    if let Some(end) = end {
        found.extend(rest_after(&bytes[end..]));
    }
    found
}

/// Phones and cameras put more behind the picture: gain maps, depth maps and previews as further JPEG files (listed by the MPF index), a film (motion photos) or blocks of their own. Unknown data is reported, padding is not.
fn rest_after(mut rest: &[u8]) -> Option<Error> {
    loop {
        rest = &rest[rest.iter().take_while(|&&byte| byte == 0).count()..];
        if rest.iter().all(|byte| PADDING.contains(byte)) || belongs_to_the_file(rest) {
            return None;
        }
        if !rest.starts_with(&[0xFF, 0xD8, 0xFF]) {
            return Some(broken("jpeg", "data after EOI").with_kind(crate::ErrorKind::TrailingData));
        }
        let (_, Some(end)) = picture(rest, Stuffing::Byte) else {
            return Some(
                broken("jpeg", "cut or damaged picture behind the first one").with_kind(crate::ErrorKind::Truncated),
            );
        };
        rest = &rest[end..];
    }
}

/// `rest` starts behind the zeros, which may be the first bytes of a box length.
fn belongs_to_the_file(rest: &[u8]) -> bool {
    let film = &rest[..rest.len().min(2 * FILM_BOX.len())];
    film.windows(FILM_BOX.len()).any(|name| name == FILM_BOX)
        || rest.starts_with(CANON_VRD)
        || rest.ends_with(SAMSUNG_TRAILER)
}

/// What the markers of the picture at the start of `bytes` show, and where it ends; no end when the walk had to stop.
fn picture(bytes: &[u8], stuffing: Stuffing) -> (Vec<Error>, Option<usize>) {
    let mut found = Vec::new();
    let bad = |m: &str| broken("jpeg", m);
    if !bytes.starts_with(&[0xFF, 0xD8]) {
        return (vec![bad("no SOI marker")], None);
    }
    let mut at = 2;
    let mut frame: Option<Frame> = None;
    let mut interval = 0usize;
    loop {
        while bytes.get(at) == Some(&0xFF) && bytes.get(at + 1) == Some(&0xFF) {
            at += 1;
        }
        if bytes.get(at) != Some(&0xFF) || at + 1 >= bytes.len() {
            let error = if at >= bytes.len() || at + 1 >= bytes.len() {
                bad("missing EOI marker").with_kind(crate::ErrorKind::Truncated)
            } else {
                bad("garbage between markers")
            };
            found.push(error);
            return (found, None);
        }
        let marker = bytes[at + 1];
        at += 2;
        match marker {
            0xD9 => {
                return (found, Some(at));
            }
            0x01 | 0xD0..=0xD8 => {}
            _ => {
                let Some(len) = bytes.get(at..at + 2) else {
                    found.push(bad("truncated segment").with_kind(crate::ErrorKind::Truncated));
                    return (found, None);
                };
                let len = usize::from(u16::from_be_bytes([len[0], len[1]]));
                if len < 2 || at + len > bytes.len() {
                    found.push(bad("truncated segment").with_kind(crate::ErrorKind::Truncated));
                    return (found, None);
                }
                let segment = &bytes[at + 2..at + len];
                match marker {
                    0xC0 | 0xC1 | 0xC2 | 0xC9 | 0xCA => frame = Frame::parse(segment),
                    0xDD if segment.len() >= 2 => interval = usize::from(u16::from_be_bytes([segment[0], segment[1]])),
                    _ => {}
                }
                at += len;
                if marker == 0xDA {
                    let Some((end, restarts)) = scan_end(bytes, at, stuffing) else {
                        found.push(bad("restart markers out of sequence"));
                        return (found, None);
                    };
                    let expected = frame.as_ref().and_then(|f| f.restarts(segment, interval));
                    if expected.is_some_and(|e| e != restarts) {
                        found.push(bad("restart marker count does not match the restart interval"));
                    }
                    at = end;
                }
            }
        }
    }
}

struct Frame {
    width: usize,
    height: usize,
    components: Vec<(u8, usize, usize)>,
}

impl Frame {
    fn parse(segment: &[u8]) -> Option<Self> {
        let count = usize::from(*segment.get(5)?);
        let height = usize::from(u16::from_be_bytes([segment[1], segment[2]]));
        let width = usize::from(u16::from_be_bytes([segment[3], segment[4]]));
        let mut components = Vec::new();
        for c in segment.get(6..6 + 3 * count)?.as_chunks::<3>().0 {
            let (h, v) = (usize::from(c[1] >> 4), usize::from(c[1] & 15));
            if h == 0 || v == 0 {
                return None;
            }
            components.push((c[0], h, v));
        }
        (width > 0 && height > 0 && !components.is_empty()).then_some(Self {
            width,
            height,
            components,
        })
    }

    /// Restart markers a complete scan holds; `None` when the layout is unclear.
    fn restarts(&self, scan: &[u8], interval: usize) -> Option<usize> {
        if interval == 0 {
            return Some(0);
        }
        let count = usize::from(*scan.first()?);
        let h_max = self.components.iter().map(|c| c.1).max()?;
        let v_max = self.components.iter().map(|c| c.2).max()?;
        let units = if count == 1 {
            let id = *scan.get(1)?;
            let &(_, h, v) = self.components.iter().find(|c| c.0 == id)?;
            (self.width * h).div_ceil(h_max).div_ceil(8) * (self.height * v).div_ceil(v_max).div_ceil(8)
        } else {
            self.width.div_ceil(8 * h_max) * self.height.div_ceil(8 * v_max)
        };
        Some(units.div_ceil(interval) - 1)
    }
}

/// End of the entropy-coded data at `at` and the count of restart markers between intervals; one after the last interval is not counted, encoders in Samsung phones write it. `None` when the markers do not count 0 to 7 in order.
fn scan_end(bytes: &[u8], mut at: usize, stuffing: Stuffing) -> Option<(usize, usize)> {
    let mut expected = 0u8;
    let mut restarts = 0usize;
    let mut after_restart = None;
    while let Some(&b) = bytes.get(at) {
        if b == 0xFF {
            match bytes.get(at + 1) {
                Some(0x00) => at += 2,
                Some(&next) if stuffing == Stuffing::Bit && next < 0x80 => at += 2,
                Some(&m @ 0xD0..=0xD7) => {
                    if m - 0xD0 != expected {
                        return None;
                    }
                    expected = (expected + 1) % 8;
                    restarts += 1;
                    at += 2;
                    after_restart = Some(at);
                }
                _ => return Some((at, restarts - usize::from(after_restart == Some(at)))),
            }
        } else {
            at += 1;
        }
    }
    Some((at, restarts))
}
