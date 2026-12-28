//! ADPCM: the codecs of Microsoft, of IMA (also called DVI) in the forms of WAV and of QuickTime, and of CRI ADX, whose packets are one block, that of Flash, whose packets have several, and those of ITU-T for telephones, of Yamaha, Creative and Dialogic and DFPWM, whose packets are any part of the stream.

mod adx;
mod dfpwm;
mod flash;
mod g722;
mod g726;
mod ima;
mod ima_bits;
mod microsoft;
mod nibbles;
#[cfg(all(feature = "repair", feature = "wav"))]
pub(crate) mod steps;

use alloc::{boxed::Box, format, vec, vec::Vec};

use super::Decoder;
use crate::{
    error::{Error, Result},
    media::{AdpcmKind, Codec, Packet, Track},
    samples::{AudioBuffer, Channels},
};

/// What is wrong with a block.
type Fault = &'static str;

const TOO_SHORT: Fault = "a block of ADPCM is too short";

/// Kinds with a state go on from the last block.
#[derive(Debug)]
enum Engine {
    Microsoft(Vec<[i32; 2]>),
    Ima,
    ImaOf(u8),
    QuickTime(Vec<ima::State>),
    Adx(adx::Filter, Vec<adx::State>),
    G722(Box<g722::State>),
    G726(g726::Codes, Box<g726::State>),
    Dfpwm(dfpwm::State),
    Nibbles(nibbles::Scheme, Vec<nibbles::State>),
    Flash,
}

/// Containers tell the size of a block with 16 bits, or have far shorter ones.
const MOST_BYTES: usize = 1 << 20;

#[derive(Debug)]
pub(super) struct AdpcmDecoder {
    kind: AdpcmKind,
    sample_rate: u32,
    channels: Channels,
    engine: Engine,
}

impl AdpcmDecoder {
    pub(super) fn new(track: &Track, kind: AdpcmKind) -> Result<Self> {
        let channels = track.channels;
        let count = usize::from(channels.count());
        let max_channels = match kind {
            AdpcmKind::Microsoft => microsoft::MAX_CHANNELS,
            AdpcmKind::G722 | AdpcmKind::G726 { .. } | AdpcmKind::Dfpwm => 1,
            AdpcmKind::Yamaha | AdpcmKind::Creative | AdpcmKind::Dialogic | AdpcmKind::Flash => 2,
            AdpcmKind::Ima | AdpcmKind::ImaOf { .. } | AdpcmKind::QuickTime | AdpcmKind::Adx => u16::MAX,
        };
        if count == 0 || channels.count() > max_channels {
            return Err(Error::unsupported(format!("{} with {channels}", Codec::Adpcm(kind))));
        }
        let nibbles = |scheme: nibbles::Scheme| Engine::Nibbles(scheme, vec![scheme.start(); count]);
        let engine = match kind {
            AdpcmKind::Microsoft => Engine::Microsoft(microsoft::coefficients(&track.codec_config)),
            AdpcmKind::Ima => Engine::Ima,
            AdpcmKind::ImaOf { bits } if AdpcmKind::IMA_BITS.contains(&bits) => Engine::ImaOf(bits),
            AdpcmKind::ImaOf { bits } => return Err(Error::unsupported(format!("IMA ADPCM with {bits} bits"))),
            AdpcmKind::QuickTime => Engine::QuickTime(vec![ima::State::default(); count]),
            AdpcmKind::Adx => Engine::Adx(
                adx::Filter::parse(&track.codec_config)?,
                vec![adx::State::default(); count],
            ),
            AdpcmKind::G722 => Engine::G722(Box::default()),
            AdpcmKind::G726 { bits, endian } if AdpcmKind::G726_BITS.contains(&bits) => {
                Engine::G726(g726::Codes { bits, endian }, Box::default())
            }
            AdpcmKind::Dfpwm => Engine::Dfpwm(dfpwm::State::default()),
            AdpcmKind::Yamaha => nibbles(nibbles::Scheme::Yamaha),
            AdpcmKind::Creative => nibbles(nibbles::Scheme::Creative),
            AdpcmKind::Dialogic => nibbles(nibbles::Scheme::Dialogic),
            AdpcmKind::Flash => Engine::Flash,
            AdpcmKind::G726 { bits, .. } => return Err(Error::unsupported(format!("G.726 with {bits} bits"))),
        };
        Ok(Self {
            kind,
            sample_rate: track.sample_rate,
            channels,
            engine,
        })
    }

    fn decode_block(&mut self, data: &[u8], outputs: &mut [&mut [i32]]) -> Result<(), Fault> {
        match &mut self.engine {
            Engine::Microsoft(coefficients) => microsoft::decode(data, coefficients, outputs),
            Engine::Ima => ima::decode_wav(data, outputs),
            Engine::ImaOf(bits) => ima_bits::decode(data, *bits, outputs),
            Engine::QuickTime(states) => ima::decode_quicktime(data, states, outputs),
            Engine::Adx(filter, states) => adx::decode(data, *filter, states, outputs),
            Engine::G722(state) => {
                for out in outputs {
                    g722::decode(data, state, out);
                }
                Ok(())
            }
            Engine::G726(codes, state) => {
                for out in outputs {
                    g726::decode(data, *codes, state, out);
                }
                Ok(())
            }
            Engine::Dfpwm(state) => {
                for out in outputs {
                    dfpwm::decode(data, state, out);
                }
                Ok(())
            }
            Engine::Nibbles(scheme, states) => {
                nibbles::decode(data, *scheme, states, outputs);
                Ok(())
            }
            Engine::Flash => flash::decode(data, outputs),
        }
    }
}

impl Decoder for AdpcmDecoder {
    fn decode(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> Result<()> {
        if packet.data.len() > MOST_BYTES {
            return Err(Error::limit("the size of a block", MOST_BYTES).at_offset(packet.offset));
        }
        let (bytes, channels) = (packet.data.len() as u64, self.channels.count());
        let samples = match (self.kind, packet.data.first()) {
            (AdpcmKind::Flash, Some(&first)) => {
                AdpcmKind::flash_samples(AdpcmKind::flash_code_bits(first), bytes, channels)
            }
            _ => self.kind.samples_in(bytes, channels),
        };
        let damaged = |fault| Error::damaged(fault, packet.offset);
        if samples == 0 {
            return Err(damaged(TOO_SHORT));
        }
        let outputs = out.start_int(
            self.sample_rate,
            self.channels,
            self.kind.sample_bits(),
            samples as usize,
        );
        self.decode_block(&packet.data, &mut outputs.collect::<Vec<_>>())
            .map_err(damaged)
    }

    fn reset(&mut self) {
        match &mut self.engine {
            Engine::Microsoft(_) | Engine::Ima | Engine::ImaOf(_) | Engine::Flash => {}
            Engine::QuickTime(states) => states.fill_with(Default::default),
            Engine::Adx(_, states) => states.fill_with(Default::default),
            Engine::G722(state) => **state = Default::default(),
            Engine::G726(_, state) => **state = Default::default(),
            Engine::Dfpwm(state) => *state = Default::default(),
            Engine::Nibbles(scheme, states) => states.fill(scheme.start()),
        }
    }

    /// Some kinds forget how they started, but never quite. Those of nibbles only add, so they are decoded from the start of the sound.
    fn preroll(&self) -> u32 {
        const ADX_SAMPLES: u32 = 2048;
        const TELEPHONE_SAMPLES: u32 = 8192;
        match self.engine {
            Engine::Microsoft(_) | Engine::Ima | Engine::ImaOf(_) | Engine::QuickTime(_) | Engine::Flash => 0,
            Engine::Adx(..) => ADX_SAMPLES,
            Engine::G722(_) | Engine::G726(..) | Engine::Dfpwm(_) => TELEPHONE_SAMPLES,
            Engine::Nibbles(..) => u32::MAX,
        }
    }
}
