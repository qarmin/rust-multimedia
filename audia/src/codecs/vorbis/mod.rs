//! Vorbis I.

mod codebook;
mod floor;
pub(crate) mod headers;
mod residue;
#[cfg(all(feature = "repair", any(feature = "ogg", feature = "matroska")))]
mod rewrite;

use alloc::vec::Vec;

use self::{
    codebook::bits_for,
    floor::Shape,
    headers::{Identification, Mode, Setup},
    residue::Room,
};
use super::Decoder;
#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::{
    error::{Error, Result},
    low_bits::LowBitReader,
    mdct::Dct4,
    media::{Packet, Track},
    samples::{AudioBuffer, Channels},
    simd,
};

/// What is wrong with a packet.
type Fault = &'static str;

/// Values of all vectors of a codebook, far more than any encoder uses.
const MAX_TABLE_VALUES: usize = 1 << 20;
const MAX_CHANNELS: usize = 32;

/// How packets begin, which is enough to know their lengths.
#[derive(Debug, Clone)]
pub(crate) struct Modes {
    blocks: [u16; 2],
    modes: Vec<Mode>,
}

/// The start of a packet of sound.
struct Start {
    mode: usize,
    is_long: bool,
}

impl Modes {
    /// Reads the configuration of a track.
    pub(crate) fn parse(config: &[u8]) -> Result<Self, Fault> {
        let [identification, _, setup] = headers::split(config).ok_or("the headers of Vorbis are incomplete")?;
        let identification = Identification::parse(identification)?;
        let setup = Setup::parse(setup, usize::from(identification.channels))?;
        Ok(Self {
            blocks: identification.blocks,
            modes: setup.modes,
        })
    }

    fn start(&self, reader: &mut LowBitReader<'_>) -> Result<Start, Fault> {
        if reader.bit() {
            return Err("a packet is not one of sound");
        }
        let mode = reader.bits(bits_for(self.modes.len() as u32 - 1)) as usize;
        let is_long = self
            .modes
            .get(mode)
            .ok_or("a packet has a mode that does not exist")?
            .is_long;
        if is_long {
            // Whether the blocks on both sides are long, which their packets tell as well.
            reader.bits(2);
        }
        if reader.is_overrun() {
            return Err("a packet is cut off");
        }
        Ok(Start { mode, is_long })
    }

    pub(crate) const fn longest_block(&self) -> u16 {
        self.blocks[1]
    }

    /// Samples of the block in a packet. Two blocks that follow each other give a quarter of the samples of both.
    pub(crate) fn block(&self, packet: &[u8]) -> Option<u16> {
        let start = self.start(&mut LowBitReader::new(packet)).ok()?;
        Some(self.block_of(&start))
    }

    const fn block_of(&self, start: &Start) -> u16 {
        if start.is_long { self.blocks[1] } else { self.blocks[0] }
    }
}

/// Tells how long packets are that are read one after the other.
#[cfg(feature = "mp4")]
#[derive(Debug, Clone)]
pub(crate) struct Lengths {
    modes: Modes,
    last: Option<u16>,
}

#[cfg(feature = "mp4")]
impl Lengths {
    pub(crate) fn new(config: &[u8]) -> Option<Self> {
        let modes = Modes::parse(config).ok()?;
        Some(Self { modes, last: None })
    }

    /// Samples in the packet, `None` for a broken one and the first one.
    pub(crate) fn next(&mut self, packet: &[u8]) -> Option<u32> {
        let block = self.modes.block(packet)?;
        let before = self.last.replace(block)?;
        Some((u32::from(before) + u32::from(block)) / 4)
    }

    pub(crate) const fn forget(&mut self) {
        self.last = None;
    }
}

/// Whether all packets end in their last byte, which with the headers of another stream only some do by chance.
#[cfg(all(feature = "repair", feature = "ogg"))]
pub(crate) fn are_read_to_the_end<'a>(first: &[u8], tables: &[u8], packets: impl Iterator<Item = &'a [u8]>) -> bool {
    /// Shorter ones may be silent, which says nothing.
    const LEAST_BYTES: usize = 8;
    const LEAST_PACKETS: usize = 3;
    const MOST_PACKETS: usize = 64;
    /// More than any code has, so that one which goes on behind the end is seen.
    const PADDING: [u8; 8] = [0; 8];
    let Ok(mut decoder) = VorbisDecoder::with_headers(first, tables) else {
        return false;
    };
    decoder.is_heard = false;
    let mut count = 0;
    let telling = packets.filter(|packet| packet.len() >= LEAST_BYTES);
    telling.take(MOST_PACKETS).all(|packet| {
        count += 1;
        let padded = [packet, &PADDING].concat();
        let mut reader = LowBitReader::new(&padded);
        let result = decoder.read_packet(&mut reader);
        result.is_ok() && reader.position().div_ceil(8) == packet.len()
    }) && count >= LEAST_PACKETS
}

#[derive(Debug, Default)]
struct Channel {
    spectrum: Vec<f32>,
    /// The second half of the last block, before its window.
    last: Vec<f32>,
    floor: Option<Shape>,
}

pub(super) struct VorbisDecoder {
    identification: Identification,
    setup: Setup,
    modes: Modes,
    transforms: [Dct4; 2],
    /// Rising halves of the windows.
    slopes: [Vec<f32>; 2],
    channels: Vec<Channel>,
    /// Samples of the last block, `None` when there is none.
    last_block: Option<usize>,
    room: Room,
    /// Halves of the current block.
    left: Vec<f32>,
    right: Vec<f32>,
    /// Whether somebody needs the sound and not only the verdict.
    is_heard: bool,
}

impl VorbisDecoder {
    pub(super) fn new(track: &Track) -> Result<Self> {
        let headers = headers::split(&track.codec_config);
        let [first, _, third] = headers.ok_or_else(|| Error::damaged("the headers of Vorbis are incomplete", 0))?;
        Self::with_headers(first, third)
    }

    fn with_headers(first: &[u8], third: &[u8]) -> Result<Self> {
        let damaged = |fault: Fault| Error::damaged(fault, 0);
        let identification = Identification::parse(first).map_err(damaged)?;
        let count = usize::from(identification.channels);
        if count > MAX_CHANNELS {
            return Err(Error::limit("the number of channels", MAX_CHANNELS as u64));
        }
        let setup = Setup::parse(third, count).map_err(damaged)?;
        let half = identification.blocks.map(|block| usize::from(block) / 2);
        Ok(Self {
            identification,
            modes: Modes {
                blocks: identification.blocks,
                modes: setup.modes.clone(),
            },
            setup,
            transforms: half.map(Dct4::new),
            slopes: half.map(slope),
            channels: (0..count).map(|_| Channel::default()).collect(),
            last_block: None,
            room: Room::default(),
            left: Vec::new(),
            right: Vec::new(),
            is_heard: true,
        })
    }

    /// The spectra without their sound.
    #[cfg(all(feature = "repair", feature = "ogg"))]
    fn read_packet(&mut self, reader: &mut LowBitReader<'_>) -> Result<(), Fault> {
        let start = self.modes.start(reader)?;
        self.clear(usize::from(self.modes.block_of(&start)) / 2);
        self.read_spectra(reader, start.mode)
    }

    fn clear(&mut self, half: usize) {
        for channel in &mut self.channels {
            channel.spectrum.clear();
            channel.spectrum.resize(half, 0.0);
        }
    }

    fn decode_packet(&mut self, data: &[u8], out: &mut AudioBuffer) -> Result<(), Fault> {
        let mut reader = LowBitReader::new(data);
        let start = self.modes.start(&mut reader)?;
        let size = usize::from(start.is_long);
        let block = self.modes.block_of(&start);
        let half = usize::from(block) / 2;
        self.clear(half);
        let result = self.read_spectra(&mut reader, start.mode);
        if !self.is_heard {
            self.skip_block(half, out);
            return result;
        }
        if result.is_err() {
            self.channels.iter_mut().for_each(|channel| channel.spectrum.fill(0.0));
        }
        self.overlap(size, half, out);
        result
    }

    #[expect(
        clippy::indexing_slicing,
        reason = "indexes come from tables that the setup has checked"
    )]
    fn read_spectra(&mut self, reader: &mut LowBitReader<'_>, mode: usize) -> Result<(), Fault> {
        let Setup {
            books,
            floors,
            residues,
            mappings,
            modes,
        } = &self.setup;
        let mapping = &mappings[modes[mode].mapping];
        for (channel, &part) in self.channels.iter_mut().zip(&mapping.parts) {
            channel.floor = floors[mapping.coders[part].0].read(reader, books)?;
        }
        let mut has_sound: Vec<_> = self.channels.iter().map(|channel| channel.floor.is_some()).collect();
        for &[first, second] in &mapping.couplings {
            let either = has_sound[first] || has_sound[second];
            (has_sound[first], has_sound[second]) = (either, either);
        }
        for (part, &(_, residue)) in mapping.coders.iter().enumerate() {
            let members = self.channels.iter_mut().zip(&has_sound).zip(&mapping.parts);
            let mut spectra: Vec<_> = members
                .filter(|&(_, &of)| of == part)
                .map(|((channel, &has_sound), _)| has_sound.then_some(&mut channel.spectrum[..]))
                .collect();
            residues[residue].read(reader, books, &mut spectra, &mut self.room)?;
        }
        if !self.is_heard {
            return Ok(());
        }
        for &coupling in mapping.couplings.iter().rev() {
            let Ok([first, second]) = self.channels.get_disjoint_mut(coupling) else {
                continue;
            };
            let (first, second) = (&mut first.spectrum, &mut second.spectrum);
            simd::dispatch!(separate, (first: &mut [f32], second: &mut [f32]));
        }
        for (channel, &part) in self.channels.iter_mut().zip(&mapping.parts) {
            match &channel.floor {
                Some(shape) => floors[mapping.coders[part].0].apply(shape, &mut channel.spectrum),
                None => channel.spectrum.fill(0.0),
            }
        }
        Ok(())
    }

    /// Samples between the middle of the last block, which is replaced, and that of the new one.
    fn follow(&mut self, half: usize) -> (Option<usize>, usize) {
        let last = self.last_block.replace(half);
        (last, last.map_or(0, |last| usize::midpoint(last, half)))
    }

    fn skip_block(&mut self, half: usize, out: &mut AudioBuffer) {
        let (_, len) = self.follow(half);
        let _ = out.start_f32(self.identification.sample_rate, self.identification.layout(), len);
    }

    /// Transforms the spectra and joins them with the last block. The first block gives no samples yet.
    #[expect(clippy::indexing_slicing, reason = "all lengths follow from the two sizes of blocks")]
    fn overlap(&mut self, size: usize, half: usize, out: &mut AudioBuffer) {
        let (last, len) = self.follow(half);
        let overlap = last.map_or(half, |last| last.min(half));
        let slope = &self.slopes[usize::from(overlap * 2 != usize::from(self.identification.blocks[0]))];
        let layout = self.identification.layout();
        let mut planes: Vec<_> = out.start_f32(self.identification.sample_rate, layout, len).collect();
        let order = Channels::vorbis_order(self.channels.len());
        let (before, after) = (last.map_or(0, |last| (last - overlap) / 2), (half - overlap) / 2);
        self.left.resize(half, 0.0);
        // Without samples there are no planes, but the block has to be kept.
        for index in 0..self.channels.len() {
            let channel = &mut self.channels[order.get(index).copied().unwrap_or(index)];
            self.transforms[size].run(&mut channel.spectrum);
            self.right.resize(half, 0.0);
            Dct4::unfold(&channel.spectrum, &mut self.left, &mut self.right);
            let old = &channel.last;
            if last.is_some() {
                let (flat, rest) = planes[index].split_at_mut(before);
                flat.copy_from_slice(&old[..before]);
                let (joined, flat) = rest.split_at_mut(overlap);
                let (old, new) = (&old[before..before + overlap], &self.left[after..after + overlap]);
                simd::dispatch!(cross, (joined: &mut [f32], old: &[f32], new: &[f32], slope: &[f32]));
                flat.copy_from_slice(&self.left[after + overlap..]);
            }
            core::mem::swap(&mut channel.last, &mut self.right);
        }
    }
}

/// Goes from the last block to the new one; `slope` is the rising half of the window.
#[inline(always)]
fn cross(joined: &mut [f32], old: &[f32], new: &[f32], slope: &[f32]) {
    let falling = old.iter().zip(slope.iter().rev());
    for (to, ((old, down), (new, up))) in joined.iter_mut().zip(falling.zip(new.iter().zip(slope))) {
        *to = old * down + new * up;
    }
}

/// Turns magnitude and angle into two channels.
#[inline(always)]
fn separate(first: &mut [f32], second: &mut [f32]) {
    for (first, second) in first.iter_mut().zip(second) {
        let (magnitude, angle) = (*first, *second);
        let other = if (magnitude > 0.0) == (angle > 0.0) {
            magnitude - angle
        } else {
            magnitude + angle
        };
        (*first, *second) = if angle > 0.0 {
            (magnitude, other)
        } else {
            (other, magnitude)
        };
    }
}

/// The rising half of a window.
fn slope(half: usize) -> Vec<f32> {
    use core::f64::consts::FRAC_PI_2;
    let position = |index: usize| (index as f64 + 0.5) / half as f64;
    (0..half)
        .map(|index| (FRAC_PI_2 * (FRAC_PI_2 * position(index)).sin().powi(2)).sin() as f32)
        .collect()
}

impl Decoder for VorbisDecoder {
    fn decode(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> Result<()> {
        self.decode_packet(&packet.data, out)
            .map_err(|fault| Error::damaged(fault, packet.offset))
    }

    fn verify(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> Result<()> {
        self.is_heard = false;
        let result = self.decode(packet, out);
        self.is_heard = true;
        result
    }

    fn reset(&mut self) {
        self.last_block = None;
    }
}
