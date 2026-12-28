//! Finds single wrong bits, and in short parts bytes, by the checksums of the file and puts them right, which gives back the sound that was there.

#[cfg(feature = "flac")]
mod flac;
#[cfg(any(feature = "adx", feature = "aiff", feature = "au", feature = "wav"))]
mod headers;
#[cfg(feature = "matroska")]
mod matroska;
#[cfg(feature = "mp3")]
mod mpeg;
#[cfg(feature = "ogg")]
mod ogg;
#[cfg(feature = "wavpack")]
mod wavpack;

use std::collections::BTreeMap;
#[cfg(any(feature = "flac", feature = "mp3"))]
use std::ops::Range;

use crate::{
    containers::{self, ContainerFormat, DETECT_BYTES},
    control::{Cancel, Control},
    error::{ErrorKind, Result},
    input::Input,
    source::Source,
};

/// Right bytes and their places.
pub(super) type Patches = BTreeMap<u64, u8>;

/// A source with some bytes replaced.
pub(super) struct Mended<S> {
    source: S,
    patches: Patches,
    changed: Vec<u8>,
}

impl<S: Source> Mended<S> {
    pub(super) const fn new(source: S, patches: Patches) -> Self {
        Self {
            source,
            patches,
            changed: Vec::new(),
        }
    }
}

impl<S: Source> Source for Mended<S> {
    fn size(&self) -> u64 {
        self.source.size()
    }

    fn read_at(&mut self, offset: u64, len: usize) -> Result<&[u8]> {
        let mut patches = self.patches.range(offset..offset.saturating_add(len as u64)).peekable();
        let data = self.source.read_at(offset, len)?;
        if patches.peek().is_none() {
            return Ok(data);
        }
        self.changed.clear();
        self.changed.extend_from_slice(data);
        for (&place, &byte) in patches {
            if let Some(old) = self.changed.get_mut((place - offset) as usize) {
                *old = byte;
            }
        }
        Ok(&self.changed)
    }

    fn set_cancel(&mut self, cancel: &Cancel) {
        self.source.set_cancel(cancel);
    }
}

/// Looks for wrong bits in the formats whose checksums can tell their places. A file that cannot be read for its own sake has none, which leaves the judgement to the repair itself.
pub(super) fn find(source: &mut dyn Source, control: &Control) -> Result<Patches> {
    find_in(source, control).or_else(|error| match error.kind() {
        ErrorKind::Io | ErrorKind::InvalidRequest | ErrorKind::Cancelled => Err(error),
        ErrorKind::Damaged
        | ErrorKind::Truncated
        | ErrorKind::Unsupported
        | ErrorKind::LimitExceeded
        | ErrorKind::UnknownFormat => Ok(Patches::new()),
    })
}

fn find_in(source: &mut dyn Source, control: &Control) -> Result<Patches> {
    let mut input = Input::new(Box::new(&mut *source), control.clone());
    let start = containers::start_of(&mut input)?;
    let format = ContainerFormat::detect(input.up_to(start, DETECT_BYTES)?);
    match format {
        #[cfg(feature = "ogg")]
        Some(ContainerFormat::Ogg) => ogg::find(&mut input, start),
        #[cfg(feature = "matroska")]
        Some(ContainerFormat::Matroska) => {
            let patches = matroska::find(&mut input, start)?;
            drop(input);
            #[cfg(feature = "flac")]
            if patches.is_empty() {
                return flac::find_in_packets(source, control);
            }
            Ok(patches)
        }
        #[cfg(all(feature = "flac", any(feature = "flv", feature = "mp4")))]
        Some(ContainerFormat::Mp4 | ContainerFormat::Flv) => {
            drop(input);
            flac::find_in_packets(source, control)
        }
        #[cfg(feature = "flac")]
        Some(ContainerFormat::Flac) => {
            drop(input);
            flac::find(source, control)
        }
        #[cfg(feature = "mp3")]
        Some(ContainerFormat::Mpeg) => {
            drop(input);
            mpeg::find(source, start, control)
        }
        #[cfg(feature = "wavpack")]
        Some(ContainerFormat::WavPack) => wavpack::find(input, start),
        // Without its name the kind of the file is not known.
        #[cfg(any(feature = "adx", feature = "aiff", feature = "au", feature = "wav"))]
        Some(
            ContainerFormat::Adx
            | ContainerFormat::Aiff
            | ContainerFormat::Au
            | ContainerFormat::Wav
            | ContainerFormat::Wave64,
        )
        | None => headers::find(&mut input, start),
        _ => Ok(Patches::new()),
    }
}

/// Places of single wrong bits that explain a checksum of 16 bits with the polynomial of [`Crc16`](crate::crc::Crc16), counted from the last bit. Only those in `bits` are looked at.
#[cfg(any(feature = "flac", feature = "mp3"))]
fn wrong_bits(difference: u16, bits: Range<u64>) -> impl Iterator<Item = u64> {
    const POLYNOMIAL: u16 = 0x8005;
    /// The polynomial is x + 1 times a primitive one of degree 15, so the errors repeat themselves.
    const PERIOD: u64 = (1 << 15) - 1;
    let next = |error: u16| error << 1 ^ if error >> 15 == 0 { 0 } else { POLYNOMIAL };
    let mut error = (0..bits.start % PERIOD).fold(POLYNOMIAL, |error, _| next(error));
    bits.filter(move |_| {
        let is_found = error == difference;
        error = next(error);
        is_found
    })
}

/// Longest part in which a wrong byte is looked for, not only a wrong bit. In longer ones a byte would often explain other damage by chance.
#[cfg(any(feature = "ogg", feature = "matroska"))]
const MOST_BYTES_FOR_BYTE: usize = 1 << 14;

/// The single wrong byte that explains a wrong checksum of 32 bits with the polynomial of Ethernet: its distance from the last one of `bytes`, and the bits that are wrong in it. `difference` is what lies between the right checksum and the wrong one, with the highest power first.
#[cfg(any(feature = "ogg", feature = "matroska"))]
fn wrong_byte(difference: u32, bytes: usize) -> Option<(usize, u8)> {
    const POLYNOMIAL: u32 = 0x04c1_1db7;
    const HIGHEST: u32 = 1 << 31;
    // Undoes the step that a checksum takes for a bit.
    let back = |error: u32, bits: u32| {
        (0..bits).fold(error, |error, _| {
            if error & 1 == 0 {
                error >> 1
            } else {
                (error ^ POLYNOMIAL) >> 1 | HIGHEST
            }
        })
    };
    if difference == 0 {
        return None;
    }
    let mut error = back(difference, u32::BITS);
    for distance in 0..bytes {
        if let Ok(wrong) = u8::try_from(error)
            && (wrong.is_power_of_two() || bytes <= MOST_BYTES_FOR_BYTE)
        {
            return Some((distance, wrong));
        }
        error = back(error, u8::BITS);
    }
    None
}

/// The wrong byte of a checksum itself, when it is the only one that differs, and the bits that are wrong in it. Little endian.
#[cfg(any(feature = "ogg", feature = "matroska"))]
fn in_checksum(difference: u32) -> Option<(usize, u8)> {
    let bytes = difference.to_le_bytes();
    let mut wrong = bytes.into_iter().enumerate().filter(|&(_, byte)| byte != 0);
    wrong.next().filter(|_| wrong.next().is_none())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "ogg")]
    #[test]
    fn a_wrong_byte_is_found_by_its_checksum() {
        use crate::containers::ogg::page::checksum;
        let data: Vec<u8> = (0..500_u32).map(|index| ((index * 151) >> 2) as u8).collect();
        for (place, wrong) in [(0, 0x80), (499, 1), (250, 0xa5), (3, 0xff), (498, 0x3c)] {
            let mut damaged = data.clone();
            damaged[place] ^= wrong;
            let difference = checksum(0, &data) ^ checksum(0, &damaged);
            assert_eq!(wrong_byte(difference, data.len()), Some((499 - place, wrong)));
            let reflected = crc32fast_like(&data) ^ crc32fast_like(&damaged);
            let found = wrong_byte(reflected.reverse_bits(), data.len());
            assert_eq!(found, Some((499 - place, wrong.reverse_bits())));
        }
    }

    /// The checksum of Ethernet, with the lowest bit first.
    #[cfg(feature = "ogg")]
    fn crc32fast_like(data: &[u8]) -> u32 {
        data.iter().fold(u32::MAX, |crc, &byte| {
            (0..8).fold(crc ^ u32::from(byte), |crc, _| {
                crc >> 1 ^ if crc & 1 == 0 { 0 } else { 0xedb8_8320 }
            })
        })
    }

    #[test]
    fn bytes_are_replaced_wherever_a_read_begins() {
        let patches = Patches::from([(2, 20), (5, 50)]);
        let mut source = Mended::new(&[0, 1, 2, 3, 4, 5, 6][..], patches);
        assert_eq!(source.read_at(0, 100).unwrap(), [0, 1, 20, 3, 4, 50, 6]);
        assert_eq!(source.read_at(2, 1).unwrap(), [20]);
        assert_eq!(source.read_at(3, 2).unwrap(), [3, 4]);
        assert_eq!(source.read_at(5, 9).unwrap(), [50, 6]);
        assert_eq!(source.read_at(9, 9).unwrap(), [] as [u8; 0]);
    }
}
