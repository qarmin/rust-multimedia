//! Musepack, streams of the versions 7 and 8: bands as in layer II of MPEG audio with better codes for their samples.

mod books;
mod frame;
pub(crate) mod header;
#[cfg(feature = "repair")]
pub(crate) mod rewrite;
#[cfg(feature = "repair")]
pub(crate) mod rewrite7;
mod sv7;
mod sv8;
mod tables;

use alloc::{boxed::Box, format, vec::Vec};

use self::{
    frame::{Bands, FRAME_LEN, Noise},
    header::{DELAY, FRAME_SAMPLES, Form, Header7, Header8},
    sv7::LastLevels,
};
use super::{Decoder, synthesis::BANDS};
use crate::{
    bits::BitReader,
    control::Cancel,
    error::{Error, Result},
    media::{Packet, Track},
    samples::{AudioBuffer, Channels},
};

/// Both versions always code two; of mono only the first one counts.
const CHANNELS: usize = 2;
/// Samples that reach a later one through the filter.
const FILTER_SAMPLES: u32 = 16 * BANDS as u32;
/// Within so many frames of version 7 every level is written out, if the header says that this can be relied on.
const FAST_SEEK_FRAMES: u32 = 32;
/// Length of a frame of version 7 in front of it.
pub(crate) const LENGTH_BITS: u32 = 20;

/// What is wrong with a frame.
type Fault = &'static str;

const WRONG_LENGTH: Fault = "a frame of Musepack does not fit to its length";

fn checked(form: Form) -> Result<Form> {
    if usize::from(form.highest_band) >= BANDS {
        let what = format!("Musepack with {} bands", form.highest_band + 1);
        return Err(Error::unsupported(what));
    }
    if usize::from(form.channels) > CHANNELS {
        return Err(Error::unsupported(format!("Musepack with {} channels", form.channels)));
    }
    Ok(form)
}

fn checked7(header: &Header7) -> Result<Form> {
    if header.has_intensity {
        return Err(Error::unsupported("Musepack with intensity stereo"));
    }
    checked(header.form)
}

#[derive(Debug)]
pub(super) struct Decoder7 {
    header: Header7,
    bands: Box<Bands>,
    last: LastLevels,
}

impl Decoder7 {
    pub(super) fn new(track: &Track) -> Result<Self> {
        let header = Header7::parse(&track.codec_config, 0)?;
        checked7(&header)?;
        Ok(Self {
            header,
            bands: Box::default(),
            last: LastLevels::default(),
        })
    }

    fn read(&mut self, packet: &Packet<'_>) -> Result<(), Fault> {
        self.bands.clear();
        if packet.data.is_empty() {
            return Ok(());
        }
        // A frame that is damaged leaves the levels as they were, which is near to what they should be.
        let mut last = if packet.time == Some(-(DELAY as i64)) {
            [[Some(0); CHANNELS]; BANDS]
        } else {
            self.last
        };
        let mut reader = BitReader::new(&packet.data);
        let bits = reader.bits(LENGTH_BITS) as usize;
        let mut noise = Noise::new(packet.time);
        sv7::read(&mut reader, self.header.form, &mut last, &mut noise, &mut self.bands)?;
        if reader.position() != LENGTH_BITS as usize + bits || reader.is_overrun() {
            return Err(WRONG_LENGTH);
        }
        self.last = last;
        Ok(())
    }

    fn read_or_reset(&mut self, packet: &Packet<'_>) -> Result<()> {
        self.read(packet).map_err(|fault| {
            self.bands.reset();
            Error::damaged(fault, packet.offset)
        })
    }
}

impl Decoder for Decoder7 {
    fn decode(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> Result<()> {
        self.read_or_reset(packet)?;
        let planes = out.start_f32(self.header.form.sample_rate, Channels::STEREO, FRAME_LEN);
        for (channel, plane) in planes.enumerate() {
            if let Some(plane) = plane.first_chunk_mut() {
                self.bands.play(channel, plane);
            }
        }
        Ok(())
    }

    /// The levels go on from frame to frame, but the filters forget what is far away.
    fn prepare(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer, ahead: u64) -> Result<()> {
        if ahead < FILTER_SAMPLES.into() {
            return self.decode(packet, out);
        }
        self.read_or_reset(packet)?;
        let planes = out.start_f32(self.header.form.sample_rate, Channels::STEREO, FRAME_LEN);
        planes.for_each(|plane| plane.fill(0.0));
        Ok(())
    }

    fn verify(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> Result<()> {
        self.prepare(packet, out, u64::MAX)
    }

    fn reset(&mut self) {
        self.bands.reset();
        self.last = LastLevels::default();
    }

    /// Without a promise of the header a level may count from the start of the file.
    fn preroll(&self) -> u32 {
        if self.header.can_seek_fast {
            FAST_SEEK_FRAMES * FRAME_SAMPLES as u32 + FILTER_SAMPLES
        } else {
            u32::MAX
        }
    }
}

#[derive(Debug)]
pub(super) struct Decoder8 {
    header: Header8,
    cancel: Cancel,
    bands: Box<Bands>,
    /// Grows with the frames that are read, because a few bytes can claim many of them.
    planes: [Vec<f32>; CHANNELS],
    /// Whether somebody needs the sound and not only the verdict.
    is_heard: bool,
}

impl Decoder8 {
    pub(super) fn new(track: &Track, cancel: &Cancel) -> Result<Self> {
        let header = Header8::parse(&track.codec_config, 0)?;
        checked(header.form)?;
        Ok(Self {
            header,
            cancel: cancel.clone(),
            bands: Box::default(),
            planes: Default::default(),
            is_heard: true,
        })
    }

    fn read(&mut self, packet: &Packet<'_>) -> Result<()> {
        let faulty = |fault| Error::damaged(fault, packet.offset);
        let form = self.header.form;
        let told = packet.duration.map(|duration| duration / FRAME_SAMPLES);
        let frames = told.unwrap_or(self.header.packet_frames);
        let bits = packet.data.len() * 8;
        let mut reader = BitReader::new(&packet.data);
        let mut state = sv8::Packet::default();
        let mut noise = Noise::new(packet.time);
        for frame in 0..frames {
            self.cancel.check()?;
            self.bands.clear();
            let start = reader.position();
            let result = state.read(&mut reader, form, &mut noise, &mut self.bands);
            // The last packet of a stream without a length has fewer frames, and up to 7 bits behind them.
            if told.is_none() && frame > 0 && bits - start < 8 && (result.is_err() || reader.is_overrun()) {
                return Ok(());
            }
            result.map_err(faulty)?;
            if reader.is_overrun() {
                return Err(faulty(WRONG_LENGTH));
            }
            for (channel, plane) in self.planes.iter_mut().enumerate().take(form.channels.into()) {
                let old_len = plane.len();
                plane.resize(old_len + FRAME_LEN, 0.0);
                if self.is_heard
                    && let Some(plane) = plane.last_chunk_mut()
                {
                    self.bands.play(channel, plane);
                }
            }
        }
        if bits - reader.position() < 8 {
            Ok(())
        } else {
            Err(faulty(WRONG_LENGTH))
        }
    }
}

impl Decoder for Decoder8 {
    fn decode(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> Result<()> {
        self.planes.iter_mut().for_each(Vec::clear);
        if let Err(error) = self.read(packet) {
            self.bands.reset();
            return Err(error);
        }
        let Form {
            sample_rate, channels, ..
        } = self.header.form;
        let len = self.planes.first().map_or(0, Vec::len);
        let outputs = out.start_f32(sample_rate, Channels::new(channels), len);
        for (output, plane) in outputs.zip(&self.planes) {
            output.copy_from_slice(plane);
        }
        Ok(())
    }

    fn verify(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> Result<()> {
        self.is_heard = false;
        let result = self.decode(packet, out);
        self.is_heard = true;
        result
    }

    fn reset(&mut self) {
        self.bands.reset();
    }

    fn preroll(&self) -> u32 {
        FILTER_SAMPLES
    }
}
