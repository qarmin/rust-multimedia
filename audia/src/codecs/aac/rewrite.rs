//! Silent frames.

use alloc::vec::Vec;

#[cfg(any(feature = "mp4", feature = "caf"))]
use super::{AacConfig, Noise, Wanted, config::Extension};
use super::{AacDecoder, Ending, adts::AdtsHeader, config::Kind, program::program_of};
#[cfg(any(feature = "mp4", feature = "caf"))]
use crate::bits::BitReader;
use crate::bits::BitWriter;

/// Numbers of the elements that carry no sound.
const FILL: u32 = 6;
const END: u32 = 7;
#[cfg(any(
    feature = "adx",
    feature = "au",
    feature = "gsm",
    feature = "dsd",
    feature = "wav",
    feature = "aiff",
    feature = "mp4",
    feature = "caf",
    feature = "matroska"
))]
const END_BITS: usize = 3;
/// From this count of an element that fills space on, a second one follows.
const LONG_COUNT: usize = 15;
const MOST_FILL_BYTES: usize = LONG_COUNT + 255 - 1;

impl BitWriter {
    /// A channel without any bands: no gain, one long window and none of the tools.
    fn push_channel(&mut self) {
        self.push(0, 8 + 11 + 3);
    }

    /// An element that holds an extension, when there is one.
    fn push_extension(&mut self, data: &[u8]) {
        if data.is_empty() || data.len() > MOST_FILL_BYTES {
            return;
        }
        self.push(FILL, 3);
        self.push(data.len().min(LONG_COUNT) as u32, 4);
        if data.len() >= LONG_COUNT {
            self.push((data.len() + 1 - LONG_COUNT) as u32, 8);
        }
        for &byte in data {
            self.push(u32::from(byte), 8);
        }
    }
}

/// Puts the list of the channels that `start` ends with, see [`super::start_of_adts`], into a frame without one.
pub(crate) fn with_program(frame: &[u8], start: &[u8]) -> Option<Vec<u8>> {
    let header = AdtsHeader::parse(frame).filter(|header| header.blocks() == 1)?;
    let program = program_of(start.get(AdtsHeader::parse(start)?.bytes()..)?)?;
    let body = frame.get(header.bytes()..)?;
    if program_of(body).is_some() {
        return None;
    }
    Some([&header.with_body(program.len() + body.len()), program, body].concat())
}

impl AacDecoder {
    pub(crate) const fn has_high_bands(&self) -> bool {
        self.layout.output.is_replicated
    }

    /// Whether the channels are known, which only the first frame with a header tells.
    pub(crate) fn is_described(&self) -> bool {
        !self.layout.config.elements.is_empty()
    }

    /// A frame of silence like the last one that was decoded, `None` when that is no frame.
    pub(crate) fn silent_adts(&self, last: &[u8], ending: Ending) -> Option<Vec<u8>> {
        let model = AdtsHeader::parse(last)?;
        let body = last.get(model.bytes()..)?;
        let program = program_of(body).unwrap_or_default();
        let mut bits = self.silent_elements(Some(ending));
        bits.push(END, 3);
        let mut frame = model.with_body(program.len() + bits.bytes.len()).to_vec();
        frame.extend_from_slice(program);
        frame.append(&mut bits.bytes);
        Some(frame)
    }

    /// The shortest silent frame without a header, `None` when frames have headers.
    #[cfg(any(
        feature = "mp4",
        feature = "caf",
        feature = "flv",
        feature = "matroska",
        feature = "mpegts"
    ))]
    pub(crate) fn shortest_silence(&self, ending: Ending) -> Option<Vec<u8>> {
        if self.has_headers {
            return None;
        }
        let mut bits = self.silent_elements(Some(ending));
        bits.push(END, 3);
        Some(bits.bytes)
    }

    /// A decoder of the core alone that only looks where frames end.
    #[cfg(any(feature = "mp4", feature = "caf"))]
    pub(crate) fn measuring(config: AacConfig) -> Self {
        let wanted = Wanted {
            sample_rate: config.sample_rate,
            channels: config.channels().count(),
        };
        let config = AacConfig {
            extension: Extension::Untold,
            ..config
        };
        Self {
            is_silent: true,
            ..Self::with_config(config, wanted)
        }
    }

    /// Bytes of the frame at the start of `data`, which may go on behind it. Only for decoders made by [`Self::measuring`].
    #[cfg(any(feature = "mp4", feature = "caf"))]
    pub(crate) fn measure(&mut self, data: &[u8]) -> Option<usize> {
        let mut reader = BitReader::new(data);
        self.read_block(&mut reader, Noise::new(data)).ok()?;
        Some(reader.align())
    }

    /// A silent frame that takes exactly as many bytes as a damaged one, `None` when they are too few or its header is no good.
    #[cfg(any(
        feature = "adx",
        feature = "au",
        feature = "gsm",
        feature = "dsd",
        feature = "wav",
        feature = "aiff",
        feature = "mp4",
        feature = "caf",
        feature = "matroska"
    ))]
    pub(crate) fn silent_frame(&self, damaged: &[u8]) -> Option<Vec<u8>> {
        if !self.has_headers {
            return self.silent_body(damaged.len());
        }
        let model = AdtsHeader::parse(damaged)?;
        if model.frame_bytes() != damaged.len() || model.blocks() != 1 || !self.is_described() {
            return None;
        }
        let body = self.silent_body(damaged.len() - AdtsHeader::BYTES)?;
        Some([&model.with_body(body.len())[..], &body].concat())
    }

    /// Silence that takes exactly `len` bytes.
    #[cfg(any(
        feature = "adx",
        feature = "au",
        feature = "gsm",
        feature = "dsd",
        feature = "wav",
        feature = "aiff",
        feature = "mp4",
        feature = "caf",
        feature = "matroska"
    ))]
    fn silent_body(&self, len: usize) -> Option<Vec<u8>> {
        /// Of an element that fills space, with a short and a long count.
        const FILL_BITS: usize = 3 + 4;
        const LONG_FILL_BITS: usize = FILL_BITS + 8;
        let most = (len * 8).checked_sub(END_BITS)?;
        let mut bits = self.silent_elements(Some(Ending::Remembered));
        if bits.count > most {
            bits = self.silent_elements(None);
        }
        let mut left = most.checked_sub(bits.count)?;
        while left >= FILL_BITS {
            bits.push(FILL, 3);
            let bytes = if left >= LONG_FILL_BITS + 8 * LONG_COUNT {
                let bytes = ((left - LONG_FILL_BITS) / 8).min(MOST_FILL_BYTES);
                bits.push(LONG_COUNT as u32, 4);
                bits.push((bytes + 1 - LONG_COUNT) as u32, 8);
                bytes
            } else {
                let bytes = ((left - FILL_BITS) / 8).min(LONG_COUNT - 1);
                bits.push(bytes as u32, 4);
                bytes
            };
            for _ in 0..bytes {
                bits.push(0, 8);
            }
            left = len * 8 - END_BITS - bits.count;
        }
        bits.push(END, 3);
        Some(bits.bytes)
    }

    /// Every element of a frame without sound in it, with the high frequencies when they are to be described.
    fn silent_elements(&self, ending: Option<Ending>) -> BitWriter {
        let mut bits = BitWriter::default();
        let mut tags = [0; 3];
        for (element, state) in self.layout.config.elements.iter().zip(&self.layout.states) {
            let [single, pair, low] = &mut tags;
            let (id, tag) = match element.kind {
                Kind::Single => (0, single),
                Kind::Pair => (1, pair),
                Kind::LowFrequency => (3, low),
            };
            bits.push(id, 3);
            bits.push(element.tag.map_or(*tag, u32::from), super::TAG_BITS);
            *tag += 1;
            if element.kind == Kind::Pair {
                // The channels do not share their windows.
                bits.push(0, 1);
                bits.push_channel();
            }
            bits.push_channel();
            let description = ending.zip(state.replicator.as_ref());
            let description = description.map(|(ending, replicator)| replicator.describe_silence(ending));
            bits.push_extension(&description.unwrap_or_default());
        }
        bits
    }
}
