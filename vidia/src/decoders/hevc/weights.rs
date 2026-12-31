//! Weighted prediction, ITU-T H.265 clauses 7.3.6.3 and 7.4.7.3.

use crate::decoders::hevc::{
    fault::{Outcome, ensure},
    sequence::Sequence,
    unit::Fields,
};

const WHAT: &str = "HEVC prediction weights";
const MAX_REFERENCES: usize = 16;
const PLANES: usize = 3;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Weight {
    pub factor: i32,
    /// For samples of the depth of the picture.
    pub offset: i32,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Weights {
    /// Shifts for luma and chroma, `log2WD` without the part of the depth.
    pub log2_denominators: [u32; 2],
    /// By list, reference and plane.
    pub entries: [[[Weight; PLANES]; MAX_REFERENCES]; 2],
}

impl Weights {
    /// `is_weighted` tells for every entry of the lists whether it may have weights, all but the picture itself.
    pub fn parse(fields: &mut Fields<'_>, sequence: &Sequence, is_weighted: &[Vec<bool>]) -> Outcome<Self> {
        let has_chroma = sequence.chroma_format != 0;
        let luma_denominator = fields.up_to(7, WHAT)?;
        let chroma_denominator = if has_chroma {
            let denominator = luma_denominator as i32 + fields.between(-7, 7, WHAT)?;
            ensure((0..=7).contains(&denominator), WHAT)?;
            denominator as u32
        } else {
            0
        };
        let log2_denominators = [luma_denominator, chroma_denominator];
        let neutral = log2_denominators.map(|shift| Weight {
            factor: 1 << shift,
            offset: 0,
        });
        let mut entries = [[[neutral[0], neutral[1], neutral[1]]; MAX_REFERENCES]; 2];
        let formats = sequence
            .depths
            .map(|depth| OffsetFormat::new(depth, sequence.range.precise_offsets));
        for (list, is_weighted) in entries.iter_mut().zip(is_weighted) {
            let has_luma: Vec<_> = is_weighted.iter().map(|&may| may && fields.flag()).collect();
            let has_chroma: Vec<_> = is_weighted
                .iter()
                .map(|&may| may && has_chroma && fields.flag())
                .collect();
            for (index, planes) in list.iter_mut().take(is_weighted.len()).enumerate() {
                if has_luma[index] {
                    let half = formats[0].half_range;
                    planes[0].factor += fields.between(-128, 127, WHAT)?;
                    planes[0].offset = fields.between(-half, half - 1, WHAT)? << formats[0].shift;
                }
                if has_chroma[index] {
                    let half = formats[1].half_range;
                    for plane in &mut planes[1..] {
                        plane.factor += fields.between(-128, 127, WHAT)?;
                        let difference = fields.between(-4 * half, 4 * half - 1, WHAT)?;
                        let base = half - ((half * plane.factor) >> chroma_denominator);
                        plane.offset = (base + difference).clamp(-half, half - 1) << formats[1].shift;
                    }
                }
            }
        }
        Ok(Self {
            log2_denominators,
            entries,
        })
    }
}

/// Offsets count for samples of 8 bits unless they are precise.
struct OffsetFormat {
    half_range: i32,
    shift: u32,
}

impl OffsetFormat {
    const fn new(depth: u32, is_precise: bool) -> Self {
        if is_precise {
            Self {
                half_range: 1 << (depth - 1),
                shift: 0,
            }
        } else {
            Self {
                half_range: 128,
                shift: depth - 8,
            }
        }
    }
}
