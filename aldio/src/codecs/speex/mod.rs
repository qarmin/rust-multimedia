//! Speex, a codec for speech: a narrow band of 4 kHz, and up to two more on top of it, each as wide as all below.

mod enhance;
mod filter;
pub(crate) mod head;
mod high;
mod lines;
mod narrow;
mod shapes;
mod stereo;
mod tables;

use alloc::{boxed::Box, vec::Vec};

use self::{
    head::{Head, MOST_FRAMES},
    high::{High, MODE_BITS},
    narrow::Narrow,
    stereo::Stereo,
};
use super::Decoder;
use crate::{
    bits::BitReader,
    error::{Error, Result},
    media::{Packet, Track},
    samples::{AudioBuffer, Channels},
};

/// Of a frame.
const SUBFRAMES: usize = 4;
/// Samples of a frame of the ultra wide form.
const MOST_FRAME: usize = 640;
const MOST_BYTES: usize = 1 << 18;
/// The fewest bits of a frame; what is shorter only fills the last byte.
const LEAST_BITS: usize = 5;
const FULL_SCALE: f32 = 32768.0;

/// What a layer hands over to the one above.
#[derive(Debug, Clone)]
struct Band {
    sound: [f32; MOST_FRAME],
    /// The part before the filters that no prediction tells.
    innovation: [f32; MOST_FRAME],
    /// Of the sound before the filters, for each subframe.
    levels: [f32; SUBFRAMES],
    /// Gain of the filters where the band ends.
    ends: [f32; SUBFRAMES],
    /// Only noise was sent, and nothing will follow until somebody speaks.
    is_paused: bool,
}

/// Everything that depends on earlier packets.
#[derive(Debug, Clone)]
struct State {
    narrow: Narrow,
    layers: Vec<High>,
    stereo: Stereo,
}

impl State {
    fn new(layers: usize) -> Self {
        Self {
            narrow: Narrow::new(layers > 0),
            layers: (0..layers).map(|index| High::new(index > 0)).collect(),
            stereo: Stereo::default(),
        }
    }
}

#[derive(Debug)]
pub(crate) struct SpeexDecoder {
    sample_rate: u32,
    has_two_channels: bool,
    layers: usize,
    /// Of every packet, `None` when they tell themselves.
    frames: Option<u32>,
    state: State,
    band: Box<Band>,
    sounds: [Vec<f32>; 2],
}

impl SpeexDecoder {
    /// Without a description it is the form in files of Flash: wide, with one channel.
    pub(crate) fn new(track: &Track) -> Result<Self> {
        let head = if track.codec_config.is_empty() {
            None
        } else {
            let head = Head::parse(&track.codec_config).map_err(|what| Error::damaged(what, 0))?;
            if !head.is_known() {
                return Err(Error::unsupported("another version of Speex"));
            }
            Some(head)
        };
        let layers = head.map_or(1, |head| head.layers as usize);
        Ok(Self {
            sample_rate: track.sample_rate,
            has_two_channels: head.is_some_and(|head| head.channels > 1),
            layers,
            frames: head.map(|head| head.frames),
            state: State::new(layers),
            band: Box::new(Band {
                sound: [0.0; MOST_FRAME],
                innovation: [0.0; MOST_FRAME],
                levels: [0.0; SUBFRAMES],
                ends: [0.0; SUBFRAMES],
                is_paused: false,
            }),
            sounds: [Vec::new(), Vec::new()],
        })
    }

    fn decode_packet(&mut self, data: &[u8]) -> Result<(), &'static str> {
        const TOO_SHORT: &str = "a packet is shorter than its frames";
        let bits = data.len() * 8;
        let mut reader = BitReader::new(data);
        for sound in &mut self.sounds {
            sound.clear();
        }
        for _ in 0..self.frames.unwrap_or(MOST_FRAMES) {
            let Some(mode) = next_frame(&mut reader, bits, &mut self.state.stereo)? else {
                break;
            };
            self.state.narrow.decode(&mut reader, mode, &mut self.band);
            let mut is_broken = self.state.narrow.is_broken();
            for layer in &mut self.state.layers {
                let is_told = reader.position() < bits && starts_with_one(&mut reader);
                layer.decode(&mut reader, is_told, &mut self.band)?;
                is_broken |= layer.is_broken();
            }
            if reader.is_overrun() {
                return Err(TOO_SHORT);
            }
            if is_broken {
                return Err("a packet describes endlessly loud sound");
            }
            let frame = self.band.sound.get(..narrow::FRAME << self.layers).unwrap_or_default();
            let [left, right] = &mut self.sounds;
            if self.has_two_channels {
                self.state.stereo.split(frame, left, right);
            } else {
                left.extend_from_slice(frame);
            }
        }
        // The last packet may have fewer frames than the others, but the file takes it to be as long.
        let len = self.frames.unwrap_or(1) as usize * (narrow::FRAME << self.layers);
        for sound in &mut self.sounds {
            sound.resize(sound.len().max(len), 0.0);
        }
        Ok(())
    }
}

/// Reads the bit that announces a layer, and leaves it when it is the first one of the next frame.
fn starts_with_one(reader: &mut BitReader<'_>) -> bool {
    let mut ahead = *reader;
    let is_one = ahead.bit();
    if is_one {
        *reader = ahead;
    }
    is_one
}

/// The way in which the narrow band of the next frame is coded, `None` behind the last one. Skips layers that belong to no known band and messages, of which only the one about stereo counts.
fn next_frame(reader: &mut BitReader<'_>, bits: usize, stereo: &mut Stereo) -> Result<Option<u8>, &'static str> {
    /// Of a layer with its first bit, by its mode.
    const LAYER_BITS: [usize; 5] = [4, 36, 112, 192, 352];
    const MOST_LAYERS: u32 = 2;
    const NARROW_MODES: u8 = 8;
    const OF_APPLICATION: u8 = 13;
    const MESSAGE: u8 = 14;
    const END: u8 = 15;
    loop {
        let mut layers = 0;
        loop {
            if reader.is_overrun() {
                return Err("a packet ends inside of a message");
            }
            if bits - reader.position() < LEAST_BITS {
                return Ok(None);
            }
            if !reader.bit() {
                break;
            }
            layers += 1;
            let mode = reader.bits(MODE_BITS) as usize;
            let len = LAYER_BITS.get(mode).filter(|_| layers <= MOST_LAYERS);
            let len = len.ok_or("a packet has an unknown layer")?;
            reader.skip_far(len - 1 - MODE_BITS as usize);
        }
        match reader.bits(4) as u8 {
            mode @ 0..=NARROW_MODES => return Ok(Some(mode)),
            OF_APPLICATION => {
                // The count of bytes, then five bits that libspeex skips too.
                let bytes = reader.bits(4) as usize;
                reader.skip_far(5 + 8 * bytes);
            }
            MESSAGE => skip_message(reader, stereo),
            END => return Ok(None),
            _ => return Err("a packet has an unknown mode"),
        }
    }
}

fn skip_message(reader: &mut BitReader<'_>, stereo: &mut Stereo) {
    const STEREO: u64 = 9;
    let bits = match reader.bits(4) {
        STEREO => {
            stereo.read(reader);
            return;
        }
        0..2 => 1,
        2..8 => 4,
        8..10 => Stereo::BITS as usize,
        10..12 => 16,
        12..14 => 32,
        _ => 64,
    };
    reader.skip_far(bits);
}

impl Decoder for SpeexDecoder {
    fn decode(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> Result<()> {
        if packet.data.len() > MOST_BYTES {
            return Err(Error::limit("the size of a packet of Speex", MOST_BYTES).at_offset(packet.offset));
        }
        if let Err(what) = self.decode_packet(&packet.data) {
            // What the damaged packet left behind would be heard for long.
            self.reset();
            return Err(Error::damaged(what, packet.offset));
        }
        let len = self.sounds[0].len();
        let count = if self.has_two_channels { 2 } else { 1 };
        let channels = out.start_f32(self.sample_rate, Channels::new(count), len);
        for (channel, sound) in channels.zip(&self.sounds) {
            for (out, sample) in channel.iter_mut().zip(sound) {
                *out = sample / FULL_SCALE;
            }
        }
        Ok(())
    }

    fn reset(&mut self) {
        self.state = State::new(self.layers);
    }

    /// One second.
    fn preroll(&self) -> u32 {
        self.sample_rate
    }
}
