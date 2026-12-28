//! What applies to all frames, RFC 9043, sections 4.1 to 4.3.

use super::coder::{INITIAL_STATE, NUMBER_STATES, NumberStates, RangeCoder, Transitions};
use crate::decoders::common::{
    checksum::remainder,
    error::{Error, Result},
    media::Chroma,
};

const CONTEXT_INPUTS: usize = 5;
const MAX_CONTEXTS: usize = 1 << 15;
const MAX_TABLE_SETS: u32 = 8;
const MAX_SLICES: u32 = 1 << 12;
/// Contexts of a picture for all its slices together; the largest tables of ffmpeg need 7563 for each slice.
const MAX_ALL_CONTEXTS: usize = 1 << 24;
const FIRST_STABLE_MICRO_VERSION: u32 = 4;
const CHECKSUM_BYTES: usize = 4;
const SUPPORTED_BITS: std::ops::RangeInclusive<u32> = 8..=16;

const TABLES: &str = "FFV1 quantization tables";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Version {
    /// Versions 0 and 1: one slice, parameters in front of every key frame.
    Early,
    Three,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Coder {
    Golomb,
    Range,
}

/// The sum of the five quantized differences is the context.
#[derive(Clone, Debug)]
pub(super) struct TableSet {
    pub(super) tables: Box<[[i32; 256]; CONTEXT_INPUTS]>,
    /// First states of the range coder for each context, `None` when all are the same.
    pub(super) initial_states: Option<Vec<NumberStates>>,
    pub(super) contexts: usize,
}

#[derive(Clone, Debug)]
pub(super) struct Parameters {
    pub(super) version: Version,
    pub(super) coder: Coder,
    pub(super) transitions: Transitions,
    pub(super) is_rgb: bool,
    pub(super) bits: u32,
    pub(super) chroma: Chroma,
    /// Transparency, decoded but not handed out.
    pub(super) has_extra_plane: bool,
    /// Of the raster that the slices cover, horizontally and vertically.
    pub(super) raster: (u32, u32),
    pub(super) table_sets: Vec<TableSet>,
    pub(super) has_checksums: bool,
}

fn unsupported<T>(what: &str) -> Result<T> {
    Err(Error::Unsupported(format!("{what} of FFV1")))
}

const fn malformed(what: &'static str) -> Error {
    Error::Malformed { what, offset: 0 }
}

impl Parameters {
    /// Reads the configuration record of version 3.
    pub(super) fn parse_record(record: &[u8]) -> Result<Self> {
        let mut coder_states = [INITIAL_STATE; NUMBER_STATES];
        let transitions = Transitions::default();
        let mut coder = RangeCoder::new(record, &transitions);
        // an unknown version may lay out everything else in another way
        check_version(coder.unsigned(&mut coder_states), true)?;
        if remainder(record) != 0 {
            return Err(malformed("FFV1 configuration record"));
        }
        let content = &record[..record.len().saturating_sub(CHECKSUM_BYTES)];
        Self::parse(&mut RangeCoder::new(content, &transitions), true)
    }

    pub(super) fn parse(coder: &mut RangeCoder<'_>, is_record: bool) -> Result<Self> {
        let states = &mut [INITIAL_STATE; NUMBER_STATES];
        let version_number = coder.unsigned(states);
        let version = check_version(version_number, is_record)?;
        if version == Version::Three && coder.unsigned(states) < FIRST_STABLE_MICRO_VERSION {
            return unsupported("experimental version");
        }
        let kind = coder.unsigned(states);
        let mut deltas = [0; 256];
        if kind > 1 {
            for delta in &mut deltas[1..] {
                *delta = coder.signed(states) as u8;
            }
        }
        let color_space = coder.unsigned(states);
        let bits = if version_number >= 1 { coder.unsigned(states) } else { 0 };
        let bits = if bits == 0 { 8 } else { bits };
        let has_chroma = coder.bit(&mut states[0]);
        let subsampling = (coder.unsigned(states), coder.unsigned(states));
        let has_extra_plane = coder.bit(&mut states[0]);
        let (mut raster, mut set_count) = ((1, 1), 1);
        if version == Version::Three {
            raster = (
                coder.unsigned(states).saturating_add(1),
                coder.unsigned(states).saturating_add(1),
            );
            set_count = coder.unsigned(states);
        }
        if kind > 2 || color_space > 1 {
            return unsupported("coder or color space");
        }
        let chroma = match (has_chroma, subsampling) {
            (false, _) => Chroma::Monochrome,
            (true, (0, 0)) => Chroma::Yuv444,
            (true, (1, 0)) => Chroma::Yuv422,
            (true, (1, 1)) => Chroma::Yuv420,
            (true, (0, 1)) => Chroma::Yuv440,
            (true, (2, 0)) => Chroma::Yuv411,
            (true, (2, 2)) => Chroma::Yuv410,
            _ => return unsupported("chroma format"),
        };
        let coder_kind = if kind == 0 { Coder::Golomb } else { Coder::Range };
        if !SUPPORTED_BITS.contains(&bits) || coder_kind == Coder::Golomb && bits > 8 {
            return unsupported("bit depth");
        }
        if color_space == 1 && chroma != Chroma::Yuv444 {
            return unsupported("RGB format");
        }
        if raster.0.saturating_mul(raster.1) > MAX_SLICES {
            return Err(Error::LimitExceeded {
                what: "slices of an FFV1 picture",
                limit: u64::from(MAX_SLICES),
            });
        }
        if !(1..=MAX_TABLE_SETS).contains(&set_count) {
            return Err(malformed(TABLES));
        }
        let mut table_sets = (0..set_count)
            .map(|_| TableSet::parse(coder).ok_or(malformed(TABLES)))
            .collect::<Result<Vec<_>>>()?;
        let contexts = table_sets.iter().map(|set| set.contexts).max().unwrap_or(0);
        if contexts * raster.0 as usize * raster.1 as usize > MAX_ALL_CONTEXTS {
            return Err(Error::LimitExceeded {
                what: "contexts of an FFV1 picture",
                limit: MAX_ALL_CONTEXTS as u64,
            });
        }
        let has_checksums = version == Version::Three && {
            for set in &mut table_sets {
                if coder.bit(&mut states[0]) {
                    set.read_initial_states(coder);
                }
            }
            match coder.unsigned(states) {
                0 => false,
                1 => true,
                _ => return unsupported("kind of checksum"),
            }
        };
        Ok(Self {
            version,
            coder: coder_kind,
            transitions: Transitions::new(&deltas),
            is_rgb: color_space == 1,
            bits,
            chroma,
            has_extra_plane,
            raster,
            table_sets,
            has_checksums,
        })
    }
}

fn check_version(version: u32, is_record: bool) -> Result<Version> {
    match (version, is_record) {
        (0 | 1, false) => Ok(Version::Early),
        (3, true) => Ok(Version::Three),
        (0 | 1, true) | (3, false) => Err(malformed("version of FFV1")),
        _ => unsupported("version"),
    }
}

impl TableSet {
    fn parse(coder: &mut RangeCoder<'_>) -> Option<Self> {
        let mut tables = Box::new([[0; 256]; CONTEXT_INPUTS]);
        let mut scale = 1;
        for table in &mut *tables {
            let steps = read_table(coder, table, scale)?;
            scale *= 2 * steps - 1;
            if scale as usize > 2 * MAX_CONTEXTS {
                return None;
            }
        }
        Some(Self {
            tables,
            initial_states: None,
            contexts: (scale as usize).div_ceil(2),
        })
    }

    fn read_initial_states(&mut self, coder: &mut RangeCoder<'_>) {
        let mut states = [[INITIAL_STATE; NUMBER_STATES]; NUMBER_STATES];
        let mut previous = [INITIAL_STATE; NUMBER_STATES];
        let all = (0..self.contexts).map(|_| {
            for (value, states) in previous.iter_mut().zip(&mut states) {
                *value = value.wrapping_add(coder.signed(states) as u8);
            }
            previous
        });
        self.initial_states = Some(all.collect());
    }
}

/// Returns the number of steps in the first half.
fn read_table(coder: &mut RangeCoder<'_>, table: &mut [i32; 256], scale: i32) -> Option<i32> {
    const HALF: usize = 128;
    let mut states = [INITIAL_STATE; NUMBER_STATES];
    let mut steps = 0;
    let mut start = 0;
    while start < HALF {
        let length = coder.unsigned(&mut states) as usize + 1;
        table[start..HALF].get_mut(..length)?.fill(scale * steps);
        start += length;
        steps += 1;
    }
    for index in 1..HALF {
        table[256 - index] = -table[index];
    }
    table[HALF] = -table[HALF - 1];
    Some(steps)
}
