//! Where boxes begin and end when one of them has a wrong size.

use super::{
    super::boxes::{FourCc, HEADER, be32},
    Damage, is_printable,
    names::{FILE, Level, is_full, is_structure, legal},
};

const LARGE_HEADER: usize = 16;

#[derive(Debug, Clone, Copy)]
struct Header {
    name: FourCc,
    /// Where the content begins.
    start: usize,
    end: usize,
}

/// `None` when the box would not fit into the region.
fn header(region: &[u8], at: usize) -> Option<Header> {
    let rest = region.get(at..)?;
    let name = *rest.get(4..)?.first_chunk()?;
    let (front, size) = match be32(rest, 0)? {
        0 => (HEADER, rest.len()),
        1 => {
            let size = u64::from_be_bytes(*rest.get(HEADER..)?.first_chunk()?);
            (LARGE_HEADER, usize::try_from(size).ok()?)
        }
        size => (HEADER, size as usize),
    };
    (front..=rest.len()).contains(&size).then(|| Header {
        name,
        start: at + front,
        end: at + size,
    })
}

/// Whether nothing but zeros follows, as `QuickTime` ends some lists.
fn is_end(region: &[u8], at: usize) -> bool {
    region.get(at..).unwrap_or_default().iter().all(|&byte| byte == 0)
}

/// Whether the sizes lead from box to box right to the end.
pub(super) fn tiles(region: &[u8]) -> bool {
    let mut at = 0;
    while !is_end(region, at) {
        let Some(found) = header(region, at) else { return false };
        // zeros in a table would be a box up to the end
        if be32(region, at) == Some(0) && !is_printable(found.name) {
            return false;
        }
        at = found.end;
    }
    at > 0
}

/// Bytes of the content of a movie box at the start of `behind`: those that its size tells, unless its boxes go on until another
/// one of the file or stop before.
pub(super) fn length_of_movie(behind: &[u8], told: usize) -> usize {
    let mut at = 0;
    loop {
        if at == told {
            return told;
        }
        if at > 0 && at == behind.len() {
            return at;
        }
        match header(behind, at) {
            Some(found) if legal(Level::Movie).contains(&found.name) => at = found.end,
            Some(found) if at > 0 && FILE.contains(&found.name) => return at,
            _ => return told,
        }
    }
}

/// Finds the boxes of a region.
struct Splitter<'r> {
    level: Level,
    region: &'r [u8],
    /// Whether good boxes follow each other from a place to the end; made when it is needed first.
    reaches_end: Vec<bool>,
}

impl Splitter<'_> {
    fn is_legal(&self, name: FourCc) -> bool {
        legal(self.level).contains(&name)
    }

    /// Whether a box or the end is at the place.
    fn is_place(&self, at: usize) -> bool {
        if at + HEADER > self.region.len() {
            return is_end(self.region, at);
        }
        let name = self.region.get(at + 4..).and_then(|rest| rest.first_chunk());
        // its own size may be the wrong one
        if name.is_some_and(|&name| self.is_legal(name)) {
            return true;
        }
        // zeros in a table would be a box up to the end
        let is_open = be32(self.region.get(at..).unwrap_or_default(), 0) == Some(0);
        let Some(found) = header(self.region, at).filter(|_| !is_open) else {
            return false;
        };
        let is_followed = || {
            let next = header(self.region, found.end);
            found.end == self.region.len() || next.is_some_and(|next| self.is_legal(next.name))
        };
        !is_structure(found.name) && is_followed()
    }

    /// The next place behind a box of unknown size.
    fn next_place(&mut self, from: usize) -> usize {
        let length = self.region.len();
        if self.reaches_end.is_empty() {
            self.reaches_end = vec![false; length + 1];
            if let Some(last) = self.reaches_end.last_mut() {
                *last = true;
            }
            for at in (0..length).rev() {
                let found = header(self.region, at).filter(|found| self.is_legal(found.name));
                let reaches = found.is_some_and(|found| self.reaches_end.get(found.end) == Some(&true));
                if let Some(place) = self.reaches_end.get_mut(at) {
                    *place = reaches;
                }
            }
        }
        let certain = (from..length).find(|&at| self.reaches_end.get(at) == Some(&true));
        let is_likely = |&at: &usize| {
            let found = header(self.region, at).filter(|found| self.is_legal(found.name));
            found.is_some_and(|found| self.is_place(found.end))
        };
        certain.or_else(|| (from..length).find(is_likely)).unwrap_or(length)
    }
}

/// Names and contents of the boxes in a region.
pub(super) fn split<'a>(level: Level, region: &'a [u8], damage: &mut Damage) -> Vec<(FourCc, &'a [u8])> {
    let mut boxes = Vec::new();
    let mut splitter = Splitter {
        level,
        region,
        reaches_end: Vec::new(),
    };
    let is_whole = tiles(region);
    let looks_right = |found: &Header| {
        let payload = region.get(found.start..found.end);
        let is_leaf = Level::of(level, found.name).is_none();
        is_leaf && legal(level).contains(&found.name) && payload.is_some_and(|payload| is_full(found.name, payload))
    };
    let mut at = 0;
    while !is_end(region, at) {
        let found = header(region, at);
        let found = match found {
            Some(found) if is_whole || splitter.is_place(found.end) || looks_right(&found) => found,
            _ => {
                let from = at + HEADER;
                let Some(name) = region.get(at..).and_then(|rest| rest.get(4..)?.first_chunk()) else {
                    break;
                };
                damage.note("moov box: a box with a wrong size");
                Header {
                    name: *name,
                    start: from,
                    end: splitter.next_place(from),
                }
            }
        };
        boxes.push((found.name, region.get(found.start..found.end).unwrap_or_default()));
        at = found.end;
    }
    boxes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_size_beyond_every_address_is_no_box() {
        let mut region = vec![0; 8];
        region.extend(1_u32.to_be_bytes());
        region.extend(b"free");
        region.extend(u64::MAX.to_be_bytes());
        assert!(header(&region, 8).is_none());
        assert!(!tiles(&region[8..]));
    }
}
