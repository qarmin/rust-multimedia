//! Fields of the parameter sets for the coding of screen content, ITU-T H.265 clauses 7.3.2.2.3 and 7.3.2.3.3.

use crate::decoders::hevc::{
    fault::{Fault, Outcome, ensure},
    unit::Fields,
};

/// Limits of all profiles that have palettes, clause A.3.7.
pub const MOST_COLORS: usize = 64;
pub const MOST_PREDICTED_COLORS: usize = 128;
const MAX_COLOR_QP_OFFSET: i32 = 12;
const MAX_DEPTH_ABOVE_8: u32 = 8;

/// A color of a palette by plane. Without chroma only the first value counts.
pub type Color = [u16; 3];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MotionResolution {
    #[default]
    Quarters,
    Whole,
    BySlice,
}

#[derive(Clone, Copy)]
pub struct PaletteFormat {
    pub most_colors: usize,
    pub most_predicted: usize,
}

#[derive(Clone, Default)]
pub struct SequenceTools {
    pub refers_to_itself: bool,
    pub palette: Option<PaletteFormat>,
    pub first_colors: Vec<Color>,
    pub motion_resolution: MotionResolution,
    pub keeps_intra_borders: bool,
}

impl SequenceTools {
    pub fn parse(fields: &mut Fields<'_>, chroma_format: u32, depths: [u32; 2], what: &'static str) -> Outcome<Self> {
        let refers_to_itself = fields.flag();
        let mut palette = None;
        let mut first_colors = Vec::new();
        if fields.flag() {
            const TOO_LARGE: Fault = Fault::Unsupported("with palettes above the limits of all profiles");
            let most_colors = fields.unsigned()? as usize;
            let most_predicted = most_colors.saturating_add(fields.unsigned()? as usize);
            if most_colors > MOST_COLORS || most_predicted > MOST_PREDICTED_COLORS {
                return Err(TOO_LARGE);
            }
            if fields.flag() {
                let count = fields.unsigned()? as usize;
                ensure(count < most_predicted, what)?;
                first_colors = parse_colors(fields, count + 1, chroma_format != 0, depths);
            }
            palette = Some(PaletteFormat {
                most_colors,
                most_predicted,
            });
        }
        let motion_resolution = match fields.bits(2) {
            0 => MotionResolution::Quarters,
            1 => MotionResolution::Whole,
            2 => MotionResolution::BySlice,
            _ => return Err(Fault::Unsupported("with an unknown resolution of motion vectors")),
        };
        Ok(Self {
            refers_to_itself,
            palette,
            first_colors,
            motion_resolution,
            keeps_intra_borders: fields.flag(),
        })
    }
}

/// QP offsets of residuals that the color transform changes, for all three planes.
#[derive(Clone, Copy)]
pub struct ColorTransform {
    pub qp_offsets: [i32; 3],
    pub has_slice_offsets: bool,
}

pub struct PictureTools {
    pub refers_to_itself: bool,
    pub color_transform: Option<ColorTransform>,
    /// Takes the place of the colors in the sequence parameter set.
    pub first_colors: Option<Vec<Color>>,
}

impl PictureTools {
    pub const NONE: Self = Self {
        refers_to_itself: false,
        color_transform: None,
        first_colors: None,
    };

    pub fn parse(fields: &mut Fields<'_>, what: &'static str) -> Outcome<Self> {
        let refers_to_itself = fields.flag();
        let color_transform = if fields.flag() {
            /// The offsets that are coded as zero, as the transform changes the energy of the planes.
            const NEUTRAL: [i32; 3] = [-5, -5, -3];
            let has_slice_offsets = fields.flag();
            let mut qp_offsets = [0; 3];
            for (offset, neutral) in qp_offsets.iter_mut().zip(NEUTRAL) {
                let (lowest, highest) = (-MAX_COLOR_QP_OFFSET - neutral, MAX_COLOR_QP_OFFSET - neutral);
                *offset = fields.between(lowest, highest, what)? + neutral;
            }
            Some(ColorTransform {
                qp_offsets,
                has_slice_offsets,
            })
        } else {
            None
        };
        let first_colors = if fields.flag() {
            let count = fields.up_to(MOST_PREDICTED_COLORS as u32, what)? as usize;
            Some(if count > 0 {
                let has_chroma = !fields.flag();
                let luma = fields.up_to(MAX_DEPTH_ABOVE_8, what)? + 8;
                let chroma = if has_chroma {
                    fields.up_to(MAX_DEPTH_ABOVE_8, what)? + 8
                } else {
                    luma
                };
                parse_colors(fields, count, has_chroma, [luma, chroma])
            } else {
                Vec::new()
            })
        } else {
            None
        };
        Ok(Self {
            refers_to_itself,
            color_transform,
            first_colors,
        })
    }
}

impl ColorTransform {
    /// The offsets of a slice, which has its own ones on top.
    pub fn slice_offsets(&self, fields: &mut Fields<'_>, what: &'static str) -> Outcome<[i32; 3]> {
        let mut offsets = self.qp_offsets;
        if self.has_slice_offsets {
            for offset in &mut offsets {
                *offset += fields.between(-MAX_COLOR_QP_OFFSET, MAX_COLOR_QP_OFFSET, what)?;
                ensure(offset.abs() <= MAX_COLOR_QP_OFFSET, what)?;
            }
        }
        Ok(offsets)
    }
}

fn parse_colors(fields: &mut Fields<'_>, count: usize, has_chroma: bool, depths: [u32; 2]) -> Vec<Color> {
    let mut colors = vec![Color::default(); count];
    for plane in 0..if has_chroma { 3 } else { 1 } {
        for color in &mut colors {
            color[plane] = fields.bits(depths[usize::from(plane > 0)]) as u16;
        }
    }
    colors
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tools_of_a_sequence() {
        // itself, palettes of 3 colors with 1 more for the next one, 2 colors at the start, resolution by slice
        let bits = "1 1 00100 010 1 010 00000001 00000010 00000011 00000100 00000101 00000110 10 1";
        let bits: Vec<bool> = bits.chars().filter(|bit| *bit != ' ').map(|bit| bit == '1').collect();
        let data: Vec<u8> = bits
            .chunks(8)
            .map(|byte| {
                byte.iter()
                    .rev()
                    .zip(8 - byte.len()..)
                    .map(|(&bit, place)| u8::from(bit) << place)
                    .sum()
            })
            .collect();
        let mut fields = Fields::new(&data);
        let tools = SequenceTools::parse(&mut fields, 3, [8, 8], "test").expect("valid");
        let palette = tools.palette.expect("there is one");
        assert!(tools.refers_to_itself && tools.keeps_intra_borders);
        assert_eq!((palette.most_colors, palette.most_predicted), (3, 4));
        assert_eq!(tools.first_colors, [[1, 3, 5], [2, 4, 6]]);
        assert_eq!(tools.motion_resolution, MotionResolution::BySlice);
    }
}
