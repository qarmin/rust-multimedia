//! Reads the blocks of a frame and makes their spectra.
#![expect(
    clippy::indexing_slicing,
    reason = "channels, blocks and lines are below the lengths of the arrays"
)]

use alloc::{vec, vec::Vec};

use super::{
    Fault,
    allocation::{BANDS, LINES, Model},
    coded::Coded,
    extension::{Extension, Levels, extend},
    header::{FULL_CHANNELS, FrameHeader, Stream},
    joining::{Joining, Joint, Shares, read_shares, separate, split},
    lines::Codes,
    noise::Noise,
    plan::{ALL_CHANNELS, JOINT, LOW, Offsets, Plan, Strategy},
};
use crate::bits::BitReader;
#[cfg(not(feature = "std"))]
use crate::float::Float as _;

const LOW_LINES: usize = 7;
const PARTS: usize = 18;

/// What a channel with all frequencies has besides.
#[derive(Debug, Clone, Default)]
struct Full {
    is_split: bool,
    has_noise: bool,
    is_joined: bool,
    /// Whether [`Self::shares`] belong to the frame.
    has_shares: bool,
    shares: Shares,
    is_extended: bool,
    has_levels: bool,
    levels: Levels,
}

/// Everything that a block may take over from the one before.
#[derive(Debug, Clone)]
pub(super) struct Blocks {
    coded: Vec<Coded>,
    full: [Full; FULL_CHANNELS],
    gains: [f32; 2],
    /// The gains stay at 1.
    is_full_range: bool,
    joining: Joining,
    is_joined: bool,
    has_leaks: bool,
    has_signs: bool,
    is_inverted: [bool; PARTS],
    is_sum: [bool; 4],
    extension: Extension,
    is_extended: bool,
    model: Option<Model>,
    coarse_offset: Option<i32>,
    noise: Noise,
}

/// The spectrum of one channel.
pub(super) struct Spectrum<'a> {
    pub(super) lines: &'a mut [f32; LINES],
    pub(super) is_split: bool,
}

impl Blocks {
    /// Every frame starts anew.
    pub(super) fn new(seed: u32, is_full_range: bool) -> Self {
        Self {
            coded: vec![Coded::default(); ALL_CHANNELS],
            full: Default::default(),
            gains: [1.0; 2],
            is_full_range,
            joining: Joining::default(),
            is_joined: false,
            has_leaks: false,
            has_signs: false,
            is_inverted: [false; PARTS],
            is_sum: [false; 4],
            extension: Extension::default(),
            is_extended: false,
            model: None,
            coarse_offset: None,
            noise: Noise::new(seed),
        }
    }

    pub(super) fn read(
        &mut self,
        header: &FrameHeader,
        plan: &Plan,
        block: usize,
        reader: &mut BitReader<'_>,
    ) -> Result<(), Fault> {
        let channels = header.full_channels();
        for full in &mut self.full[..channels] {
            full.is_split = plan.has_switches && reader.bit();
        }
        for full in &mut self.full[..channels] {
            full.has_noise = !plan.has_noise_flags || reader.bit();
        }
        for gain in &mut self.gains[..if header.mode == 0 { 2 } else { 1 }] {
            let told = read_gain(reader);
            if !self.is_full_range {
                *gain = told.unwrap_or(*gain);
            }
        }
        if header.is_enhanced {
            self.read_extension(channels, header.mode == 1, block, reader)?;
        }
        self.read_joining(header, plan, block, reader)?;
        if header.mode == 2 {
            self.read_sums(header, block, reader)?;
        }
        self.read_exponents(header, plan, block, reader)?;
        self.read_model(header, plan, block, reader)?;
        if plan.has_corrections && reader.bit() {
            self.read_corrections(channels, reader)?;
        }
        if plan.has_padding && reader.bit() {
            let bytes = reader.bits(9) as usize;
            reader.skip_far(bytes * 8);
        }
        self.read_values(header, plan, block, reader)
    }

    /// The channels that are in use, in the order in which most things are told.
    fn channels(&self, header: &FrameHeader) -> impl Iterator<Item = usize> + use<> {
        let joint = self.is_joined.then_some(JOINT);
        let low = header.has_low_channel.then_some(LOW);
        joint.into_iter().chain(0..header.full_channels()).chain(low)
    }

    fn read_extension(
        &mut self,
        channels: usize,
        is_mono: bool,
        block: usize,
        reader: &mut BitReader<'_>,
    ) -> Result<(), Fault> {
        if block == 0 || reader.bit() {
            self.is_extended = reader.bit();
            for full in &mut self.full[..channels] {
                full.is_extended = self.is_extended && (is_mono || reader.bit());
            }
            if self.is_extended {
                self.extension.read(reader)?;
            }
        }
        for full in &mut self.full[..channels] {
            if !full.is_extended {
                full.has_levels = false;
            } else if !full.has_levels || reader.bit() {
                full.has_levels = true;
                full.levels.read(reader, &self.extension);
            }
        }
        Ok(())
    }

    fn read_joining(
        &mut self,
        header: &FrameHeader,
        plan: &Plan,
        block: usize,
        reader: &mut BitReader<'_>,
    ) -> Result<(), Fault> {
        const FEWEST_JOINED: usize = 2;
        let channels = header.full_channels();
        let is_stereo = header.mode == 2;
        let is_told = if header.is_enhanced {
            plan.joining[block]
        } else {
            reader.bit().then(|| reader.bit())
        };
        if block == 0 && is_told.is_none() && !header.is_enhanced {
            return Err(Fault::Damaged("the first block does not tell how channels are joined"));
        }
        if let Some(is_joined) = is_told {
            self.is_joined = is_joined;
            self.coded[JOINT].is_stale = true;
            if !is_joined {
                self.has_leaks = false;
                self.has_signs = false;
                for full in &mut self.full {
                    (full.is_joined, full.has_shares) = (false, false);
                }
                return Ok(());
            }
            if header.is_enhanced && reader.bit() {
                return Err(Fault::Unsupported("AC-3 with enhanced coupling"));
            }
            for full in &mut self.full[..channels] {
                full.is_joined = header.is_enhanced && is_stereo || reader.bit();
            }
            if self.full.iter().filter(|full| full.is_joined).count() < FEWEST_JOINED && !header.is_enhanced {
                return Err(Fault::Damaged("less than two channels are joined"));
            }
            self.has_signs = is_stereo && reader.bit();
            let extension = self.is_extended.then_some(&self.extension);
            self.joining.read(reader, extension, header.is_enhanced)?;
        }
        if !self.is_joined {
            return Ok(());
        }
        let bands = self.joining.count_bands();
        let mut is_new = false;
        for full in &mut self.full[..channels] {
            if !full.is_joined {
                full.has_shares = false;
                continue;
            }
            let is_first = !full.has_shares;
            if header.is_enhanced && is_first || reader.bit() {
                read_shares(reader, bands, &mut full.shares);
                full.has_shares = true;
                is_new = true;
            } else if is_first {
                return Err(Fault::Damaged("a joined channel has no share"));
            }
        }
        if self.has_signs && is_new {
            for is_inverted in &mut self.is_inverted[..bands] {
                *is_inverted = reader.bit();
            }
        }
        Ok(())
    }

    fn read_sums(&mut self, header: &FrameHeader, block: usize, reader: &mut BitReader<'_>) -> Result<(), Fault> {
        let is_implied = header.is_enhanced && block == 0;
        if !(is_implied || reader.bit()) {
            return if block == 0 {
                Err(Fault::Damaged("the first block does not tell which bands are sums"))
            } else {
                Ok(())
            };
        }
        let bands = if self.is_joined {
            match self.joining.first_part {
                0 => 2,
                1 | 2 => 3,
                _ => 4,
            }
        } else if self.is_extended && self.extension.start_code < 2 {
            3
        } else {
            4
        };
        self.is_sum = [false; 4];
        for is_sum in &mut self.is_sum[..bands] {
            *is_sum = reader.bit();
        }
        Ok(())
    }

    fn read_exponents(
        &mut self,
        header: &FrameHeader,
        plan: &Plan,
        block: usize,
        reader: &mut BitReader<'_>,
    ) -> Result<(), Fault> {
        const WIDEST: usize = 60;
        let channels = header.full_channels();
        let mut strategies = plan.strategies[block];
        if !header.is_enhanced {
            for channel in self.channels(header) {
                let bits = if channel == LOW { 1 } else { 2 };
                strategies[channel] = Strategy::from_code(reader.bits(bits));
            }
        }
        for channel in 0..channels {
            if strategies[channel] == Strategy::Reuse {
                continue;
            }
            let full = &self.full[channel];
            self.coded[channel].demand.end = if full.is_joined {
                self.joining.lines().start
            } else if full.is_extended {
                self.extension.start()
            } else {
                let code = reader.bits(6) as usize;
                if code > WIDEST {
                    return Err(Fault::Damaged("a channel is wider than possible"));
                }
                (code + 12) * 3 + 37
            };
        }
        self.coded[LOW].demand.end = LOW_LINES;
        if self.is_joined {
            let core::ops::Range { start, end } = self.joining.lines();
            let demand = &mut self.coded[JOINT].demand;
            if strategies[JOINT] == Strategy::Reuse && (demand.start, demand.end) != (start, end) {
                return Err(Fault::Damaged("the joint channel has no exponents"));
            }
            (demand.start, demand.end) = (start, end);
        }
        for channel in self.channels(header) {
            let coded = &mut self.coded[channel];
            let strategy = strategies[channel];
            if strategy == Strategy::Reuse {
                if !coded.has_exponents {
                    return Err(Fault::Damaged("a channel has no exponents"));
                }
                continue;
            }
            coded.read_exponents(strategy, channel == JOINT, reader)?;
            if channel < FULL_CHANNELS {
                // The range of the sound, which only matters for integers.
                reader.bits(2);
            }
        }
        Ok(())
    }

    fn read_model(
        &mut self,
        header: &FrameHeader,
        plan: &Plan,
        block: usize,
        reader: &mut BitReader<'_>,
    ) -> Result<(), Fault> {
        let used: Vec<_> = self.channels(header).collect();
        let is_plain = !header.is_enhanced;
        if plan.has_model {
            if reader.bit() {
                let codes = [2, 2, 2, 2, 3].map(|bits| reader.bits(bits) as usize);
                self.model = Some(Model::new(codes, header.rate_code));
                self.set_stale();
            }
        } else if self.model.is_none() {
            self.model = Some(Model::new(Model::USUAL, header.rate_code));
        }
        match plan.offsets {
            Offsets::Frame(coarse, fine) => {
                self.coarse_offset = Some(coarse);
                for &channel in &used {
                    self.coded[channel].fine_offset = fine;
                }
            }
            Offsets::Block | Offsets::Channels => {
                if header.is_enhanced && block == 0 || reader.bit() {
                    self.coarse_offset = Some(reader.bits(6) as i32);
                    let shared = (plan.offsets == Offsets::Block).then(|| reader.bits(4) as i32);
                    for &channel in &used {
                        let coded = &mut self.coded[channel];
                        coded.fine_offset = shared.unwrap_or_else(|| reader.bits(4) as i32);
                        if is_plain {
                            coded.demand.fast_gain = reader.bits(3) as usize;
                        }
                    }
                    self.set_stale();
                }
            }
        }
        if header.is_enhanced {
            const USUAL_GAIN: usize = 4;
            let is_told = plan.has_fast_gains && reader.bit();
            for &channel in &used {
                let gain = if is_told { reader.bits(3) as usize } else { USUAL_GAIN };
                let coded = &mut self.coded[channel];
                coded.is_stale |= coded.demand.fast_gain != gain;
                coded.demand.fast_gain = gain;
            }
            if header.stream == Stream::Independent && reader.bit() {
                // For those who make AC-3 of it.
                reader.bits(10);
            }
        }
        if self.is_joined {
            let is_implied = header.is_enhanced && !self.has_leaks;
            if is_implied || reader.bit() {
                self.has_leaks = true;
                let joint = &mut self.coded[JOINT];
                joint.demand.leaks = [3, 3].map(|bits| ((reader.bits(bits) as i32) << 8) + 768);
                joint.is_stale = true;
            } else if !self.has_leaks {
                return Err(Fault::Damaged("the joint channel has no start of its mask"));
            }
        }
        Ok(())
    }

    fn set_stale(&mut self) {
        for coded in &mut self.coded {
            coded.is_stale = true;
        }
    }

    fn read_corrections(&mut self, channels: usize, reader: &mut BitReader<'_>) -> Result<(), Fault> {
        const REUSE: u64 = 0;
        const NEW: u64 = 1;
        const NONE: u64 = 2;
        let joint = self.is_joined.then_some(JOINT);
        let told: Vec<_> = joint
            .into_iter()
            .chain(0..channels)
            .map(|channel| (channel, reader.bits(2)))
            .collect();
        for (channel, state) in told {
            let coded = &mut self.coded[channel];
            coded.is_stale = true;
            match state {
                REUSE => {}
                NEW => coded.corrections = Some(read_correction(reader)?),
                NONE => coded.corrections = None,
                _ => return Err(Fault::Damaged("corrections of the mask have a reserved state")),
            }
        }
        Ok(())
    }

    fn read_values(
        &mut self,
        header: &FrameHeader,
        plan: &Plan,
        block: usize,
        reader: &mut BitReader<'_>,
    ) -> Result<(), Fault> {
        let (Some(model), Some(coarse)) = (self.model, self.coarse_offset) else {
            return Err(Fault::Damaged("the first block does not tell how bits are shared out"));
        };
        // This special case means that nothing has any bits.
        let is_silent = coarse == 0
            && self
                .channels(header)
                .all(|channel| self.coded[channel].fine_offset == 0);
        let mut codes = Codes::default();
        let low = header.has_low_channel.then_some(LOW);
        let mut joint = self.is_joined.then_some(JOINT);
        for channel in (0..header.full_channels()).chain(low) {
            let is_joined = channel != LOW && self.full[channel].is_joined;
            // The joint channel stands behind the first one that takes part.
            let also = if is_joined { joint.take() } else { None };
            for channel in core::iter::once(channel).chain(also) {
                let coded = &mut self.coded[channel];
                let offset = (((coarse - 15) << 4) + coded.fine_offset) << 2;
                coded.is_stale |= coded.demand.noise_offset != offset;
                coded.demand.noise_offset = offset;
                let is_hybrid = plan.is_hybrid[channel];
                coded.share_bits(&model, is_silent, is_hybrid);
                coded.read_values(&mut codes, is_hybrid, block, reader)?;
            }
        }
        Ok(())
    }

    /// Makes the spectra of the block that was read last.
    pub(super) fn finish<'a>(
        &'a mut self,
        header: &FrameHeader,
        plan: &Plan,
    ) -> impl Iterator<Item = Spectrum<'a>> + use<'a> {
        let channels = header.full_channels();
        let (coded, special) = self.coded.split_at_mut(LOW);
        let [low, joint] = special else {
            unreachable!("the list has all channels")
        };
        let joint = Joint {
            values: &joint.values,
            quantizers: &joint.quantizers,
            exponents: &joint.exponents,
        };
        for (channel, (coded, full)) in coded.iter_mut().zip(&self.full).enumerate().take(channels) {
            if full.has_noise {
                coded.fill_with_noise(&mut self.noise);
            }
            if full.is_joined {
                let inverted = (channel == 1 && self.has_signs).then_some(&self.is_inverted);
                let noise = full.has_noise.then_some(&mut self.noise);
                split(&self.joining, &joint, &full.shares, inverted, noise, &mut coded.values);
            }
        }
        if header.mode == 2
            && let [left, right, ..] = coded
        {
            let end = left.demand.end.min(right.demand.end);
            separate(self.is_sum, end, &mut left.values, &mut right.values);
        }
        for (channel, (coded, full)) in coded.iter_mut().zip(&self.full).enumerate().take(channels) {
            if full.is_extended {
                let notch = plan.notches[channel];
                extend(&mut coded.values, &self.extension, &full.levels, notch, &mut self.noise);
            }
            let gain = self.gains[usize::from(channel == 1 && header.mode == 0)];
            apply(&mut coded.values, gain);
        }
        apply(&mut low.values, self.gains[0]);
        let spectra = coded.iter_mut().zip(&self.full).take(channels);
        let spectra = spectra.map(|(coded, full)| Spectrum {
            lines: &mut coded.values,
            is_split: full.is_split,
        });
        spectra.chain(header.has_low_channel.then_some(Spectrum {
            lines: &mut low.values,
            is_split: false,
        }))
    }
}

fn apply(lines: &mut [f32; LINES], gain: f32) {
    #[expect(clippy::float_cmp, reason = "exactly this gain is the usual one")]
    if gain != 1.0 {
        for line in lines {
            *line *= gain;
        }
    }
}

/// `None` when that of the block before stays.
fn read_gain(reader: &mut BitReader<'_>) -> Option<f32> {
    reader.bit().then(|| gain_of(reader.bits(8) as u8))
}

/// `dynrng`: three bits are a power of two, the others a factor from 1/2 to 1.
fn gain_of(code: u8) -> f32 {
    let power = i32::from(code.cast_signed() >> 5) + 1;
    f32::from(code & 0x1f | 0x20) / 64.0 * 2_f32.powi(power)
}

fn read_correction(reader: &mut BitReader<'_>) -> Result<[i16; BANDS], Fault> {
    let mut corrections = [0; BANDS];
    let segments = reader.bits(3) + 1;
    let mut band = 0;
    for _ in 0..segments {
        band += reader.bits(5) as usize;
        let len = reader.bits(4) as usize;
        let code = reader.bits(3) as i16;
        let correction = (if code < 4 { code - 4 } else { code - 3 }) << 7;
        let bands = corrections.get_mut(band..band + len);
        let bands = bands.ok_or(Fault::Damaged("corrections of the mask go too far"))?;
        bands.fill(correction);
        band += len;
    }
    Ok(corrections)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gains_have_steps_of_six_decibels() {
        assert_eq!(gain_of(0), 1.0);
        assert_eq!(gain_of(0b0010_0000), 2.0);
        assert_eq!(gain_of(0b1000_0000), 0.0625);
        assert_eq!(gain_of(0b0001_0000), 1.5);
    }

    #[test]
    fn a_gain_takes_its_bits_only_when_it_is_told() {
        let mut reader = BitReader::new(&[0b0100_1000, 0b0010_0000]);
        assert_eq!(read_gain(&mut reader), None);
        assert_eq!(read_gain(&mut reader), Some(2.0));
        assert_eq!(reader.position(), 10);
    }
}
