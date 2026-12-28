//! Video usability information, ITU-T H.265 annex E: the few fields that matter, and the way to them.

use crate::decoders::{
    common::media::UNKNOWN_COLOR,
    hevc::{
        fault::{Fault, Outcome},
        unit::Fields,
    },
};

const EXTENDED_ASPECT: u8 = 255;
const MAX_BUFFERS: u32 = 32;
const WHAT: &str = "HEVC usability information";

#[derive(Clone, Copy, Debug)]
pub struct Vui {
    /// Code of the sample aspect ratio, and the ratio itself for the code that says so.
    pub aspect: (u8, [u16; 2]),
    pub is_full_range: bool,
    /// Primaries, transfer and matrix by the numbers of ITU-T H.273.
    pub color_codes: [u8; 3],
}

impl Default for Vui {
    fn default() -> Self {
        Self {
            aspect: (0, [0, 0]),
            is_full_range: false,
            color_codes: [UNKNOWN_COLOR; 3],
        }
    }
}

impl Vui {
    pub fn parse(fields: &mut Fields<'_>, last_layer: u32) -> Outcome<Self> {
        let mut vui = Self::default();
        if fields.flag() {
            vui.aspect.0 = fields.bits(8) as u8;
            if vui.aspect.0 == EXTENDED_ASPECT {
                vui.aspect.1 = [fields.bits(16) as u16, fields.bits(16) as u16];
            }
        }
        if fields.flag() {
            fields.skip(1);
        }
        if fields.flag() {
            fields.skip(3);
            vui.is_full_range = fields.flag();
            if fields.flag() {
                vui.color_codes = std::array::from_fn(|_| fields.bits(8) as u8);
            }
        }
        if fields.flag() {
            skip_numbers(fields, 2)?;
        }
        fields.skip(3);
        if fields.flag() {
            skip_numbers(fields, 4)?;
        }
        if fields.flag() {
            fields.skip(64);
            if fields.flag() {
                fields.unsigned()?;
            }
            if fields.flag() {
                skip_buffer_model(fields, last_layer)?;
            }
        }
        if fields.flag() {
            fields.skip(3);
            skip_numbers(fields, 5)?;
        }
        Ok(vui)
    }
}

fn skip_numbers(fields: &mut Fields<'_>, count: u32) -> Outcome<()> {
    (0..count).try_for_each(|_| fields.unsigned().map(drop))
}

/// `hrd_parameters()` with the common part.
fn skip_buffer_model(fields: &mut Fields<'_>, last_layer: u32) -> Outcome<()> {
    let models = [fields.flag(), fields.flag()];
    let mut has_parts = false;
    if models != [false; 2] {
        has_parts = fields.flag();
        if has_parts {
            fields.skip(8 + 5 + 1 + 5);
        }
        fields.skip(4 + 4);
        if has_parts {
            fields.skip(4);
        }
        fields.skip(3 * 5);
    }
    for _ in 0..=last_layer {
        let is_fixed = fields.flag();
        let is_fixed_within = is_fixed || fields.flag();
        let mut is_low_delay = false;
        if is_fixed_within {
            fields.unsigned()?;
        } else {
            is_low_delay = fields.flag();
        }
        let buffers = if is_low_delay {
            1
        } else {
            fields.up_to(MAX_BUFFERS - 1, WHAT)? + 1
        };
        for _ in models.iter().filter(|&&present| present) {
            for _ in 0..buffers {
                skip_numbers(fields, if has_parts { 4 } else { 2 })?;
                fields.skip(1);
            }
        }
        fields.finish().map_err(|_| Fault::Truncated)?;
    }
    Ok(())
}
