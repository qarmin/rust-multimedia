//! Apple Lossless.

mod predictor;
mod residual;
#[cfg(all(
    feature = "repair",
    any(
        feature = "wav",
        feature = "aiff",
        feature = "caf",
        feature = "mp4",
        feature = "matroska"
    )
))]
pub(crate) mod rewrite;

use self::residual::Rates;
use super::Decoder;
use crate::{
    bits::BitReader,
    error::{Error, Result},
    media::{Packet, Track},
    samples::{AudioBuffer, Channels, Speakers},
};

/// What is wrong with a packet.
type Fault = &'static str;

/// `ALACSpecificConfig`
#[derive(Debug, Clone, Copy)]
pub(crate) struct AlacConfig {
    /// Samples of one channel in every packet but the last one.
    pub(crate) frame_samples: u32,
    pub(crate) bits: u8,
    pub(crate) sample_rate: u32,
    channels: u8,
    rates: Rates,
}

/// Far more than any encoder uses.
const MAX_FRAME_SAMPLES: u32 = 1 << 16;
const TAG_BITS: u32 = 4;

impl AlacConfig {
    pub(crate) const BYTES: usize = 24;

    pub(crate) fn parse(data: &[u8]) -> Result<Self, Fault> {
        let data: &[u8; Self::BYTES] = data.first_chunk().ok_or("the configuration of ALAC is too short")?;
        let [
            f0,
            f1,
            f2,
            f3,
            version,
            bits,
            history,
            start,
            limit,
            channels,
            _,
            _,
            _,
            _,
            _,
            _,
            _,
            _,
            _,
            _,
            r0,
            r1,
            r2,
            r3,
        ] = *data;
        let config = Self {
            frame_samples: u32::from_be_bytes([f0, f1, f2, f3]),
            bits,
            sample_rate: u32::from_be_bytes([r0, r1, r2, r3]),
            channels,
            rates: Rates { history, start, limit },
        };
        let is_known = version == 0
            && matches!(bits, 16 | 20 | 24 | 32)
            && (1..=8).contains(&channels)
            && (1..=MAX_FRAME_SAMPLES).contains(&config.frame_samples)
            && (1..=31).contains(&limit)
            && config.sample_rate > 0;
        is_known.then_some(config).ok_or("the configuration of ALAC is wrong")
    }

    /// Loudspeakers in the order in which packets hold them.
    fn speakers(self) -> &'static [Speakers] {
        const ORDER: [Speakers; 8] = [
            Speakers::FRONT_CENTER,
            Speakers::FRONT_LEFT,
            Speakers::FRONT_RIGHT,
            Speakers::BACK_LEFT,
            Speakers::BACK_RIGHT,
            Speakers::LOW_FREQUENCY,
            Speakers::LOW_FREQUENCY,
            Speakers::LOW_FREQUENCY,
        ];
        const FOUR: [Speakers; 4] = [
            Speakers::FRONT_CENTER,
            Speakers::FRONT_LEFT,
            Speakers::FRONT_RIGHT,
            Speakers::BACK_CENTER,
        ];
        const SEVEN: [Speakers; 7] = [
            Speakers::FRONT_CENTER,
            Speakers::FRONT_LEFT,
            Speakers::FRONT_RIGHT,
            Speakers::BACK_LEFT,
            Speakers::BACK_RIGHT,
            Speakers::BACK_CENTER,
            Speakers::LOW_FREQUENCY,
        ];
        const EIGHT: [Speakers; 8] = [
            Speakers::FRONT_CENTER,
            Speakers::FRONT_LEFT_OF_CENTER,
            Speakers::FRONT_RIGHT_OF_CENTER,
            Speakers::FRONT_LEFT,
            Speakers::FRONT_RIGHT,
            Speakers::BACK_LEFT,
            Speakers::BACK_RIGHT,
            Speakers::LOW_FREQUENCY,
        ];
        match self.channels {
            2 => ORDER.get(1..3).unwrap_or_default(),
            4 => &FOUR,
            7 => &SEVEN,
            8 => &EIGHT,
            count => ORDER.get(..usize::from(count)).unwrap_or_default(),
        }
    }

    pub(crate) fn channels(self) -> Channels {
        let speakers = self.speakers().iter();
        Channels::at_speakers(speakers.fold(Speakers::default(), |all, &one| all.with(one)))
    }

    /// Place in the output of each channel of a packet.
    fn places(self) -> Vec<usize> {
        let speakers = self.speakers();
        let place = |speaker: &Speakers| speakers.iter().filter(|other| other.mask() < speaker.mask()).count();
        speakers.iter().map(place).collect()
    }
}

/// How a channel was predicted.
#[derive(Debug, Clone, Copy, Default)]
struct Prediction {
    /// Whether differences of neighbours were predicted.
    is_double: bool,
    shift: u32,
    history_factor: u32,
    count: usize,
    factors: [i16; 32],
}

impl Prediction {
    fn read(reader: &mut BitReader<'_>) -> Self {
        let mut prediction = Self {
            is_double: reader.bits(4) != 0,
            shift: reader.bits(4) as u32,
            history_factor: reader.bits(3) as u32,
            count: reader.bits(5) as usize,
            factors: [0; 32],
        };
        for factor in prediction.factors.iter_mut().take(prediction.count) {
            *factor = reader.signed_bits(16) as i16;
        }
        prediction
    }
}

pub(crate) struct AlacDecoder {
    config: AlacConfig,
    places: Vec<usize>,
    /// The channels of an element.
    room: [Vec<i32>; 2],
}

/// Coded samples of one or two channels.
struct Element {
    samples: usize,
    /// Low bits of every sample that are stored apart from the rest.
    low_bits: u32,
    is_plain: bool,
}

/// Length of a packet that is shorter than the others, which it tells itself.
pub(crate) fn told_samples(packet: &[u8]) -> Option<u32> {
    /// Kind and number of the first element, and bits without a meaning.
    const START_BITS: u32 = 3 + 4 + 12;
    /// Of low bits that are stored apart, and whether the samples are plain.
    const FORM_BITS: u32 = 2 + 1;
    let mut reader = BitReader::new(packet);
    reader.bits(START_BITS);
    let has_length = reader.bit();
    reader.bits(FORM_BITS);
    has_length.then(|| reader.bits(u32::BITS) as u32)
}

impl AlacDecoder {
    pub(crate) fn new(track: &Track) -> Result<Self> {
        let config = AlacConfig::parse(&track.codec_config).map_err(|fault| Error::damaged(fault, 0))?;
        Ok(Self {
            config,
            places: config.places(),
            room: Default::default(),
        })
    }

    /// Returns the number of bits up to the end of the last channel.
    fn decode_packet(&mut self, data: &[u8], out: &mut AudioBuffer) -> Result<usize, Fault> {
        let mut reader = BitReader::new(data);
        let config = self.config;
        let mut len = None;
        let mut planes: Vec<&mut [i32]> = Vec::new();
        let mut out = Some(out);
        let mut channel = 0;
        while channel < self.places.len() {
            let count = match reader.bits(3) {
                0 | 3 => 1,
                1 => 2,
                4 => {
                    skip_data(&mut reader);
                    continue;
                }
                6 => {
                    skip_fill(&mut reader);
                    continue;
                }
                7 => return Err("a packet has fewer channels than its stream"),
                _ => return Err("a packet has an element of an unknown kind"),
            };
            if reader.is_overrun() {
                return Err("a packet is cut off");
            }
            let element = read_header(&mut reader, config)?;
            let samples = *len.get_or_insert(element.samples);
            if element.samples != samples {
                return Err("the channels of a packet have different lengths");
            }
            if let Some(out) = out.take() {
                planes = out
                    .start_int(config.sample_rate, config.channels(), config.bits, samples)
                    .collect();
            }
            self.read_samples(&mut reader, &element, count)?;
            for room in self.room.iter().take(count) {
                let place = self
                    .places
                    .get(channel)
                    .ok_or("a packet has more channels than its stream")?;
                if let Some(plane) = planes.get_mut(*place) {
                    plane.copy_from_slice(room);
                }
                channel += 1;
            }
        }
        Ok(reader.position())
    }

    /// Bytes of the packet at the start of `data`, which may go on behind it. Its sound is in `out` then.
    #[cfg(all(feature = "repair", any(feature = "caf", feature = "mp4")))]
    pub(crate) fn measure(&mut self, data: &[u8], out: &mut AudioBuffer) -> Option<usize> {
        let position = self.decode_packet(data, out).ok()?;
        let mut reader = BitReader::new(data);
        reader.skip_far(position);
        loop {
            if reader.is_overrun() {
                return None;
            }
            match reader.bits(3) {
                4 => skip_data(&mut reader),
                6 => skip_fill(&mut reader),
                7 => return (!reader.is_overrun()).then(|| reader.align()),
                _ => return None,
            }
        }
    }

    /// Reads the channels of an element into `room`.
    fn read_samples(&mut self, reader: &mut BitReader<'_>, element: &Element, count: usize) -> Result<(), Fault> {
        let bits = u32::from(self.config.bits);
        let channels = self.room.get_mut(..count).unwrap_or_default();
        for channel in &mut *channels {
            channel.resize(element.samples, 0);
        }
        if element.is_plain {
            for index in 0..element.samples {
                for channel in &mut *channels {
                    if let Some(sample) = channel.get_mut(index) {
                        *sample = reader.signed_bits(bits) as i32;
                    }
                }
            }
            return if reader.is_overrun() {
                Err("a packet is cut off")
            } else {
                Ok(())
            };
        }
        let mix_shift = reader.bits(8) as u32;
        let mix_factor = reader.signed_bits(8);
        let mut predictions = [Prediction::default(); 2];
        for prediction in predictions.iter_mut().take(count) {
            *prediction = Prediction::read(reader);
        }
        let mut low = *reader;
        reader.skip_far(element.low_bits as usize * element.samples * count);
        // The difference of two channels needs one bit more.
        let coded_bits = bits - element.low_bits + (count as u32 - 1);
        for (channel, prediction) in channels.iter_mut().zip(&mut predictions) {
            self.config
                .rates
                .read(reader, prediction.history_factor, coded_bits, channel)?;
            if prediction.is_double {
                predictor::sum_up(channel, coded_bits);
            }
            let factors = prediction.factors.get_mut(..prediction.count).unwrap_or_default();
            predictor::run(channel, factors, prediction.shift, coded_bits);
        }
        if let [left, right] = channels
            && mix_factor != 0
        {
            if mix_shift > 31 {
                return Err("the channels of a packet are joined in an unknown way");
            }
            for (left, right) in left.iter_mut().zip(&mut *right) {
                let difference = *right;
                let share = (mix_factor * i64::from(difference)) >> mix_shift;
                let first = left.wrapping_add(difference).wrapping_sub(share as i32);
                (*left, *right) = (first, first.wrapping_sub(difference));
            }
        }
        if element.low_bits > 0 {
            for index in 0..element.samples {
                for channel in &mut *channels {
                    if let Some(sample) = channel.get_mut(index) {
                        *sample = *sample << element.low_bits | low.bits(element.low_bits) as i32;
                    }
                }
            }
        }
        // Damage may make samples that are longer than the format says.
        if bits < i32::BITS
            && channels
                .iter()
                .flatten()
                .any(|&sample| sample >> (bits - 1) != sample >> 31)
        {
            return Err("a sample has too many bits");
        }
        Ok(())
    }
}

fn read_header(reader: &mut BitReader<'_>, config: AlacConfig) -> Result<Element, Fault> {
    const UNUSED_BITS: u32 = 12;
    reader.bits(TAG_BITS);
    if reader.bits(UNUSED_BITS) != 0 {
        return Err("the header of a packet is broken");
    }
    let has_length = reader.bit();
    let low_bits = reader.bits(2) as u32 * 8;
    let is_plain = reader.bit();
    let samples = if has_length {
        reader.bits(32) as u32
    } else {
        config.frame_samples
    };
    if samples > config.frame_samples {
        return Err("a packet is longer than allowed");
    }
    if low_bits >= u32::from(config.bits) {
        return Err("a packet has more low bits than its samples");
    }
    Ok(Element {
        samples: samples as usize,
        low_bits,
        is_plain,
    })
}

fn skip_data(reader: &mut BitReader<'_>) {
    reader.bits(TAG_BITS);
    let is_aligned = reader.bit();
    let count = reader.bits(8) as usize;
    let more = if count == 255 { reader.bits(8) as usize } else { 0 };
    if is_aligned {
        reader.align();
    }
    reader.skip_far(8 * (count + more));
}

fn skip_fill(reader: &mut BitReader<'_>) {
    let count = reader.bits(4) as usize;
    let more = if count == 15 { reader.bits(8) as usize } else { 1 };
    reader.skip_far(8 * (count + more - 1));
}

impl Decoder for AlacDecoder {
    fn decode(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> Result<()> {
        self.decode_packet(&packet.data, out)
            .map(drop)
            .map_err(|fault| Error::damaged(fault, packet.offset))
    }

    fn reset(&mut self) {}
}
