//! What makes HE-AAC of AAC: high frequencies made from low ones (spectral band replication, ISO/IEC 14496-3, 4.6.18), and two channels made from one (parametric stereo, 8.6.4).

mod bands;
mod grid;
mod high;
mod levels;
mod parameters;
mod qmf;
#[cfg(feature = "repair")]
mod rewrite;
mod stereo;
mod tables;

use alloc::{boxed::Box, vec::Vec};

#[cfg(feature = "repair")]
pub(crate) use self::rewrite::Ending;
use self::{
    bands::{Bands, Header},
    high::{Channel, Frame, Spectrum},
    levels::Levels,
    parameters::Parameters,
    qmf::{BANDS, LOW_BANDS, SLOTS, Slots, Synthesis},
    stereo::Stereo,
};
use super::{Fault, Output, channel::LINES, long_count};
use crate::bits::BitReader;

/// Frames that are needed before the levels are known for sure after a seek. They are mostly coded as differences to the frame before.
pub(super) const PREROLL_FRAMES: u32 = 32;

/// Adds to the sound of one element of a frame.
pub(super) struct Replicator {
    /// Twice the one of the core.
    rate: u32,
    header: Option<Header>,
    bands: Option<Bands>,
    /// No frame was lost since the header came. Otherwise there may be a newer one, and what makes no sense is not damaged.
    is_trusted: bool,
    /// A silent frame that a repair wrote came last, whose levels are only guessed.
    is_guessed: bool,
    /// This frame has parameters of stereo.
    has_parameters: bool,
    #[cfg(feature = "repair")]
    memory: Option<rewrite::Memory>,
    /// The bands are new since the last frame that had some.
    is_changed: bool,
    /// This frame says something about the high bands.
    is_ready: bool,
    /// This frame says something about high frequencies, even if it cannot be used.
    has_data: bool,
    levels: [Levels; 2],
    channels: Vec<Channel>,
    parameters: Parameters,
    /// Only when two channels are to be made from one.
    stereo: Option<Box<Stereo>>,
    syntheses: Vec<Synthesis>,
    left: Box<Spectrum>,
    right: Box<Spectrum>,
}

impl Replicator {
    /// `core_rate` is the sample rate of the core and `channels` how many of them the element has.
    pub(super) fn new(core_rate: u32, channels: usize, output: Output) -> Self {
        let size = if output.is_doubled { BANDS } else { LOW_BANDS };
        let made = if output.is_stereo { 2 } else { channels };
        Self {
            rate: core_rate.saturating_mul(2),
            header: None,
            bands: None,
            is_trusted: false,
            is_guessed: false,
            has_parameters: false,
            #[cfg(feature = "repair")]
            memory: None,
            is_changed: false,
            is_ready: false,
            has_data: false,
            levels: [Levels::default(), Levels::default()],
            channels: (0..channels).map(|_| Channel::new()).collect(),
            parameters: Parameters::new(),
            stereo: output.is_stereo.then(|| Box::new(Stereo::EQUAL)),
            syntheses: (0..made).map(|_| Synthesis::new(size)).collect(),
            left: Box::new(Slots::SILENCE),
            right: Box::new(Slots::SILENCE),
        }
    }

    /// Forgets the sound of earlier frames.
    pub(super) fn interrupt(&mut self) {
        self.is_ready = false;
        self.channels.fill_with(Channel::new);
        self.forget_levels();
        self.syntheses.iter_mut().for_each(Synthesis::reset);
        if let Some(stereo) = &mut self.stereo {
            **stereo = Stereo::EQUAL;
        }
    }

    fn forget_levels(&mut self) {
        self.is_trusted = false;
        self.is_guessed = false;
        self.levels.iter_mut().for_each(Levels::forget);
        self.parameters.forget();
    }

    /// Forgets everything but the headers, which are not in every frame.
    pub(super) fn restart(&mut self) {
        self.interrupt();
        self.is_changed = true;
        self.levels = [Levels::default(), Levels::default()];
        self.parameters.restart();
    }

    pub(super) fn begin_frame(&mut self) {
        self.is_ready = false;
        self.has_data = false;
        self.has_parameters = false;
        self.parameters.begin();
    }

    pub(super) const fn has_data(&self) -> bool {
        self.has_data
    }

    /// Whether the stream makes two channels from one.
    pub(super) const fn has_stereo(&self) -> bool {
        self.parameters.has_begun()
    }

    /// Reads what a frame adds, up to the bit `end`, behind the number that tells the kind of the extension.
    pub(super) fn read(&mut self, reader: &mut BitReader<'_>, has_checksum: bool, end: usize) -> Result<(), Fault> {
        let result = self.read_levels(reader, has_checksum, end);
        if result.is_err() && (!self.is_trusted || self.is_guessed) {
            self.is_ready = false;
            self.forget_levels();
            return Ok(());
        }
        let levels = self.levels.iter().take(self.channels.len());
        self.is_guessed &= levels.into_iter().any(|levels| levels.is_dependent);
        result
    }

    fn read_levels(&mut self, reader: &mut BitReader<'_>, has_checksum: bool, end: usize) -> Result<(), Fault> {
        const CHECKSUM_BITS: u32 = 10;
        self.has_data = true;
        if has_checksum {
            reader.bits(CHECKSUM_BITS);
        }
        if reader.bit() {
            self.is_trusted = true;
            self.use_header(Header::read(reader))?;
        }
        let (Some(header), Some(bands)) = (&self.header, &self.bands) else {
            // A recording may begin between two headers.
            return Ok(());
        };
        let [left, right] = &mut self.levels;
        let is_pair = self.channels.len() == 2;
        self.is_ready = if is_pair {
            levels::read_pair(reader, header, bands, [left, right])?
        } else {
            levels::read_single(reader, header, bands, left)?
        };
        if reader.bit() && !is_pair {
            self.read_extensions(reader)?;
        }
        if reader.position() > end {
            return Err("the description of high frequencies is cut off");
        }
        Ok(())
    }

    fn read_extensions(&mut self, reader: &mut BitReader<'_>) -> Result<(), Fault> {
        const STEREO: u64 = 2;
        const ID_BITS: usize = 2;
        let bytes = long_count(reader, 4);
        let end = reader.position() + 8 * bytes;
        while reader.position() + 8 <= end {
            if reader.bits(ID_BITS as u32) != STEREO {
                // Of other kinds the length is not known.
                break;
            }
            self.has_parameters = true;
            let result = self.parameters.read(reader);
            if result.is_err() && !self.parameters.is_trusted() {
                self.parameters.forget();
                return Ok(());
            }
            result?;
        }
        if reader.position() > end {
            return Err("the parameters of stereo are cut off");
        }
        reader.skip_far(end - reader.position());
        Ok(())
    }

    fn use_header(&mut self, header: Header) -> Result<(), Fault> {
        match &mut self.bands {
            Some(bands) if bands.is_same_range(&header) => bands.change_limiter(header),
            bands => {
                *bands = None;
                *bands = Some(Bands::new(header, self.rate)?);
                self.is_changed = true;
            }
        }
        self.header = Some(header);
        Ok(())
    }

    /// Makes one channel of the output, or both when there are two from one.
    pub(super) fn run(&mut self, channel: usize, core: &[f32; LINES], out: &mut [f32], second: Option<&mut [f32]>) {
        let (Some(state), Some(levels)) = (self.channels.get_mut(channel), self.levels.get(channel)) else {
            return;
        };
        let frame = match (&self.header, &self.bands) {
            (Some(header), Some(bands)) if self.is_ready => Some(Frame {
                header,
                bands,
                levels,
                is_changed: self.is_changed,
            }),
            _ => None,
        };
        state.run(core, frame, &mut self.left);
        if let (Some(second), Some(stereo)) = (second, &mut self.stereo) {
            let right = if self.parameters.has_begun() {
                stereo.run(&self.parameters, &mut self.left, &mut self.right);
                &self.right
            } else {
                &self.left
            };
            synthesize(self.syntheses.get_mut(1), right, second);
        }
        synthesize(self.syntheses.get_mut(channel), &self.left, out);
    }

    /// `is_silent` tells that the core had no bands at all.
    pub(super) fn end_frame(&mut self, is_silent: bool) {
        if self.is_ready {
            self.is_changed = false;
        }
        let is_silent = is_silent && self.levels.first().is_some_and(|levels| levels.has_mark);
        self.is_guessed |= is_silent;
        // The header in it may be older than one that was lost.
        self.is_trusted &= !is_silent;
        if is_silent && !self.has_parameters {
            self.parameters.forget();
        }
        #[cfg(feature = "repair")]
        self.remember();
        if !self.has_data {
            // Something is missing here, or a repair made the frame silent. The next one may refer to what was lost.
            self.forget_levels();
        }
    }
}

fn synthesize(synthesis: Option<&mut Synthesis>, spectrum: &Spectrum, out: &mut [f32]) {
    let Some(synthesis) = synthesis else {
        return;
    };
    let rows = spectrum.re.iter().zip(&spectrum.im);
    for ((re, im), out) in rows.zip(out.chunks_exact_mut(out.len() / SLOTS)) {
        synthesis.run(re, im, out);
    }
}
