//! One substream: a few channels as what is left of them behind their filters, and the matrices that make the sound of all channels so far.

#![expect(
    clippy::indexing_slicing,
    reason = "channels and matrices are counted in four bits, and all arrays have room for 16 of them"
)]

use alloc::{boxed::Box, vec::Vec};
use core::ops::Range;

use super::{Fault, channel::Channel, header::MOST_UNIT_SAMPLES};
use crate::bits::BitReader;

/// Numbers of channels and matrices have four bits.
const MOST: usize = 16;
/// Channels of noise behind those of the sound.
const NOISES: usize = 2;
const PLANES: usize = MOST + NOISES;
/// The sound inside of the codec, of which streams with fewer bits leave the lowest ones empty.
pub(super) const INNER_BITS: u32 = 24;
pub(super) const LIMIT: i64 = 1 << (INNER_BITS - 1);
/// Of the factors of matrices.
const FRACTION_BITS: u32 = 14;

/// The samples of a unit, channel after channel.
pub(super) type Planes = [[i32; MOST_UNIT_SAMPLES]; PLANES];

pub(super) fn silent_planes() -> Box<Planes> {
    Box::new([[0; MOST_UNIT_SAMPLES]; PLANES])
}

/// Which parts of the header a block may change.
#[derive(Debug, Clone, Copy)]
pub(super) struct Changes(u8);

impl Changes {
    pub(super) const ALL: Self = Self(u8::MAX);
    pub(super) const CHANGES: u8 = 1;
    pub(super) const OFFSET: u8 = 1 << 1;
    pub(super) const FEEDBACK: u8 = 1 << 2;
    pub(super) const FILTER: u8 = 1 << 3;
    pub(super) const STEPS: u8 = 1 << 4;
    pub(super) const SHIFTS: u8 = 1 << 5;
    pub(super) const MATRICES: u8 = 1 << 6;
    pub(super) const LENGTH: u8 = 1 << 7;

    /// Whether the header tells this part anew, which only has a bit when it may change.
    pub(super) fn has(self, part: u8, reader: &mut BitReader<'_>) -> bool {
        self.0 & part != 0 && reader.bit()
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Matrix {
    /// The channel that gets the sum.
    target: usize,
    factors: [i32; PLANES],
    /// The lowest bit of every sample is told and not computed.
    has_low_bits: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// With the noise of a register, for up to two channels.
    Few,
    /// With the noise of a table, which is left out here because the table may not be copied. It is as loud as the lowest bits of the sound.
    Many,
}

/// Everything that is told where a substream begins anew, and what blocks change of it.
#[derive(Debug, Clone)]
struct State {
    kind: Kind,
    first: usize,
    last: usize,
    last_output: usize,
    noise_shift: u32,
    noise: u32,
    /// Where the channels go.
    outputs: [usize; MOST],
    has_checks: bool,
    changes: Changes,
    len: usize,
    matrices: Vec<Matrix>,
    /// Bits by which the outputs are raised, or lowered below 0.
    shifts: [i32; MOST],
    /// Lowest bits that are not coded.
    steps: [u32; MOST],
    channels: [Channel; MOST],
}

impl State {
    /// Reads what stands behind the mark of a new start.
    fn read(reader: &mut BitReader<'_>, data: &[u8]) -> Result<Self, Fault> {
        const MARK_BITS: u32 = 14;
        const FEW: u64 = 0x31ea;
        const MANY: u64 = 0x31eb;
        const OBJECTS: u64 = 0x31ec;
        const USUAL_LEN: usize = 8;
        let start = reader.position();
        let kind = match reader.bits(MARK_BITS) {
            FEW => Kind::Few,
            MANY => Kind::Many,
            OBJECTS => return Err(Fault::Unsupported("sound of TrueHD that is only made of objects")),
            _ => return Err("a substream begins anew without its mark".into()),
        };
        let _time = reader.bits(16);
        let first = reader.bits(4) as usize;
        let last = reader.bits(4) as usize;
        let last_output = reader.bits(4) as usize;
        let noise_shift = reader.bits(4) as u32;
        let noise = reader.bits(23) as u32;
        let _most_bits = reader.bits(4 + 3 * 5);
        let has_checks = reader.bit();
        let _check_of_sound = reader.bits(8);
        let _range = reader.bits(1 + 2 + 1 + 12);
        let mut outputs = [0; MOST];
        for output in &mut outputs[..=last_output] {
            *output = reader.bits(6) as usize;
        }
        let end = reader.position();
        if remainder(data, start..end) != reader.bits(8) as u8 {
            return Err("the checksum of a new start is wrong".into());
        }
        let has_room = kind == Kind::Many || last_output + NOISES < MOST;
        // Sound of one channel has a last substream without any.
        if first > last + 1 || !has_room {
            return Err("a substream has channels that are not possible".into());
        }
        Ok(Self {
            kind,
            first,
            last,
            last_output,
            noise_shift,
            noise,
            outputs,
            has_checks,
            changes: Changes::ALL,
            len: USUAL_LEN,
            matrices: Vec::new(),
            shifts: [0; MOST],
            steps: [0; MOST],
            channels: [Channel::default(); MOST],
        })
    }

    fn read_header(&mut self, reader: &mut BitReader<'_>) -> Result<(), &'static str> {
        const SHORTEST: usize = 8;
        if self.changes.has(Changes::CHANGES, reader) {
            self.changes = Changes(reader.bits(8) as u8);
        }
        if self.changes.has(Changes::LENGTH, reader) {
            self.len = reader.bits(9) as usize;
            if !(SHORTEST..=MOST_UNIT_SAMPLES).contains(&self.len) {
                return Err("a block has a length that is not possible");
            }
        }
        if self.changes.has(Changes::MATRICES, reader) {
            self.read_matrices(reader)?;
        }
        if self.changes.has(Changes::SHIFTS, reader) {
            for shift in &mut self.shifts[..=self.last_output] {
                *shift = reader.signed_bits(4) as i32;
            }
        }
        if self.changes.has(Changes::STEPS, reader) {
            for step in &mut self.steps[..=self.last] {
                *step = reader.bits(4) as u32;
            }
        }
        for channel in &mut self.channels[self.first..=self.last] {
            if reader.bit() {
                channel.read(self.changes, reader)?;
            }
        }
        Ok(())
    }

    fn read_matrices(&mut self, reader: &mut BitReader<'_>) -> Result<(), &'static str> {
        let count = reader.bits(4) as usize;
        self.matrices.clear();
        for _ in 0..count {
            let mut matrix = Matrix {
                target: reader.bits(4) as usize,
                ..Matrix::default()
            };
            let fraction = reader.bits(4) as u32;
            matrix.has_low_bits = reader.bit();
            let is_possible = (0..=self.last_output).contains(&matrix.target) && fraction <= FRACTION_BITS;
            if !is_possible {
                return Err("a matrix is not possible");
            }
            let noises = if self.kind == Kind::Few { NOISES } else { 0 };
            for factor in &mut matrix.factors[..=self.last_output + noises] {
                if reader.bit() {
                    *factor = (reader.signed_bits(fraction + 2) << (FRACTION_BITS - fraction)) as i32;
                }
            }
            if self.kind == Kind::Many {
                let _loudness_of_noise = reader.bits(4);
            }
            self.matrices.push(matrix);
        }
        Ok(())
    }

    /// Reads the samples of a block to their `place` in the unit.
    fn read_block(
        &mut self,
        reader: &mut BitReader<'_>,
        place: Range<usize>,
        planes: &mut Planes,
        makes_sound: bool,
    ) -> Result<(), &'static str> {
        let end = if self.has_checks {
            let bits = reader.bits(16) as usize;
            Some(reader.position() + bits)
        } else {
            None
        };
        let mut low_bits = [0_u16; MOST_UNIT_SAMPLES];
        let with_low_bits = self.matrices.iter().filter(|matrix| matrix.has_low_bits).count() as u32;
        let mut values = [None; MOST];
        let values = &mut values[..self.last + 1 - self.first];
        let channels = self.channels[self.first..].iter().zip(&self.steps[self.first..]);
        for (values, (channel, &step)) in values.iter_mut().zip(channels) {
            *values = Some(channel.values(step)?);
        }
        for index in place.clone() {
            low_bits[index] = reader.bits(with_low_bits) as u16;
            for (values, plane) in values.iter().flatten().zip(&mut planes[self.first..]) {
                plane[index] = values.read(reader)?;
            }
        }
        if reader.is_overrun() {
            return Err("a unit has not enough bits for its sound");
        }
        if let Some(end) = end {
            if reader.position() != end {
                return Err("a block does not end where it tells");
            }
            let _checksum = reader.bits(8);
        }
        for (index, plane) in planes.iter_mut().enumerate().take(self.last + 1).skip(self.first) {
            self.channels[index].undo_prediction(&mut plane[place.clone()], self.steps[index])?;
        }
        if makes_sound {
            self.mix(place.clone(), planes, &low_bits[place], with_low_bits);
        }
        Ok(())
    }

    /// Makes the sound of all channels.
    fn mix(&mut self, place: Range<usize>, planes: &mut Planes, low_bits: &[u16], mut with_low_bits: u32) {
        if self.kind == Kind::Few {
            self.make_noise(&place, planes);
        }
        let mut sums = [0_i64; MOST_UNIT_SAMPLES];
        let sums = &mut sums[..place.len()];
        for matrix in &self.matrices {
            sums.fill(0);
            for (&factor, plane) in matrix.factors.iter().zip(&*planes) {
                if factor != 0 {
                    for (sum, &sample) in sums.iter_mut().zip(&plane[place.clone()]) {
                        *sum += i64::from(factor) * i64::from(sample);
                    }
                }
            }
            let step = self.steps[matrix.target];
            let target = &mut planes[matrix.target][place.clone()];
            for (sample, sum) in target.iter_mut().zip(&*sums) {
                *sample = (sum >> FRACTION_BITS >> step << step) as i32;
            }
            if matrix.has_low_bits {
                with_low_bits -= 1;
                for (sample, bits) in target.iter_mut().zip(low_bits) {
                    *sample += i32::from(bits >> with_low_bits & 1);
                }
            }
        }
    }

    fn make_noise(&mut self, place: &Range<usize>, planes: &mut Planes) {
        const MASK: u32 = (1 << 23) - 1;
        let [first, second] = &mut planes[self.last_output + 1..=self.last_output + NOISES] else {
            return;
        };
        for (first, second) in first[place.clone()].iter_mut().zip(&mut second[place.clone()]) {
            let noise = self.noise;
            *first = i32::from((noise >> 15) as i8) << self.noise_shift;
            *second = i32::from((noise >> 7) as i8) << self.noise_shift;
            let high = noise >> 7 & 0xffff;
            self.noise = (high ^ high << 5 ^ noise << 16) & MASK;
        }
    }
}

/// Of the bits at `place` divided by x^8 + x^4 + x^3 + x^2 + 1.
pub(super) fn remainder(data: &[u8], place: Range<usize>) -> u8 {
    const POLYNOMIAL: u8 = 0x1d;
    place.fold(0, |rest: u8, bit| {
        let bit = data.get(bit / 8).map_or(0, |byte| byte >> (7 - bit % 8) & 1);
        let divisor = if rest & 0x80 == 0 { 0 } else { POLYNOMIAL };
        (rest << 1 | bit) ^ divisor
    })
}

/// Where a substream that begins anew tells what, counted in bits.
#[cfg(feature = "repair")]
pub(super) struct NewStart {
    pub(super) has_checks: usize,
    pub(super) check_of_sound: Range<usize>,
    pub(super) checksum: usize,
    pub(super) channels: usize,
}

#[cfg(feature = "repair")]
impl NewStart {
    /// Behind the flags of the first block.
    pub(super) const MARK: usize = 2;

    pub(super) fn find(data: &[u8]) -> Option<Self> {
        /// Mark, time, channels, noise and largest numbers of bits.
        const HAS_CHECKS: usize = NewStart::MARK + 14 + 16 + 3 * 4 + 4 + 23 + 4 + 3 * 5;
        const CHECK_BITS: usize = 8;
        if !Substream::is_new_start(data) {
            return None;
        }
        let mut reader = BitReader::new(data);
        reader.bits(Self::MARK as u32);
        let state = State::read(&mut reader, data).ok()?;
        Some(Self {
            has_checks: HAS_CHECKS,
            check_of_sound: HAS_CHECKS + 1..HAS_CHECKS + 1 + CHECK_BITS,
            checksum: reader.position() - CHECK_BITS,
            channels: state.last + 1 - state.first,
        })
    }
}

#[derive(Debug, Default)]
pub(super) struct Substream {
    /// `None` until a block begins anew.
    state: Option<State>,
}

impl Substream {
    /// Whether the first block has a header that begins anew.
    pub(super) fn is_new_start(data: &[u8]) -> bool {
        data.first().is_some_and(|first| first >> 6 == 0b11)
    }

    pub(super) const fn is_started(&self) -> bool {
        self.state.is_some()
    }

    pub(super) fn reset(&mut self) {
        self.state = None;
    }

    /// Where the channels go and how many bits they are raised, or lowered below 0.
    pub(super) fn outputs(&self) -> impl Iterator<Item = (usize, i32)> {
        let state = self.state.iter();
        state.flat_map(|state| {
            let outputs = state.outputs.iter().copied().zip(state.shifts);
            outputs.take(state.last_output + 1)
        })
    }

    /// Reads the blocks of a unit, of which each substream has as many samples, and returns their number. The last one of them `makes_sound`.
    pub(super) fn read(
        &mut self,
        data: &[u8],
        planes: &mut Planes,
        most: usize,
        makes_sound: bool,
    ) -> Result<usize, Fault> {
        const NOT_STARTED: &str = "a substream does not begin with a new start";
        let mut reader = BitReader::new(data);
        let mut done = 0;
        loop {
            if reader.bit() {
                if reader.bit() {
                    self.state = Some(State::read(&mut reader, data)?);
                }
                self.state.as_mut().ok_or(NOT_STARTED)?.read_header(&mut reader)?;
            }
            let state = self.state.as_mut().ok_or(NOT_STARTED)?;
            let place = done..done + state.len;
            done = place.end;
            if done > most {
                return Err("the blocks of a unit are longer than it".into());
            }
            state.read_block(&mut reader, place, planes, makes_sound)?;
            if reader.bit() {
                return Ok(done);
            }
        }
    }
}

#[cfg(all(test, feature = "repair"))]
mod tests {
    use super::*;
    use crate::bits::BitWriter;

    /// Encoders leave out what holds anyway: loud sound without a filter needs all bits, which is told by telling nothing.
    #[test]
    fn a_channel_that_is_not_described_has_all_bits() {
        const FIRST_BITS: usize = 2;
        const SAMPLES: [i32; 8] = [0, 1, -1, 5_000_000, -5_000_000, 8_388_607, -8_388_608, 77];
        let mut writer = BitWriter::default();
        // A header that begins anew, with one channel and nothing special.
        writer.push(0b11, FIRST_BITS as u32);
        for (value, bits) in [
            (0x31ea, 14),
            (0, 16),
            (0, 12),
            (0, 4),
            (0, 23),
            (0, 19),
            (0, 9),
            (0, 16),
            (0, 6),
        ] {
            writer.push(value, bits);
        }
        let checksum = remainder(&writer.bytes, FIRST_BITS..writer.count);
        writer.push(checksum.into(), 8);
        // Nothing changes, and nothing is told about the channel. The length stays 8.
        writer.push(0, 6);
        for sample in SAMPLES {
            writer.push((sample + LIMIT as i32).cast_unsigned(), INNER_BITS);
        }
        writer.push(1, 1);
        let mut planes = silent_planes();
        let done = Substream::default().read(&writer.bytes, &mut planes, SAMPLES.len(), true);
        assert_eq!(done.unwrap(), SAMPLES.len());
        assert_eq!(planes[0][..SAMPLES.len()], SAMPLES);
    }
}
