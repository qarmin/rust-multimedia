//! Splitting a packet into NAL units, shared by H.264 and HEVC.

use memchr::memmem;

use crate::decoders::common::error::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Framing {
    /// Big endian length of this many bytes before every unit, as in MP4 and Matroska.
    Length(usize),
    /// Start codes, ITU-T H.264 Annex B.
    StartCodes,
}

/// What matters of a packet when a track is cut into segments.
pub struct Scan<'a> {
    /// Nothing after this packet refers to anything before it, except for the leading pictures of HEVC.
    pub restarts: bool,
    pub parameter_sets: Vec<&'a [u8]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitRole {
    Picture,
    /// A picture that nothing after it needs to look behind, except for the leading pictures of HEVC.
    Restart,
    ParameterSet,
    /// Supplemental information, delimiters and the like.
    Other,
    /// A type that no stream uses outside a picture.
    Strange,
}

pub fn scan(data: &[u8], framing: Framing, role: fn(u8) -> UnitRole) -> Scan<'_> {
    let mut scan = Scan {
        restarts: false,
        parameter_sets: Vec::new(),
    };
    for (_, unit) in NalUnits::new(data, framing, 0).flatten() {
        match unit.first().map(|&header| role(header)) {
            Some(UnitRole::ParameterSet) => scan.parameter_sets.push(unit),
            Some(UnitRole::Restart) => scan.restarts = true,
            _ => {}
        }
    }
    scan
}

/// Tells packets that hold only units no stream uses, which means their headers are damaged.
#[derive(Debug, Default)]
pub struct PictureSearch {
    has_picture: bool,
    has_strange_unit: bool,
}

impl PictureSearch {
    pub fn add(&mut self, unit: &[u8], role: fn(u8) -> UnitRole) {
        match unit.first().map(|&header| role(header)) {
            Some(UnitRole::Picture | UnitRole::Restart) => self.has_picture = true,
            Some(UnitRole::ParameterSet | UnitRole::Other) => {}
            Some(UnitRole::Strange) | None => self.has_strange_unit = true,
        }
    }

    pub fn finish(&self, offset: u64) -> Result<()> {
        if self.has_strange_unit && !self.has_picture {
            return Err(Error::Malformed {
                what: "access unit: it has no picture",
                offset,
            });
        }
        Ok(())
    }
}

pub fn is_access_unit(data: &[u8], framing: Framing, role: fn(u8) -> UnitRole) -> bool {
    let mut has_picture = false;
    let is_known = NalUnits::new(data, framing, 0).all(|unit| {
        let kind = unit.ok().and_then(|(_, unit)| unit.first().copied()).map(role);
        has_picture |= matches!(kind, Some(UnitRole::Picture | UnitRole::Restart));
        kind.is_some_and(|kind| kind != UnitRole::Strange)
    });
    is_known && has_picture
}

impl Framing {
    /// Adds a unit, which has to fit the length field; one that does not cannot have come from such a stream.
    pub fn append(self, unit: &[u8], out: &mut Vec<u8>) {
        match self {
            Self::Length(width) => {
                let length = (unit.len() as u64).to_be_bytes();
                out.extend(length.iter().skip(length.len().saturating_sub(width)));
            }
            Self::StartCodes => out.extend_from_slice(START_CODE),
        }
        out.extend_from_slice(unit);
    }
}

const START_CODE: &[u8] = &[0, 0, 1];

/// Yields every unit with its position in the packet. Stops after an error.
#[derive(Debug)]
pub struct NalUnits<'a> {
    data: &'a [u8],
    position: usize,
    /// End of a length prefixed unit that has start codes inside, which some muxers write.
    mixed_until: Option<usize>,
    framing: Framing,
    base: u64,
}

impl<'a> NalUnits<'a> {
    /// `base` is the offset of `data` in the file.
    pub fn new(data: &'a [u8], framing: Framing, base: u64) -> Self {
        let position = match framing {
            Framing::Length(_) => 0,
            Framing::StartCodes => find_start_code(data, 0).map_or(data.len(), |start| start + START_CODE.len()),
        };
        Self {
            data,
            position,
            mixed_until: None,
            framing,
            base,
        }
    }

    fn next_by_length(&mut self, width: usize) -> Option<Result<(u64, &'a [u8])>> {
        let rest = self.data.get(self.position..)?;
        if rest.is_empty() {
            return None;
        }
        let offset = self.base + self.position as u64;
        let length = rest
            .get(..width)
            .map(|bytes| bytes.iter().fold(0, |length, &byte| length << 8 | usize::from(byte)));
        let unit = length.and_then(|length| rest.get(width..width.checked_add(length)?));
        let Some(unit) = unit else {
            self.position = self.data.len();
            // zero padding shorter than a length field is not a unit
            let is_padding = rest.len() < width && rest.iter().all(|&byte| byte == 0);
            return (!is_padding).then_some(Err(Error::Malformed {
                what: "NAL unit length",
                offset,
            }));
        };
        let start = self.position + width;
        Some(Ok(self.split_mixed(start, start + unit.len())))
    }

    /// Hands out the unit at `start` up to a start code or `end`. A start code cannot occur inside a valid unit.
    fn split_mixed(&mut self, start: usize, end: usize) -> (u64, &'a [u8]) {
        let unit = self.data.get(start..end).unwrap_or_default();
        let inner = find_start_code(unit, 0);
        self.mixed_until = inner.map(|_| end);
        self.position = inner.map_or(end, |inner| start + inner + START_CODE.len());
        let unit = inner.map_or(unit, |inner| trim_zeros(unit.get(..inner).unwrap_or(unit)));
        (self.base + start as u64, unit)
    }

    fn next_by_start_code(&mut self) -> Option<(u64, &'a [u8])> {
        if self.position >= self.data.len() {
            return None;
        }
        let start = self.position;
        let end = find_start_code(self.data, start).unwrap_or(self.data.len());
        self.position = end + START_CODE.len();
        let unit = self.data.get(start..end)?;
        Some((self.base + start as u64, trim_zeros(unit)))
    }
}

impl<'a> Iterator for NalUnits<'a> {
    type Item = Result<(u64, &'a [u8])>;

    fn next(&mut self) -> Option<Self::Item> {
        match self.framing {
            Framing::Length(width) => match self.mixed_until {
                Some(end) => Some(Ok(self.split_mixed(self.position, end))),
                None => self.next_by_length(width),
            },
            Framing::StartCodes => self.next_by_start_code().map(Ok),
        }
    }
}

fn trim_zeros(unit: &[u8]) -> &[u8] {
    let trailing = unit.iter().rev().take_while(|&&byte| byte == 0).count();
    unit.get(..unit.len() - trailing).unwrap_or(unit)
}

fn find_start_code(data: &[u8], from: usize) -> Option<usize> {
    memmem::find(data.get(from..)?, START_CODE).map(|position| from + position)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(data: &[u8], framing: Framing) -> Vec<(u64, &[u8])> {
        NalUnits::new(data, framing, 100).map(Result::unwrap).collect()
    }

    #[test]
    fn splits_both_framings() {
        assert_eq!(
            split(&[0, 2, 7, 8, 0, 1, 9, 0], Framing::Length(2)),
            [(102, &[7, 8][..]), (106, &[9])]
        );
        assert_eq!(
            split(&[0, 0, 0, 1, 7, 8, 0, 0, 0, 1, 9], Framing::StartCodes),
            [(104, &[7, 8][..]), (110, &[9])]
        );
        assert!(split(&[1, 2, 3], Framing::StartCodes).is_empty());
    }

    #[test]
    fn splits_start_codes_inside_a_length_prefixed_unit() {
        assert_eq!(
            split(&[0, 7, 7, 8, 0, 0, 0, 1, 9, 0, 1, 6], Framing::Length(2)),
            [(102, &[7, 8][..]), (108, &[9]), (111, &[6])]
        );
    }

    #[test]
    fn too_long_unit_is_an_error_at_its_length_field() {
        let mut units = NalUnits::new(&[0, 1, 5, 0, 9, 5], Framing::Length(2), 0);
        units.next().unwrap().unwrap();
        assert!(matches!(units.next(), Some(Err(Error::Malformed { offset: 3, .. }))));
        assert!(units.next().is_none());
    }
}
