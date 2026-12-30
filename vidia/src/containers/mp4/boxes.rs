//! Walking the box tree of ISO/IEC 14496-12.

use crate::error::{Error, Result};

pub(super) type FourCc = [u8; 4];

pub(super) mod kind {
    use super::FourCc;

    pub(in super::super) const MOOV: FourCc = *b"moov";
    pub(in super::super) const MOOF: FourCc = *b"moof";
    pub(in super::super) const MDAT: FourCc = *b"mdat";
    pub(in super::super) const MFHD: FourCc = *b"mfhd";
    pub(in super::super) const MVHD: FourCc = *b"mvhd";
    pub(in super::super) const CMOV: FourCc = *b"cmov";
    pub(in super::super) const TRAK: FourCc = *b"trak";
    pub(in super::super) const TKHD: FourCc = *b"tkhd";
    pub(in super::super) const EDTS: FourCc = *b"edts";
    pub(in super::super) const ELST: FourCc = *b"elst";
    pub(in super::super) const MDIA: FourCc = *b"mdia";
    pub(in super::super) const MDHD: FourCc = *b"mdhd";
    pub(in super::super) const HDLR: FourCc = *b"hdlr";
    pub(in super::super) const MINF: FourCc = *b"minf";
    pub(in super::super) const STBL: FourCc = *b"stbl";
    pub(in super::super) const STSD: FourCc = *b"stsd";
    pub(in super::super) const STTS: FourCc = *b"stts";
    pub(in super::super) const CTTS: FourCc = *b"ctts";
    pub(in super::super) const STSS: FourCc = *b"stss";
    pub(in super::super) const STPS: FourCc = *b"stps";
    pub(in super::super) const STSC: FourCc = *b"stsc";
    pub(in super::super) const STSZ: FourCc = *b"stsz";
    pub(in super::super) const STZ2: FourCc = *b"stz2";
    pub(in super::super) const STCO: FourCc = *b"stco";
    pub(in super::super) const CO64: FourCc = *b"co64";
    pub(in super::super) const MVEX: FourCc = *b"mvex";
    pub(in super::super) const TREX: FourCc = *b"trex";
    pub(in super::super) const TRAF: FourCc = *b"traf";
    pub(in super::super) const TFHD: FourCc = *b"tfhd";
    pub(in super::super) const TFDT: FourCc = *b"tfdt";
    pub(in super::super) const TRUN: FourCc = *b"trun";
}

pub(super) const HEADER: usize = 8;
const LARGE_HEADER: usize = 16;
/// Values of the 32 bit size field with a special meaning.
const SIZE_TO_END: u32 = 0;
const SIZE_IS_64_BIT: u32 = 1;

#[derive(Debug, Clone, Copy)]
pub(super) struct Mp4Box<'a> {
    pub(super) kind: FourCc,
    /// Offsets are absolute in the file.
    pub(super) offset: u64,
    pub(super) payload_offset: u64,
    /// Cut at the end of the parent when the box claims to be longer.
    pub(super) payload: &'a [u8],
    pub(super) overruns: bool,
}

pub(super) fn be32(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..)?.first_chunk().map(|bytes| u32::from_be_bytes(*bytes))
}

impl<'a> Mp4Box<'a> {
    pub(super) const fn children(&self) -> Boxes<'a> {
        Boxes::new(self.payload, self.payload_offset)
    }

    pub(super) fn child(&self, kind: FourCc) -> Option<Self> {
        self.children().flatten().find(|child| child.kind == kind)
    }
}

/// Yields the boxes of one level. Stops after the first unreadable header, because nothing behind it can be located.
#[derive(Debug, Clone)]
pub(super) struct Boxes<'a> {
    rest: &'a [u8],
    offset: u64,
}

impl<'a> Boxes<'a> {
    pub(super) const fn new(data: &'a [u8], offset: u64) -> Self {
        Self { rest: data, offset }
    }

    fn read(&mut self) -> Result<Mp4Box<'a>> {
        let malformed = Error::Malformed {
            what: "box header",
            offset: self.offset,
        };
        let (Some(size), Some(kind)) = (
            self.rest.first_chunk::<4>(),
            self.rest.get(4..).and_then(|rest| rest.first_chunk::<4>()),
        ) else {
            return Err(malformed);
        };
        let available = self.rest.len();
        let (header, size) = match u32::from_be_bytes(*size) {
            SIZE_TO_END => (HEADER, available as u64),
            SIZE_IS_64_BIT => {
                let Some(large) = self.rest.get(HEADER..).and_then(|rest| rest.first_chunk::<8>()) else {
                    return Err(malformed);
                };
                (LARGE_HEADER, u64::from_be_bytes(*large))
            }
            size => (HEADER, u64::from(size)),
        };
        if size < header as u64 {
            return Err(malformed);
        }
        let end = usize::try_from(size).unwrap_or(usize::MAX).min(available);
        let found = Mp4Box {
            kind: *kind,
            offset: self.offset,
            payload_offset: self.offset + header as u64,
            payload: self.rest.get(header..end).unwrap_or_default(),
            overruns: size > available as u64,
        };
        self.rest = self.rest.get(end..).unwrap_or_default();
        self.offset += end as u64;
        Ok(found)
    }
}

impl<'a> Iterator for Boxes<'a> {
    type Item = Result<Mp4Box<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        // QuickTime ends some lists with four zero bytes, and a few writers pad the file with zeros.
        if self.rest.len() < HEADER || self.rest.iter().take(HEADER).all(|&byte| byte == 0) {
            return None;
        }
        let item = self.read();
        if item.is_err() {
            self.rest = &[];
        }
        Some(item)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walks_all_three_size_forms() {
        let mut data = Vec::new();
        data.extend_from_slice(b"\0\0\0\x0afreeab");
        data.extend_from_slice(b"\0\0\0\x01mdat\0\0\0\0\0\0\0\x11c");
        data.extend_from_slice(b"\0\0\0\0mdatrest");
        let boxes: Vec<_> = Boxes::new(&data, 100).map(Result::unwrap).collect();
        let summary: Vec<_> = boxes.iter().map(|b| (b.offset, b.payload)).collect();
        assert_eq!(summary, [(100, &b"ab"[..]), (110, b"c"), (127, b"rest")]);
    }

    #[test]
    fn too_long_box_is_cut_and_marked() {
        let found = Boxes::new(b"\0\0\x01\0moovabc", 0).next().unwrap().unwrap();
        assert!(found.overruns);
        assert_eq!(found.payload, b"abc");
    }

    #[test]
    fn size_smaller_than_the_header_ends_the_walk() {
        let mut boxes = Boxes::new(b"\0\0\0\x04moov\0\0\0\x08free", 0);
        boxes.next().unwrap().unwrap_err();
        assert!(boxes.next().is_none());
    }
}
