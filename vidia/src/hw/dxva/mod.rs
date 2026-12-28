//! Pictures in the structures of DirectX Video Acceleration, written after the specifications that Microsoft published for
//! each codec. Nothing here needs Windows, so the tests run everywhere.

pub(crate) mod av1;
pub(crate) mod h264;
pub(crate) mod hevc;
pub(crate) mod structures;
pub(crate) mod vp9;

use self::structures::{Packed, ShortSlice};
use crate::{
    decoders::common::error::Result,
    hw::{decoder::refused, frames::Format},
};

/// Marks an entry without a picture.
const NO_PICTURE: u8 = 0xFF;
/// An entry has 7 bits for the index of a surface, and with all of them set there is none.
pub(crate) const MOST_SURFACES: usize = 127;
/// The bitstream has to be so long or a multiple of it.
const DATA_UNIT: usize = 128;
const START_CODE: [u8; 3] = [0, 0, 1];

/// The restricted profiles of the specifications that are in use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Profile {
    H264,
    HevcMain,
    HevcMain10,
    Vp9Profile0,
    Vp9Profile2,
    Av1Profile0,
}

impl Profile {
    /// `ConfigBitstreamRaw` of a decoder that reads the headers of the slices itself.
    pub(crate) const fn raw_bitstream(self) -> u32 {
        match self {
            // 1 is for slices whose headers the program has read
            Self::H264 => 2,
            _ => 1,
        }
    }

    /// Sides of the textures are a multiple of the largest block, as the specification of HEVC advises.
    pub(crate) const fn block(self) -> u32 {
        match self {
            Self::H264 => 16,
            Self::HevcMain | Self::HevcMain10 | Self::Vp9Profile0 | Self::Vp9Profile2 => 64,
            Self::Av1Profile0 => 128,
        }
    }
}

/// What a stream asks of a decoder. A new one is made when it changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StreamFormat {
    pub(crate) profile: Profile,
    /// Of the coded picture.
    pub(crate) size: (u32, u32),
    pub(crate) format: Format,
    pub(crate) surfaces: usize,
}

/// The index of the surface of a number, `None` when no picture was decoded for it.
pub(crate) type Find<'a> = &'a dyn Fn(u32) -> Option<u8>;

/// How the pictures of a codec are described to the driver.
pub(crate) trait PictureCodec {
    type Job;

    /// Refuses what the structures cannot tell the driver.
    fn format(job: &Self::Job) -> Result<StreamFormat>;

    /// Whether the picture needs nothing from before it.
    fn starts_anew(job: &Self::Job) -> bool;

    /// The number of the surface that the picture is decoded into.
    fn target(job: &Self::Job) -> u32;

    /// `report` is another number for every picture and never 0.
    fn describe(job: &Self::Job, find: Find<'_>, report: u32) -> Result<Submission>;
}

/// The contents of the buffers for one picture.
pub(crate) struct Submission {
    pub(crate) parameters: Vec<u8>,
    pub(crate) matrices: Option<Vec<u8>>,
    pub(crate) slices: Vec<u8>,
    pub(crate) data: Vec<u8>,
}

fn bytes_of<T: Packed>(values: &[T]) -> Vec<u8> {
    // SAFETY: `Packed` promises that the values have no padding, so every byte of them is initialised.
    unsafe { std::slice::from_raw_parts(values.as_ptr().cast::<u8>(), size_of_val(values)) }.to_vec()
}

/// The data of a picture with the places of its slices or tiles.
#[derive(Default)]
struct Bitstream {
    data: Vec<u8>,
    places: Vec<(u32, u32)>,
}

impl Bitstream {
    fn of_units<'a>(units: impl Iterator<Item = &'a [u8]>) -> Result<Self> {
        let mut stream = Self::default();
        for unit in units {
            stream.add(&START_CODE, unit)?;
        }
        Ok(stream)
    }

    fn add(&mut self, prefix: &[u8], bytes: &[u8]) -> Result<()> {
        let too_large = |_| refused("a picture has too much data");
        let start = u32::try_from(self.data.len()).map_err(too_large)?;
        let size = u32::try_from(prefix.len() + bytes.len()).map_err(too_large)?;
        self.data.extend_from_slice(prefix);
        self.data.extend_from_slice(bytes);
        self.places.push((start, size));
        Ok(())
    }

    fn short_slices(&self) -> Vec<u8> {
        let slice = |&(location, size): &(u32, u32)| ShortSlice {
            location,
            size,
            chopping: 0,
        };
        bytes_of(&self.places.iter().map(slice).collect::<Vec<_>>())
    }

    fn into_data(mut self) -> Vec<u8> {
        self.data.resize(self.data.len().next_multiple_of(DATA_UNIT), 0);
        self.data
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_get_start_codes_and_padding() {
        let units: [&[u8]; 2] = [&[0x65, 1], &[0x41]];
        let stream = Bitstream::of_units(units.into_iter()).unwrap();
        assert_eq!(stream.places, [(0, 5), (5, 4)]);
        assert_eq!(
            stream.short_slices(),
            [0, 0, 0, 0, 5, 0, 0, 0, 0, 0, 5, 0, 0, 0, 4, 0, 0, 0, 0, 0]
        );
        let data = stream.into_data();
        assert_eq!(data[..10], [0, 0, 1, 0x65, 1, 0, 0, 1, 0x41, 0]);
        assert_eq!(data.len(), DATA_UNIT);
    }
}
