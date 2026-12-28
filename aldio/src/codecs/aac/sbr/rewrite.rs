//! Descriptions of high frequencies for silent frames.

use alloc::{vec, vec::Vec};

use super::{
    Replicator,
    bands::Header,
    levels::{Last, MARK, MARK_BITS, Meaning, VALUE_BITS},
    tables::{F_BAL_15, F_BAL_30, F_ENV_15, F_ENV_30},
};
use crate::bits::BitWriter;

/// The highest one that all decoders accept: hardly any noise.
const QUIET_NOISE: i32 = 30;
const REPLICATION: u32 = 13;
const PAYLOAD_KIND_BITS: u32 = 4;

/// What the next frame may refer to: the levels of all channels of an element after a good frame.
#[derive(Debug, Clone)]
pub(super) struct Memory {
    header: Header,
    channels: Vec<Last>,
}

/// Which levels a silent frame ends with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ending {
    /// None, for frames that another silent one follows.
    Quiet,
    /// Those of the last good frame, because the next good one may tell differences to them. This gives a trace of noise at the end.
    Remembered,
}

impl Replicator {
    /// Takes note of a good frame.
    pub(super) fn remember(&mut self) {
        let Some(header) = self.header.filter(|_| self.is_ready) else {
            return;
        };
        let Some(bands) = &self.bands else { return };
        let channels = self.levels.iter().take(self.channels.len());
        let channels = channels.map(|levels| levels.last(bands)).collect();
        self.memory = Some(Memory { header, channels });
    }

    /// Content of an element for extensions; empty as long as no good frame was seen.
    pub(in super::super) fn describe_silence(&self, ending: Ending) -> Vec<u8> {
        self.memory
            .as_ref()
            .map_or(Vec::new(), |memory| memory.describe(ending))
    }
}

impl Memory {
    fn describe(&self, ending: Ending) -> Vec<u8> {
        let mut bits = BitWriter::default();
        bits.push(REPLICATION, PAYLOAD_KIND_BITS);
        bits.push(1, 1);
        self.header.write(&mut bits);
        bits.push(1, 1);
        for _ in &self.channels {
            bits.push(MARK, MARK_BITS);
        }
        let is_pair = self.channels.len() == 2;
        let is_joined = self.channels.iter().any(|last| last.meaning == Meaning::Balance);
        let is_coarse = self.header.is_coarse;
        let shape = match ending {
            Ending::Quiet => Shape::Whole,
            // Fine levels in a stream of coarse ones only fit a frame with a single envelope.
            Ending::Remembered if self.channels.iter().any(|last| last.is_coarse != is_coarse) => Shape::Whole,
            Ending::Remembered => Shape::Divided,
        };
        if is_pair {
            bits.push(u32::from(is_joined), 1);
        }
        let grids = if is_joined { 1 } else { self.channels.len() };
        for last in self.channels.iter().take(grids) {
            shape.write_grid(last, &mut bits);
        }
        for _ in &self.channels {
            // All differences are those between bands.
            bits.push(0, 2 * shape.parts());
        }
        for last in self.channels.iter().take(grids) {
            bits.push(0, 2 * last.noise.len() as u32);
        }
        let write_envelopes = |last: &Last, bits: &mut BitWriter| {
            let scale = Scale::of_envelope(last.meaning, shape == Shape::Divided && is_coarse);
            if shape == Shape::Divided || ending == Ending::Quiet {
                scale.write(&vec![scale.quiet; last.envelope.len()], bits);
            }
            if ending == Ending::Remembered {
                scale.write(&last.envelope, bits);
            }
        };
        let write_noises = |last: &Last, bits: &mut BitWriter| {
            let scale = Scale::of_noise(last.meaning);
            if shape == Shape::Divided || ending == Ending::Quiet {
                scale.write(&vec![scale.quiet; last.noise.len()], bits);
            }
            if ending == Ending::Remembered {
                scale.write(&last.noise, bits);
            }
        };
        if is_joined {
            for last in &self.channels {
                write_envelopes(last, &mut bits);
                write_noises(last, &mut bits);
            }
        } else {
            self.channels.iter().for_each(|last| write_envelopes(last, &mut bits));
            self.channels.iter().for_each(|last| write_noises(last, &mut bits));
        }
        for _ in &self.channels {
            // No tones.
            bits.push(0, 1);
        }
        // No parameters of stereo, so the last ones go on.
        bits.push(0, 1);
        bits.bytes
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// One envelope for the whole frame.
    Whole,
    /// A long envelope and the shortest possible one at the end.
    Divided,
}

impl Shape {
    const fn parts(self) -> u32 {
        match self {
            Self::Whole => 1,
            Self::Divided => 2,
        }
    }

    fn write_grid(self, last: &Last, bits: &mut BitWriter) {
        const FIXED: u32 = 0;
        const VARIABLE_END: u32 = 1;
        let is_fine = u32::from(last.is_fine);
        match self {
            Self::Whole => {
                bits.push(FIXED, 2);
                bits.push(0, 2);
            }
            Self::Divided => {
                bits.push(VARIABLE_END, 2);
                // The frame ends where it should, one border is as near to the end as possible, and there is no transient.
                bits.push(0, 2);
                bits.push(1, 2);
                bits.push(0, 2);
                bits.push(0, 2);
                bits.push(is_fine, 1);
            }
        }
        bits.push(is_fine, 1);
    }
}

/// How values are written: the first one as it is, the others as differences.
struct Scale {
    first_bits: u32,
    step: i32,
    codes: &'static [u16],
    quiet: i32,
}

impl Scale {
    fn of_envelope(meaning: Meaning, is_coarse: bool) -> Self {
        let (codes, first_bits): (&[u16], _) = match (meaning, is_coarse) {
            (Meaning::Level, false) => (&F_ENV_15, 7),
            (Meaning::Level, true) => (&F_ENV_30, 6),
            (Meaning::Balance, false) => (&F_BAL_15, 6),
            (Meaning::Balance, true) => (&F_BAL_30, 5),
        };
        let (step, quiet) = match (meaning, is_coarse) {
            (Meaning::Level, _) => (1, 0),
            (Meaning::Balance, false) => (2, 2 * Last::CENTER),
            (Meaning::Balance, true) => (2, Last::CENTER),
        };
        Self {
            first_bits,
            step,
            codes,
            quiet,
        }
    }

    fn of_noise(meaning: Meaning) -> Self {
        let (codes, step, quiet): (&[u16], _, _) = match meaning {
            Meaning::Level => (&F_ENV_30, 1, QUIET_NOISE),
            Meaning::Balance => (&F_BAL_30, 2, Last::CENTER),
        };
        Self {
            first_bits: 5,
            step,
            codes,
            quiet,
        }
    }

    /// Differences that are too large for one step are made up for in the next bands.
    fn write(&self, values: &[i32], bits: &mut BitWriter) {
        let middle = (self.codes.len() / 2) as i32;
        let mut current = 0;
        for (band, &value) in values.iter().enumerate() {
            if band == 0 {
                let most = (1 << self.first_bits) - 1;
                current = (value / self.step).clamp(0, most);
                bits.push(current as u32, self.first_bits);
            } else {
                let difference = (value / self.step - current).clamp(-middle, middle);
                current += difference;
                let (code, len) = code_of(self.codes, (difference + middle) as u16);
                bits.push(code, len);
            }
        }
    }
}

/// The bits of a code and how many they are. The lists hold all codes in their order.
fn code_of(codes: &[u16], value: u16) -> (u32, u32) {
    const FULL_BITS: u32 = 24;
    let mut place = 0_u32;
    for &code in codes {
        let len = u32::from(code >> VALUE_BITS);
        if code & ((1 << VALUE_BITS) - 1) == value {
            return (place >> (FULL_BITS - len), len);
        }
        place += 1 << (FULL_BITS - len);
    }
    (0, 0)
}

#[cfg(test)]
mod tests {
    use super::{
        super::{super::Output, bands::Bands},
        *,
    };
    use crate::bits::BitReader;

    const RATE: u32 = 24_000;
    const OUTPUT: Output = Output {
        is_replicated: true,
        is_doubled: true,
        is_stereo: false,
    };

    fn header(is_coarse: bool) -> Header {
        let mut bits = BitWriter::default();
        bits.push(u32::from(is_coarse), 1);
        bits.push(5, 4);
        bits.push(6, 4);
        bits.push(0, 3 + 2 + 2);
        Header::read(&mut BitReader::new(&bits.bytes))
    }

    /// Reads the description of a silent frame and compares what the next frame would refer to.
    #[test]
    fn the_next_frame_finds_the_levels_of_the_last_one() {
        for case in 0..16 {
            let [is_coarse, was_undivided, is_joined, is_fine] = [1, 2, 4, 8].map(|bit| case & bit != 0);
            let header = header(is_coarse);
            let bands = Bands::new(header, 2 * RATE).unwrap();
            let count = bands.envelope(is_fine).len() - 1;
            let last = |meaning, first: i32, step: i32| Last {
                meaning,
                is_coarse: is_coarse && !was_undivided,
                is_fine,
                envelope: (0..count as i32).map(|band| first + step * (band % 5)).collect(),
                noise: (1..bands.noise.len() as i32).map(|band| 2 * band).collect(),
            };
            let second = if is_joined {
                last(Meaning::Balance, 10, 2)
            } else {
                last(Meaning::Level, 40, -3)
            };
            let memory = Memory {
                header,
                channels: vec![last(Meaning::Level, 20, 7), second],
            };
            for ending in [Ending::Quiet, Ending::Remembered] {
                let data = memory.describe(ending);
                let mut reader = BitReader::new(&data);
                assert_eq!(reader.bits(PAYLOAD_KIND_BITS), u64::from(REPLICATION));
                let mut replicator = Replicator::new(RATE, 2, OUTPUT);
                replicator.begin_frame();
                replicator.read(&mut reader, false, 8 * data.len()).unwrap();
                assert!(replicator.is_ready && !reader.is_overrun() && 8 * data.len() - reader.position() < 8);
                assert_eq!(replicator.header, Some(header));
                if ending == Ending::Remembered {
                    let found = replicator.levels.iter().map(|levels| levels.last(&bands));
                    assert_eq!(found.collect::<Vec<_>>(), memory.channels, "case {case}");
                }
            }
        }
    }
}
