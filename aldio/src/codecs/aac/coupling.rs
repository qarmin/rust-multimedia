//! Channels that are not heard alone but added to others, with a factor for each of them, ISO/IEC 14496-3, 4.6.8.3. Encoders put into them what several channels have in common.

use alloc::vec::Vec;

use super::{
    Fault, TAG_BITS,
    bands::Bands,
    channel::{Channel, Content, LINES, MAX_BANDS, read_difference},
    filterbank::{Filterbank, Overlap},
    huffman::Codebooks,
};
use crate::bits::BitReader;
#[cfg(not(feature = "std"))]
use crate::float::Float as _;

/// How a frame names an element with one or two channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Name {
    pub(super) is_pair: bool,
    pub(super) tag: u8,
}

/// When the channel is added to the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Moment {
    /// To their lines before the filters of the noise shaping.
    #[default]
    BeforeShaping,
    BehindShaping,
    /// To their samples, because its windows are others than theirs.
    AsSound,
}

struct Target {
    name: Name,
    /// Which factors both channels of the element take, `None` for a channel that is left alone.
    lists: [Option<usize>; 2],
}

pub(super) struct Coupling {
    tag: u8,
    pub(super) is_present: bool,
    pub(super) moment: Moment,
    pub(super) channel: Channel,
    targets: Vec<Target>,
    /// For every band, in the order of the coded ones.
    factors: Vec<[f32; MAX_BANDS]>,
    /// Only for one that is added as sound, and only while no frame is without it.
    overlap: Option<Overlap>,
    sound: Vec<f32>,
}

impl Coupling {
    /// The one with the tag that the frame tells next, a new one when there was none before.
    pub(super) fn next<'a>(couplings: &'a mut Vec<Self>, reader: &mut BitReader<'_>) -> Result<&'a mut Self, Fault> {
        let tag = reader.bits(TAG_BITS) as u8;
        let place = couplings.iter().position(|coupling| coupling.tag == tag);
        let place = place.unwrap_or_else(|| {
            couplings.push(Self {
                tag,
                is_present: false,
                moment: Moment::default(),
                channel: Channel::default(),
                targets: Vec::new(),
                factors: Vec::new(),
                overlap: None,
                sound: Vec::new(),
            });
            couplings.len() - 1
        });
        let coupling = couplings.get_mut(place).filter(|coupling| !coupling.is_present);
        coupling.ok_or("a frame has the same coupled channel twice")
    }

    /// Reads what follows the tag.
    pub(super) fn read(&mut self, reader: &mut BitReader<'_>, bands: &Bands) -> Result<(), Fault> {
        let is_sound = reader.bit();
        let count = reader.bits(3) + 1;
        let mut lists = 0;
        let mut next_list = || {
            lists += 1;
            Some(lists - 1)
        };
        self.targets.clear();
        for _ in 0..count {
            let name = Name {
                is_pair: reader.bit(),
                tag: reader.bits(TAG_BITS) as u8,
            };
            let lists = if name.is_pair {
                match [reader.bit(), reader.bit()] {
                    [true, true] => [next_list(), next_list()],
                    [true, false] => [next_list(), None],
                    [false, true] => [None, next_list()],
                    [false, false] => [next_list(); 2],
                }
            } else {
                [next_list(), None]
            };
            self.targets.push(Target { name, lists });
        }
        let follows_shaping = reader.bit();
        self.moment = match (is_sound, follows_shaping) {
            (true, _) => Moment::AsSound,
            (false, true) => Moment::BehindShaping,
            (false, false) => Moment::BeforeShaping,
        };
        let has_sign = reader.bit();
        let step = reader.bits(2) as u32;
        self.channel.read(reader, bands, None)?;

        let codes = &Codebooks::get().scale;
        self.factors.clear();
        // The first ones are not told.
        self.factors.push([1.0; MAX_BANDS]);
        for _ in 1..lists {
            let mut factors = [0.0; MAX_BANDS];
            let is_common = is_sound || reader.bit();
            if is_common {
                factors.fill(factor(read_difference(reader, codes), has_sign, step));
            } else {
                let mut coded = 0;
                let bands = self.channel.bands.iter().zip(&mut factors);
                for (band, value) in bands.take(self.channel.windows.band_count()) {
                    if band.content != Content::Zero {
                        coded += read_difference(reader, codes);
                        *value = factor(coded, has_sign, step);
                    }
                }
            }
            self.factors.push(factors);
        }
        self.is_present = true;
        Ok(())
    }

    /// The factors for a channel of an element. An element may be named more than once.
    fn factors_for(&self, name: Name, channel: usize) -> impl Iterator<Item = &[f32; MAX_BANDS]> {
        let targets = self.targets.iter().filter(move |target| target.name == name);
        targets.filter_map(move |target| self.factors.get((*target.lists.get(channel)?)?))
    }

    fn add_lines(&self, name: Name, index: usize, bands: &Bands, spectrum: &mut [f32; LINES]) {
        for factors in self.factors_for(name, index) {
            for (band, lines) in self.channel.windows.coded_bands(bands) {
                let content = self.channel.bands.get(band).map(|band| band.content);
                // The filters may have moved something into empty bands, which have no factors.
                if content.is_none_or(|content| content == Content::Zero) {
                    continue;
                }
                let factor = factors.get(band).copied().unwrap_or_default();
                let from = self.channel.spectrum.get(lines.clone()).unwrap_or_default();
                let to = spectrum.get_mut(lines).unwrap_or_default();
                for (to, from) in to.iter_mut().zip(from) {
                    *to += factor * from;
                }
            }
        }
    }

    /// Makes the samples of the next block, when the channel is added as sound.
    pub(super) fn synthesize(&mut self, filterbank: &mut Filterbank) {
        if !self.is_present {
            self.forget();
            return;
        }
        if self.moment != Moment::AsSound {
            self.overlap = None;
            return;
        }
        self.sound.resize(LINES, 0.0);
        let overlap = self.overlap.get_or_insert_default();
        filterbank.run(
            &self.channel.windows,
            &mut self.channel.spectrum,
            overlap,
            &mut self.sound,
        );
    }

    /// Adds what [`Self::synthesize`] made to a channel of an element.
    pub(super) fn add_sound(&self, name: Name, index: usize, out: &mut [f32]) {
        if !self.is_present || self.moment != Moment::AsSound {
            return;
        }
        for &[factor, ..] in self.factors_for(name, index) {
            for (to, from) in out.iter_mut().zip(&self.sound) {
                *to += factor * from;
            }
        }
    }

    /// Forgets the sound of earlier frames.
    pub(super) fn forget(&mut self) {
        self.overlap = None;
        self.channel.forget();
    }
}

/// Finishes the lines of a channel: adds all coupled ones to it and runs its filters.
pub(super) fn shape(couplings: &[Coupling], element: Option<Name>, index: usize, channel: &mut Channel, bands: &Bands) {
    let add = |channel: &mut Channel, moment: Moment| {
        let Some(name) = element else {
            return;
        };
        for coupling in couplings {
            if coupling.is_present && coupling.moment == moment {
                coupling.add_lines(name, index, bands, &mut channel.spectrum);
            }
        }
    };
    add(channel, Moment::BeforeShaping);
    channel.shape(bands);
    add(channel, Moment::BehindShaping);
}

/// The lowest bit of a coded factor may be its sign; the others count steps of an eighth to a whole octave down.
fn factor(coded: i32, has_sign: bool, step: u32) -> f32 {
    /// Far more than any encoder needs, but little enough for a finite sum.
    const MOST_OCTAVES: f32 = 60.0;
    let (steps, is_negative) = if has_sign {
        (coded >> 1, coded & 1 != 0)
    } else {
        (coded, false)
    };
    let octaves = -((steps << step) as f32) / 8.0;
    let factor = octaves.clamp(-MOST_OCTAVES, MOST_OCTAVES).exp2();
    if is_negative { -factor } else { factor }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn factors_count_steps_down() {
        assert_eq!(factor(0, false, 0).to_bits(), 1_f32.to_bits());
        let close = |value: f32, wanted: f32| assert!((value - wanted).abs() < 1e-6, "{value} instead of {wanted}");
        close(factor(8, false, 0), 0.5);
        close(factor(-1, false, 3), 2.0);
        close(factor(1, false, 0), (-0.125_f32).exp2());
        close(factor(3, true, 3), -0.5);
        close(factor(2, true, 3), 0.5);
        assert!(factor(-7680, false, 3).is_finite());
    }

    #[cfg(feature = "repair")]
    #[test]
    fn a_coupled_channel_is_added_to_a_pair() {
        use alloc::borrow::Cow;

        use super::super::{AacConfig, AacDecoder, Wanted};
        use crate::{
            bits::BitWriter,
            codecs::Decoder as _,
            media::{Packet, Trim},
            samples::{AudioBuffer, Channel as Plane},
        };

        const PAIR: (u32, u32) = (1, 3);
        const COUPLED: (u32, u32) = (2, 3);
        const END: (u32, u32) = (7, 3);
        const TAG: (u32, u32) = (0, 4);
        // Without bands: gain, windows, count of bands, prediction, pulses, shaping, gain control.
        const EMPTY: [(u32, u32); 7] = [(0, 8), (0, 4), (0, 6), (0, 1), (0, 1), (0, 1), (0, 1)];

        for (is_sound, target) in [(false, 0), (true, 0), (false, 1)] {
            let mut bits = BitWriter::default();
            let mut push = |fields: &[(u32, u32)]| fields.iter().for_each(|&(value, count)| bits.push(value, count));
            push(&[PAIR, TAG, (0, 1)]);
            push(&EMPTY);
            push(&EMPTY);
            // One target, a pair whose channels take factors of their own, in whole octaves.
            push(&[
                COUPLED,
                TAG,
                (u32::from(is_sound), 1),
                (0, 3),
                (1, 1),
                (target, 4),
                (3, 2),
            ]);
            push(&[(0, 1), (0, 1), (3, 2)]);
            // A single band of noise.
            push(&[(120, 8), (0, 4), (1, 6), (0, 1), (13, 4), (1, 5), (256, 9), (0, 3)]);
            if !is_sound {
                push(&[(1, 1)]);
            }
            // The code of the difference 1.
            push(&[(0b1010, 4), END]);

            let config = AacConfig::parse(&[0x12, 0x10]).unwrap();
            let mut decoder = AacDecoder::with_config(
                config,
                Wanted {
                    sample_rate: 44_100,
                    channels: 2,
                },
            );
            let packet = Packet {
                track: 0,
                offset: 0,
                time: None,
                duration: None,
                trim: Trim::default(),
                new_track: None,
                data: Cow::Borrowed(&bits.bytes),
            };
            let mut out = AudioBuffer::default();
            decoder.decode(&packet, &mut out).unwrap();
            let planes: Vec<_> = out.channels().collect();
            let [Plane::F32(left), Plane::F32(right)] = planes[..] else {
                panic!("two channels of floating point are expected");
            };
            let loudest = left.iter().fold(0_f32, |peak, sample| peak.max(sample.abs()));
            assert_eq!(loudest > 0.0, target == 0, "{is_sound} {target}");
            for (left, right) in left.iter().zip(right) {
                assert!((left * 0.5 - right).abs() <= loudest * 1e-6, "{left} and {right}");
            }
        }
    }
}
