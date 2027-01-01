//! The three packets in front of the sound.

use alloc::{vec, vec::Vec};

use super::{
    Fault,
    codebook::{Codebook, bits_for},
    floor::Floor,
    residue::Residue,
};
use crate::{low_bits::LowBitReader, samples::Channels};

const IDENTIFICATION: u32 = 1;
#[cfg(all(feature = "repair", feature = "ogg"))]
const COMMENT: u32 = 3;
const SETUP: u32 = 5;
const NAME: &[u8] = b"vorbis";
const KIND_BITS: u32 = 8;

/// What the first packet says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Identification {
    pub(crate) channels: u8,
    pub(crate) sample_rate: u32,
    /// Samples of short and long blocks.
    pub(crate) blocks: [u16; 2],
}

/// Skips the start of a header packet, `None` when it is of another kind.
fn start(packet: &[u8], kind: u32) -> Option<LowBitReader<'_>> {
    let mut reader = LowBitReader::new(packet);
    let is_right = reader.bits(KIND_BITS) == kind && NAME.iter().all(|&letter| reader.bits(8) == u32::from(letter));
    is_right.then_some(reader)
}

#[cfg(all(feature = "repair", feature = "ogg"))]
pub(crate) fn is_comment(packet: &[u8]) -> bool {
    start(packet, COMMENT).is_some()
}

#[cfg(all(feature = "repair", feature = "ogg"))]
pub(crate) fn is_tables(packet: &[u8]) -> bool {
    start(packet, SETUP).is_some()
}

#[cfg(all(feature = "repair", feature = "ogg"))]
impl Identification {
    pub(crate) const BYTES: usize = 30;

    /// The packet, without bit rates.
    pub(crate) fn write(channels: u8, sample_rate: u32, [short, long]: [u32; 2]) -> Vec<u8> {
        let mut packet = vec![IDENTIFICATION as u8];
        packet.extend_from_slice(NAME);
        packet.extend([0; 4]);
        packet.push(channels);
        packet.extend(sample_rate.to_le_bytes());
        packet.extend([0; 12]);
        packet.extend([(long << 4 | short) as u8, 1]);
        packet
    }
}

impl Identification {
    /// Exponents of the lengths that a block may have.
    pub(crate) const BLOCK_BITS: core::ops::RangeInclusive<u32> = 6..=13;

    pub(crate) fn parse(packet: &[u8]) -> Result<Self, Fault> {
        let mut reader = start(packet, IDENTIFICATION).ok_or("the first packet is not the start of Vorbis")?;
        if reader.bits(32) != 0 {
            return Err("an unknown version of Vorbis");
        }
        let channels = reader.bits(8) as u8;
        let sample_rate = reader.bits(32);
        for _bit_rate in 0..3 {
            reader.bits(32);
        }
        let (short, long) = (reader.bits(4), reader.bits(4));
        let is_valid = Self::BLOCK_BITS.contains(&short) && Self::BLOCK_BITS.contains(&long) && short <= long;
        if !is_valid || channels == 0 || sample_rate == 0 || !reader.bit() {
            return Err("the description of the stream makes no sense");
        }
        Ok(Self {
            channels,
            sample_rate,
            blocks: [1 << short, 1 << long],
        })
    }

    /// Positions of the loudspeakers, in the order in which the decoder hands them out.
    pub(crate) fn layout(&self) -> Channels {
        Channels::in_vorbis_order(self.channels)
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Mode {
    pub(super) is_long: bool,
    pub(super) mapping: usize,
}

#[derive(Debug)]
pub(super) struct Mapping {
    /// Pairs of channels of which the first holds the magnitude and the second the angle.
    pub(super) couplings: Vec<[usize; 2]>,
    /// For each channel, which of the parts it belongs to.
    pub(super) parts: Vec<usize>,
    /// Floor and residue of each part.
    pub(super) coders: Vec<(usize, usize)>,
}

#[derive(Debug)]
pub(super) struct Setup {
    pub(super) books: Vec<Codebook>,
    pub(super) floors: Vec<Floor>,
    pub(super) residues: Vec<Residue>,
    pub(super) mappings: Vec<Mapping>,
    pub(super) modes: Vec<Mode>,
}

impl Setup {
    pub(super) fn parse(packet: &[u8], channels: usize) -> Result<Self, Fault> {
        let mut reader = start(packet, SETUP).ok_or("the third packet is not the setup of Vorbis")?;
        let reader = &mut reader;
        let books = list(reader, 8, Codebook::parse)?;
        if list(reader, 6, |reader| Ok(reader.bits(16)))?
            .iter()
            .any(|&kind| kind != 0)
        {
            return Err("a transform of an unknown kind");
        }
        let floors = list(reader, 6, |reader| Floor::parse(reader, &books))?;
        let residues = list(reader, 6, |reader| Residue::parse(reader, &books))?;
        let mappings = list(reader, 6, |reader| Mapping::parse(reader, channels))?;
        let modes = list(reader, 6, |reader| {
            let is_long = reader.bit();
            let kinds = (reader.bits(16), reader.bits(16));
            let mapping = reader.bits(8) as usize;
            if kinds != (0, 0) || mapping >= mappings.len() {
                return Err("a mode of an unknown kind");
            }
            Ok(Mode { is_long, mapping })
        })?;
        let mut coders = mappings.iter().flat_map(|mapping| &mapping.coders);
        if coders.any(|&(floor, residue)| floor >= floors.len() || residue >= residues.len()) {
            return Err("a mapping uses a floor or residue that does not exist");
        }
        if !reader.bit() || reader.is_overrun() {
            return Err("the setup is cut off");
        }
        Ok(Self {
            books,
            floors,
            residues,
            mappings,
            modes,
        })
    }
}

/// Reads the number of elements, which is stored without the last one, and all of them.
fn list<T>(
    reader: &mut LowBitReader<'_>,
    count_bits: u32,
    mut parse: impl FnMut(&mut LowBitReader<'_>) -> Result<T, Fault>,
) -> Result<Vec<T>, Fault> {
    let count = reader.bits(count_bits) + 1;
    let mut list = Vec::new();
    for _ in 0..count {
        if reader.is_overrun() {
            return Err("the setup is cut off");
        }
        list.push(parse(reader)?);
    }
    Ok(list)
}

impl Mapping {
    fn parse(reader: &mut LowBitReader<'_>, channels: usize) -> Result<Self, Fault> {
        if reader.bits(16) != 0 {
            return Err("a mapping of an unknown kind");
        }
        let count = if reader.bit() { reader.bits(4) as usize + 1 } else { 1 };
        let steps = if reader.bit() { reader.bits(8) + 1 } else { 0 };
        let bits = bits_for(channels as u32 - 1);
        let couplings: Vec<_> = (0..steps)
            .map(|_| [reader.bits(bits) as usize, reader.bits(bits) as usize])
            .collect();
        let is_wrong = |&[first, second]: &[usize; 2]| first == second || first.max(second) >= channels;
        if couplings.iter().any(is_wrong) || reader.bits(2) != 0 {
            return Err("a mapping joins channels that do not exist");
        }
        let mut parts = vec![0; channels];
        if count > 1 {
            parts.fill_with(|| reader.bits(4) as usize);
        }
        if parts.iter().any(|&part| part >= count) {
            return Err("a mapping has fewer parts than it uses");
        }
        let coders = (0..count).map(|_| {
            reader.bits(8);
            (reader.bits(8) as usize, reader.bits(8) as usize)
        });
        Ok(Self {
            couplings,
            coders: coders.collect(),
            parts,
        })
    }
}

/// Joins the three headers into the configuration of a track, in the form that Matroska uses as well.
pub(crate) fn join(headers: [&[u8]; 3]) -> Vec<u8> {
    let mut config = vec![headers.len() as u8 - 1];
    for header in &headers[..2] {
        config.extend(core::iter::repeat_n(u8::MAX, header.len() / 255));
        config.push((header.len() % 255) as u8);
    }
    config.extend(headers.concat());
    config
}

/// The opposite of [`join`].
pub(crate) fn split(config: &[u8]) -> Option<[&[u8]; 3]> {
    let (&count, mut rest) = config.split_first()?;
    let mut lengths = [0; 2];
    if usize::from(count) != lengths.len() {
        return None;
    }
    for length in &mut lengths {
        loop {
            let (&byte, others) = rest.split_first()?;
            rest = others;
            *length += usize::from(byte);
            if byte != u8::MAX {
                break;
            }
        }
    }
    let (first, rest) = rest.split_at_checked(lengths[0])?;
    let (second, third) = rest.split_at_checked(lengths[1])?;
    Some([first, second, third])
}

/// Rate and channels that joined headers tell.
#[cfg(any(feature = "mp4", feature = "matroska"))]
pub(crate) fn describe(config: &[u8]) -> Option<(u32, Channels)> {
    let [first, ..] = split(config)?;
    let info = Identification::parse(first).ok()?;
    Some((info.sample_rate, info.layout()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_are_split_as_they_were_joined() {
        let (first, second, third) = (vec![1; 30], vec![2; 510], vec![3; 7]);
        let config = join([&first, &second, &third]);
        assert_eq!(split(&config), Some([&first[..], &second[..], &third[..]]));
        assert_eq!(split(&config[..100]), None);
    }
}
