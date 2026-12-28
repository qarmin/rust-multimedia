//! AAC-LC and HE-AAC, ISO/IEC 14496-3 and 13818-7.

pub(crate) mod adts;
mod bands;
mod channel;
mod config;
mod coupling;
mod filterbank;
mod huffman;
mod prediction;
pub(crate) mod probe;
mod program;
#[cfg(feature = "repair")]
pub(crate) mod rewrite;
mod sbr;
mod shaping;
mod stereo;

use alloc::{vec, vec::Vec};
use core::ops::Range;

#[cfg(feature = "repair")]
pub(crate) use self::sbr::Ending;
use self::{
    adts::AdtsHeader,
    bands::{Bands, ObjectType},
    channel::{Channel, LINES, Windows},
    config::{Element, Extension, Kind},
    coupling::{Coupling, Moment, Name},
    filterbank::{Filterbank, Overlap},
    program::{begins_with_single, first_program, skip_program},
    sbr::Replicator,
    stereo::{Mask, Noise},
};
pub(crate) use self::{config::AacConfig, program::start_of_adts};
use super::Decoder;
use crate::{
    bits::BitReader,
    error::{Error, Result},
    media::{Packet, Track},
    samples::{AudioBuffer, Channels},
};

/// What is wrong with a frame.
type Fault = &'static str;

const TAG_BITS: u32 = 4;
/// No channel of its own has this number, so that the noise of a coupled one is another one.
const COUPLED_NUMBER: usize = 1 << 8;
/// The order in which both are to be done is not settled, and no such file is known.
const UNSUPPORTED: Fault = "HE-AAC with channels that are coupled as sound";

/// Elements of a frame.
#[derive(Debug, Clone, Copy)]
enum ElementId {
    Sound(Kind),
    Coupling,
    Data,
    Program,
    Fill,
    End,
}

impl ElementId {
    fn read(reader: &mut BitReader<'_>) -> Self {
        match reader.bits(3) {
            0 => Self::Sound(Kind::Single),
            1 => Self::Sound(Kind::Pair),
            2 => Self::Coupling,
            3 => Self::Sound(Kind::LowFrequency),
            4 => Self::Data,
            5 => Self::Program,
            6 => Self::Fill,
            _ => Self::End,
        }
    }
}

/// What the decoder makes of the core.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Output {
    /// High frequencies are added.
    is_replicated: bool,
    /// The sample rate is twice the one of the core.
    is_doubled: bool,
    /// Two channels are made from one.
    is_stereo: bool,
}

impl Output {
    fn new(wanted: Wanted, config: &AacConfig) -> Self {
        let is_doubled = Some(wanted.sample_rate) == config.sample_rate.checked_mul(2);
        let is_replicated = is_doubled || matches!(config.extension, Extension::Replicated { .. });
        Self {
            is_replicated,
            is_doubled,
            is_stereo: is_replicated && config.is_mono() && wanted.channels == 2,
        }
    }

    const fn factor(self) -> usize {
        if self.is_doubled { 2 } else { 1 }
    }
}

/// What the track says about the output.
#[derive(Debug, Clone, Copy)]
struct Wanted {
    sample_rate: u32,
    channels: u16,
}

/// Channels of one element.
#[derive(Default)]
struct State {
    channels: Vec<Channel>,
    overlaps: Vec<Overlap>,
    replicator: Option<Replicator>,
    is_present: bool,
    /// As the last frame named it. `None` for low frequencies, to which nothing is added.
    name: Option<Name>,
}

impl State {
    fn has_no_bands(&self) -> bool {
        self.channels.iter().all(|channel| channel.windows.bands == 0)
    }
}

pub(crate) struct AacDecoder {
    /// Whether every packet has a header of ADTS.
    has_headers: bool,
    /// Whether a frame had elements that cannot be decoded together.
    is_unsupported: bool,
    /// Whether a frame was right. An element that appears only later is damage.
    has_decoded: bool,
    /// Whether frames are only read, not made to sound.
    is_silent: bool,
    /// Whether somebody needs the sound and not only the verdict.
    is_heard: bool,
    layout: Layout,
    wanted: Wanted,
    filterbank: Filterbank,
}

/// What is needed for a configuration.
struct Layout {
    config: AacConfig,
    output: Output,
    bands: Bands,
    places: Vec<usize>,
    states: Vec<State>,
    /// Those that frames had so far.
    couplings: Vec<Coupling>,
}

impl Layout {
    fn new(config: AacConfig, wanted: Wanted) -> Self {
        let output = Output::new(wanted, &config);
        let states = config.elements.iter().map(|element| {
            let count = if element.kind == Kind::Pair { 2 } else { 1 };
            State {
                channels: (0..count).map(|_| Channel::default()).collect(),
                overlaps: vec![Overlap::default(); count],
                replicator: output
                    .is_replicated
                    .then(|| Replicator::new(config.sample_rate, count, output)),
                is_present: false,
                name: None,
            }
        });
        Self {
            bands: Bands::new(config.object_type, config.sample_rate),
            places: config.places(),
            states: states.collect(),
            couplings: Vec::new(),
            output,
            config,
        }
    }
}

impl Layout {
    /// Whether the last frame had no bands at all.
    fn is_silent(&self) -> bool {
        self.states.iter().all(State::has_no_bands)
    }

    /// What [`AacDecoder::synthesize`] leaves for the next block, without its sound.
    fn skip_sound(&mut self) {
        for state in &mut self.states {
            let is_silent = state.has_no_bands();
            if !state.is_present {
                state.channels.iter_mut().for_each(Channel::silence);
            }
            if let Some(replicator) = &mut state.replicator {
                replicator.end_frame(is_silent);
            }
        }
    }

    /// Forgets the sound of earlier frames.
    fn interrupt(&mut self) {
        for state in &mut self.states {
            state.overlaps.fill_with(Overlap::default);
            state.channels.iter_mut().for_each(Channel::forget);
            if let Some(replicator) = &mut state.replicator {
                replicator.interrupt();
            }
        }
        self.couplings.iter_mut().for_each(Coupling::forget);
    }
}

impl AacDecoder {
    pub(crate) fn new(track: &Track) -> Result<Self> {
        let nothing = AacConfig {
            object_type: ObjectType::LowComplexity,
            sample_rate: track.sample_rate,
            extension: Extension::Untold,
            elements: Vec::new(),
            has_coupling: false,
        };
        let (config, has_headers) = if track.codec_config.is_empty() {
            (Ok(nothing), true)
        } else if let Some(config) = AacConfig::of_adts_start(&track.codec_config) {
            (config, true)
        } else {
            (AacConfig::parse(&track.codec_config), false)
        };
        let wanted = Wanted {
            sample_rate: track.sample_rate,
            channels: track.channels.count(),
        };
        let config = config.map_err(Error::unsupported)?;
        Ok(Self {
            has_headers,
            ..Self::with_config(config, wanted)
        })
    }

    /// For packets without headers.
    fn with_config(config: AacConfig, wanted: Wanted) -> Self {
        Self {
            layout: Layout::new(config, wanted),
            wanted,
            has_headers: false,
            is_unsupported: false,
            has_decoded: false,
            is_silent: false,
            is_heard: true,
            filterbank: Filterbank::new(),
        }
    }

    /// A decoder that only finds out what the frames hold.
    fn new_silent(track: &Track) -> Result<Self> {
        Ok(Self {
            is_silent: true,
            ..Self::new(track)?
        })
    }

    fn decode_adts(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> Result<()> {
        let data = &packet.data;
        let damaged = |fault: Fault| Error::damaged(fault, packet.offset);
        let header = AdtsHeader::parse(data).ok_or_else(|| damaged("the header of a frame is broken"))?;
        let mut config =
            AacConfig::of_adts(header).map_err(|fault| Error::unsupported(fault).at_offset(packet.offset))?;
        if config.elements.is_empty() {
            let body = data.get(header.bytes()..).unwrap_or_default();
            if let Some(program) = first_program(body) {
                config = config.with_program(program.map_err(damaged)?);
            } else if self.layout.config.is_listed() {
                config.elements.clone_from(&self.layout.config.elements);
                config.has_coupling = self.layout.config.has_coupling;
            } else if begins_with_single(body) {
                config = config.with_two_languages();
            }
            if config.elements.is_empty() {
                return Err(damaged("a frame does not tell its channels"));
            }
        }
        if config != self.layout.config {
            self.layout = Layout::new(config, self.wanted);
        }
        if header.frame_bytes() > data.len() {
            return Err(damaged("a frame is cut off"));
        }
        let blocks = header.blocks() as usize;
        let checksum = header.bytes() - AdtsHeader::BYTES;
        // Places of the blocks behind the first one, which also have checksums of their own.
        let places = checksum * (blocks - 1);
        let body = data.get(header.bytes() + places..).unwrap_or_default();
        let gap = if blocks > 1 { checksum } else { 0 };
        self.decode_blocks(body, (blocks, gap), out).map(drop).map_err(damaged)
    }

    /// Films cut from broadcasts go from stereo to more channels, which only the list in a frame tells. Damage looks like one as well, so the whole frame has to fit it to its last byte and to have every element in it.
    fn decode_with_own_program(&mut self, data: &[u8], out: &mut AudioBuffer) -> Option<()> {
        let program = first_program(data)?.ok()?;
        let config = self.layout.config.clone().with_program(program);
        let new = Layout::new(config, self.wanted);
        let old = core::mem::replace(&mut self.layout, new);
        let left = self.decode_blocks(data, (1, 0), out);
        if left == Ok(0) && self.layout.states.iter().all(|state| state.is_present) {
            return Some(());
        }
        self.layout = old;
        None
    }

    /// Decodes blocks with some bytes behind each of them. Returns how many bytes are left.
    fn decode_blocks(
        &mut self,
        data: &[u8],
        (blocks, gap): (usize, usize),
        out: &mut AudioBuffer,
    ) -> Result<usize, Fault> {
        let Layout { config, output, .. } = &self.layout;
        let block_len = LINES * output.factor();
        let channels = if output.is_stereo {
            Channels::STEREO
        } else {
            config.channels()
        };
        let rate = config.sample_rate * output.factor() as u32;
        let mut planes: Vec<_> = out.start_f32(rate, channels, blocks * block_len).collect();
        let mut rest = data;
        for block in 0..blocks {
            let mut reader = BitReader::new(rest);
            let noise = Noise::new(rest);
            self.read_block(&mut reader, noise)?;
            rest = rest.get(reader.align() + gap..).unwrap_or_default();
            if self.is_silent {
                continue;
            }
            if self.is_heard {
                self.synthesize(&mut planes, block * block_len..(block + 1) * block_len);
            } else {
                self.layout.skip_sound();
            }
        }
        Ok(rest.len())
    }

    fn read_block(&mut self, reader: &mut BitReader<'_>, noise: Noise) -> Result<(), Fault> {
        let Layout {
            config,
            bands,
            states,
            couplings,
            ..
        } = &mut self.layout;
        let elements = &config.elements;
        for state in &mut *states {
            state.is_present = false;
            if let Some(replicator) = &mut state.replicator {
                replicator.begin_frame();
            }
        }
        for coupling in &mut *couplings {
            coupling.is_present = false;
        }
        let mut channels = 0;
        // The element that an extension belongs to.
        let mut last = None;
        loop {
            match ElementId::read(reader) {
                ElementId::Sound(kind) => {
                    let tag = reader.bits(TAG_BITS) as u8;
                    let index =
                        place_of(kind, tag, elements, states).ok_or("a frame has more channels than its stream")?;
                    let Some(state) = states.get_mut(index) else {
                        continue;
                    };
                    state.is_present = true;
                    state.name = (kind != Kind::LowFrequency).then_some(Name {
                        is_pair: kind == Kind::Pair,
                        tag,
                    });
                    last = Some(index);
                    match &mut state.channels[..] {
                        [channel] => {
                            channel.read(reader, bands, None)?;
                            noise.fill(channel, channels, &Mask::default(), bands);
                            channel.predict(bands);
                        }
                        [left, right] if kind != Kind::Pair => {
                            left.read(reader, bands, None)?;
                            noise.fill(left, channels, &Mask::default(), bands);
                            left.predict(bands);
                            right.silence();
                        }
                        [left, right] => read_pair(reader, bands, [left, right], (noise, channels))?,
                        _ => {}
                    }
                    channels += state.channels.len();
                }
                ElementId::Coupling => {
                    // Damaged bits look like one now and then.
                    if self.has_decoded && !config.has_coupling && couplings.is_empty() {
                        return Err("a frame has a coupled channel that its stream does not have");
                    }
                    last = None;
                    let coupling = Coupling::next(couplings, reader)?;
                    coupling.read(reader, bands)?;
                    noise.fill(&mut coupling.channel, COUPLED_NUMBER, &Mask::default(), bands);
                    coupling.channel.predict(bands);
                    let is_replicated = states.iter().any(|state| state.replicator.is_some());
                    if coupling.moment == Moment::AsSound && is_replicated && !self.is_silent {
                        self.is_unsupported = true;
                        return Err(UNSUPPORTED);
                    }
                }
                ElementId::Data => {
                    reader.bits(TAG_BITS);
                    let is_aligned = reader.bit();
                    let count = long_count(reader, 8);
                    if is_aligned {
                        reader.align();
                    }
                    reader.skip_far(8 * count);
                }
                ElementId::Program => {
                    let program = skip_program(reader)?;
                    let count = |elements: &[Element]| -> usize {
                        let pairs = elements.iter().filter(|element| element.kind == Kind::Pair);
                        elements.len() + pairs.count()
                    };
                    // Other decoders change to these channels at once.
                    if self.has_decoded && count(&program.elements) != count(elements) {
                        return Err("a frame lists other channels than its stream");
                    }
                }
                ElementId::Fill => {
                    let count = reader.bits(4) as usize;
                    let more = if count == 15 { reader.bits(8) as usize } else { 1 };
                    let end = reader.position() + 8 * (count + more - 1);
                    let replicator = last.and_then(|index| states.get_mut(index)?.replicator.as_mut());
                    if let Some(replicator) = replicator {
                        read_extension(*reader, end, replicator)?;
                    }
                    reader.skip_far(end - reader.position());
                }
                ElementId::End => break,
            }
            if reader.is_overrun() {
                break;
            }
        }
        if reader.is_overrun() {
            return Err("a frame is cut off");
        }
        if channels == 0 {
            return Err("a frame has no sound");
        }
        for coupling in couplings.iter_mut().filter(|coupling| coupling.is_present) {
            coupling.channel.shape(bands);
        }
        for state in states.iter_mut().filter(|state| state.is_present) {
            for (index, channel) in state.channels.iter_mut().enumerate() {
                coupling::shape(couplings, state.name, index, channel, bands);
            }
        }
        Ok(())
    }

    /// Writes one block of all channels.
    fn synthesize(&mut self, planes: &mut [&mut [f32]], block: Range<usize>) {
        let Self { layout, filterbank, .. } = self;
        for coupling in &mut layout.couplings {
            coupling.synthesize(filterbank);
        }
        let mut places = layout.places.iter();
        for state in &mut layout.states {
            let is_silent = state.has_no_bands();
            for (index, (channel, overlap)) in state.channels.iter_mut().zip(&mut state.overlaps).enumerate() {
                if !state.is_present {
                    channel.silence();
                }
                let Some((plane, others)) = places
                    .next()
                    .and_then(|&place| planes.get_mut(place..)?.split_first_mut())
                else {
                    continue;
                };
                let Some(out) = plane.get_mut(block.clone()) else {
                    continue;
                };
                let Some(replicator) = &mut state.replicator else {
                    filterbank.run(&channel.windows, &mut channel.spectrum, overlap, out);
                    if let Some(name) = state.name.filter(|_| state.is_present) {
                        layout
                            .couplings
                            .iter()
                            .for_each(|coupling| coupling.add_sound(name, index, out));
                    }
                    continue;
                };
                let mut core = [0.0; LINES];
                filterbank.run(&channel.windows, &mut channel.spectrum, overlap, &mut core);
                let second = others.first_mut().and_then(|plane| plane.get_mut(block.clone()));
                replicator.run(index, &core, out, second.filter(|_| layout.output.is_stereo));
            }
            if let Some(replicator) = &mut state.replicator {
                replicator.end_frame(is_silent);
            }
        }
    }
}

/// Finds the element of the configuration for one of a frame. Some encoders write the low frequencies as a usual channel, or one channel into a stream with two.
fn place_of(kind: Kind, tag: u8, elements: &[config::Element], states: &[State]) -> Option<usize> {
    let mut places = elements.iter().zip(states);
    let named =
        places.position(|(element, state)| element.kind == kind && element.tag == Some(tag) && !state.is_present);
    if named.is_some() {
        return named;
    }
    let substitutes: &[Kind] = match kind {
        Kind::Single => &[Kind::Single, Kind::LowFrequency, Kind::Pair],
        Kind::LowFrequency => &[Kind::LowFrequency, Kind::Single],
        Kind::Pair => &[Kind::Pair],
    };
    substitutes.iter().find_map(|&substitute| {
        // High frequencies of one channel do not fit those of a pair.
        let fits = |state: &State| kind == substitute || substitute != Kind::Pair || state.replicator.is_none();
        let mut places = elements.iter().zip(states);
        places.position(|(element, state)| element.kind == substitute && !state.is_present && fits(state))
    })
}

/// Reads what a frame says behind an element, when it is about high frequencies.
fn read_extension(mut reader: BitReader<'_>, end: usize, replicator: &mut Replicator) -> Result<(), Fault> {
    const KIND_BITS: usize = 4;
    const REPLICATION: u64 = 13;
    const REPLICATION_WITH_CHECKSUM: u64 = 14;
    if reader.position() + KIND_BITS > end {
        return Ok(());
    }
    match reader.bits(KIND_BITS as u32) {
        REPLICATION => replicator.read(&mut reader, false, end),
        REPLICATION_WITH_CHECKSUM => replicator.read(&mut reader, true, end),
        _ => Ok(()),
    }
}

/// Reads both channels of a pair and undoes what was done to them together, but not yet the shaping of their noise.
fn read_pair(
    reader: &mut BitReader<'_>,
    bands: &Bands,
    [left, right]: [&mut Channel; 2],
    (noise, number): (Noise, usize),
) -> Result<(), Fault> {
    let has_common_windows = reader.bit();
    let mut mask = Mask::default();
    let windows = if has_common_windows {
        let common = Windows::read(reader, bands)?;
        mask = Mask::read(reader, &common)?;
        Some(common)
    } else {
        None
    };
    left.read(reader, bands, windows)?;
    right.read(reader, bands, windows)?;
    noise.fill(left, number, &Mask::default(), bands);
    noise.fill(right, number + 1, &mask, bands);
    if has_common_windows {
        mask.apply(left, right, bands);
    }
    if bands.predicted > 0 {
        left.predict(bands);
        if has_common_windows {
            mask.renew_copies(left, right, bands);
        }
        right.predict(bands);
    }
    Ok(())
}

/// A count whose highest value says that another one is to be added.
fn long_count(reader: &mut BitReader<'_>, bits: u32) -> usize {
    let count = reader.bits(bits) as usize;
    let more = if count == (1 << bits) - 1 {
        reader.bits(8) as usize
    } else {
        0
    };
    count + more
}

impl Decoder for AacDecoder {
    fn decode(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> Result<()> {
        let result = if self.has_headers {
            self.decode_adts(packet, out)
        } else {
            let result = self.decode_blocks(&packet.data, (1, 0), out);
            result.map(drop).or_else(|fault| {
                let changed = self.decode_with_own_program(&packet.data, out);
                changed.ok_or_else(|| Error::damaged(fault, packet.offset))
            })
        };
        self.has_decoded |= result.is_ok();
        result.map_err(|error| {
            self.layout.interrupt();
            if core::mem::take(&mut self.is_unsupported) && !self.has_decoded {
                return Error::unsupported(UNSUPPORTED).at_offset(packet.offset);
            }
            error
        })
    }

    fn verify(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> Result<()> {
        self.is_heard = false;
        let result = self.decode(packet, out);
        self.is_heard = true;
        result
    }

    fn reset(&mut self) {
        self.layout.interrupt();
        let replicators = self
            .layout
            .states
            .iter_mut()
            .filter_map(|state| state.replicator.as_mut());
        replicators.for_each(Replicator::restart);
    }

    fn preroll(&self) -> u32 {
        let output = Output::new(self.wanted, &self.layout.config);
        let mut frames = if output.is_replicated { sbr::PREROLL_FRAMES } else { 1 };
        if self.layout.config.object_type == ObjectType::Main {
            frames = frames.max(prediction::PREROLL_FRAMES);
        }
        frames * (LINES * output.factor()) as u32
    }
}
