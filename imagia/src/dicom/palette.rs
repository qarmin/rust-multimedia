//! Palette Color (PS3.3 C.7.6.3.1.5): index frames expanded through the three palette lookup tables, which may be
//! stored as segments (C.7.9.2).

use super::window::Lut;
use crate::{ColorType, Error, Image, Result, prelude::*};

/// Red, Green and Blue Palette Color Lookup Table Descriptor and Data. `Lut::first` is the first stored value mapped,
/// `Lut::bits` the bits per entry (8 or 16).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Palette {
    pub red: Lut,
    pub green: Lut,
    pub blue: Lut,
}

impl Palette {
    /// Number of entries as the descriptor stores it: zero means 65536.
    pub const fn entries(descriptor_count: u16) -> usize {
        if descriptor_count == 0 {
            1 << 16
        } else {
            descriptor_count as usize
        }
    }

    /// An RGB image of the palette entries for each index of the gray `image`; indices outside the table take its
    /// first or last entry. Entries of 8 bits give an 8-bit image, anything wider a 16-bit one.
    pub fn apply(&self, image: &Image) -> Result<Image> {
        if image.color() != ColorType::Gray {
            return Err(Error::InvalidArgument("a palette needs a one-sample frame".into()));
        }
        let luts = [&self.red, &self.green, &self.blue];
        if luts.iter().any(|l| l.data.is_empty()) {
            return Err(Error::InvalidArgument("empty palette lookup table".into()));
        }
        let bits = if luts.iter().all(|l| l.bits <= 8) { 8 } else { 16 };
        let entry = |lut: &Lut, index: u16| {
            let at = i32::from(index)
                .saturating_sub(lut.first)
                .clamp(0, lut.data.len() as i32 - 1) as usize;
            let value = lut.data[at];
            if bits == 8 { value & 0xFF } else { value }
        };
        let samples = image
            .samples_u16()
            .iter()
            .flat_map(|&index| luts.map(|lut| entry(lut, index)))
            .collect();
        Image::from_samples(image.width(), image.height(), bits, ColorType::Rgb, samples)
    }
}

const DISCRETE_SEGMENT: u16 = 0;
const LINEAR_SEGMENT: u16 = 1;
const INDIRECT_SEGMENT: u16 = 2;

/// Segmented Palette Color Lookup Table Data (0028,1221-1223) as at most `entries` table entries. `data` holds one
/// value of 8 or 16 bits (`wide`) each, as the entries are.
pub fn expand_segments(data: &[u16], wide: bool, entries: usize) -> Result<Vec<u16>> {
    let mut table = Vec::with_capacity(entries);
    let mut reader = Segments { data, at: 0 };
    // a single value left over is the padding of an odd number of bytes
    while reader.at + 1 < data.len() && table.len() < entries {
        let (kind, length) = (reader.next()?, reader.next()?);
        if kind != INDIRECT_SEGMENT {
            reader.expand(kind, length, &mut table)?;
            continue;
        }
        let mut copied = Segments {
            data,
            at: reader.offset(wide)?,
        };
        for _ in 0..length {
            if table.len() >= entries {
                break;
            }
            let (kind, length) = (copied.next()?, copied.next()?);
            copied.expand(kind, length, &mut table)?;
        }
    }
    table.truncate(entries);
    Ok(table)
}

struct Segments<'a> {
    data: &'a [u16],
    at: usize,
}

impl Segments<'_> {
    fn next(&mut self) -> Result<u16> {
        let value = *self.data.get(self.at).ok_or_else(|| corrupt("a segment is cut off"))?;
        self.at += 1;
        Ok(value)
    }

    fn expand(&mut self, kind: u16, length: u16, table: &mut Vec<u16>) -> Result<()> {
        if length == 0 {
            return Err(corrupt("a segment without entries"));
        }
        match kind {
            DISCRETE_SEGMENT => {
                let values = self.data.get(self.at..self.at + usize::from(length));
                table.extend_from_slice(values.ok_or_else(|| corrupt("a segment is cut off"))?);
                self.at += usize::from(length);
            }
            LINEAR_SEGMENT => {
                let from = f64::from(*table.last().ok_or_else(|| corrupt("a linear segment comes first"))?);
                let to = f64::from(self.next()?);
                let step = (to - from) / f64::from(length);
                table.extend((1..=length).map(|i| (from + step * f64::from(i)).round() as u16));
            }
            _ => return Err(corrupt("a segment of an unknown type or a copy of a copy")),
        }
        Ok(())
    }

    /// The byte offset of an indirect segment, least significant part first, as an index into the data.
    fn offset(&mut self, wide: bool) -> Result<usize> {
        let (parts, part_bits) = if wide { (2, 16) } else { (4, 8) };
        let mut offset = 0;
        for part in 0..parts {
            offset |= usize::from(self.next()?) << (part * part_bits);
        }
        if !wide {
            Ok(offset)
        } else if offset.is_multiple_of(2) {
            Ok(offset / 2)
        } else {
            Err(corrupt("an indirect segment points into the middle of a value"))
        }
    }
}

fn corrupt(what: &'static str) -> Error {
    Error::corrupt("dicom", format!("segmented palette: {what}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_are_expanded() {
        // discrete 3 5, linear 4 entries up to 13, then both again from byte 0, then the linear one alone from byte 8
        let wide = [0, 2, 3, 5, 1, 4, 13, 2, 2, 0, 0, 2, 1, 8, 0];
        let table = expand_segments(&wide, true, 100).unwrap();
        assert_eq!(table, vec![3, 5, 7, 9, 11, 13, 3, 5, 7, 9, 11, 13, 13, 13, 13, 13]);
        assert_eq!(expand_segments(&wide, true, 3).unwrap(), vec![3, 5, 7]);
        // the same with values of one byte: the offset takes four of them, the last value is padding
        let narrow = [0, 2, 3, 5, 1, 4, 13, 2, 2, 0, 0, 0, 0, 2, 1, 4, 0, 0, 0, 0];
        assert_eq!(expand_segments(&narrow, false, 100).unwrap(), table);
    }

    #[test]
    fn damaged_segments_are_errors() {
        let wide = |data: &[u16]| expand_segments(data, true, 1 << 16);
        wide(&[1, 4, 13]).unwrap_err();
        wide(&[0, 9, 1, 2]).unwrap_err();
        wide(&[0, 0, 0, 0]).unwrap_err();
        wide(&[7, 1, 1]).unwrap_err();
        wide(&[0, 1, 5, 2, 1, 6, 0]).unwrap_err();
        wide(&[0, 1, 5, 2, 1, 1, 0]).unwrap_err();
        wide(&[0, 1, 5, 2, 1, 0xFFFF, 0xFFFF]).unwrap_err();
    }

    fn lut(first: i32, bits: u8, data: &[u16]) -> Lut {
        Lut {
            first,
            bits,
            data: data.to_vec(),
        }
    }

    #[test]
    fn indices_map_through_the_tables_and_clamp() {
        let palette = Palette {
            red: lut(1, 8, &[10, 20]),
            green: lut(1, 8, &[11, 21]),
            blue: lut(1, 8, &[12, 22]),
        };
        let image = Image::from_samples(4, 1, 8, ColorType::Gray, vec![0, 1, 2, 9]).unwrap();
        let out = palette.apply(&image).unwrap();
        assert_eq!(out.bits(), 8);
        assert_eq!(out.samples_u16(), vec![10, 11, 12, 10, 11, 12, 20, 21, 22, 20, 21, 22]);
    }

    #[test]
    fn sixteen_bit_entries_keep_their_range() {
        let table = lut(0, 16, &[0, 65535]);
        let palette = Palette {
            red: table.clone(),
            green: table.clone(),
            blue: table,
        };
        let image = Image::from_samples(2, 1, 8, ColorType::Gray, vec![0, 1]).unwrap();
        let out = palette.apply(&image).unwrap();
        assert_eq!(out.bits(), 16);
        assert_eq!(out.samples_u16(), vec![0, 0, 0, 65535, 65535, 65535]);
    }
}
