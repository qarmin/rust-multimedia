//! Sequence parameter sets, clauses 7.3.2.1.1 and E.1.1.

use super::scaling::ScalingLists;
use crate::decoders::{
    common::media::{Chroma, ColorInfo, PixelAspect, UNKNOWN_COLOR},
    h264::{
        bits::Fields,
        fault::{Fault, Result},
    },
};

pub(crate) const MACROBLOCK: u32 = 16;
const MAX_SEQUENCE_ID: u32 = 31;
const MAX_LOG2_BITS: u32 = 12;
const MAX_REFERENCE_FRAMES: u32 = 16;
/// Far more than any level allows, keeps products in range.
const MAX_SIDE: u32 = 1 << 14;
const MAX_BIT_DEPTH: u32 = 14;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OrderCount {
    /// `pic_order_cnt_type` 0 with the bits of `pic_order_cnt_lsb`.
    Coded {
        bits: u32,
    },
    Expected(ExpectedOrder),
    /// The order of decoding.
    Decoding,
}

/// Fields of `pic_order_cnt_type` 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExpectedOrder {
    pub(crate) has_deltas: bool,
    pub(crate) non_reference: i32,
    pub(crate) bottom: i32,
    pub(crate) cycle: Vec<i32>,
}

/// How the samples of chroma lie.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Format {
    pub(crate) chroma: Chroma,
    /// The planes of 4:4:4 are three pictures of their own.
    pub(crate) separate_planes: bool,
    pub(crate) bit_depth: u32,
}

impl Format {
    /// `ChromaArrayType` as the layout that macroblocks see.
    pub(crate) const fn coded_chroma(self) -> Chroma {
        if self.separate_planes {
            Chroma::Monochrome
        } else {
            self.chroma
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Display {
    pub(crate) pixel_aspect: Option<PixelAspect>,
    pub(crate) color: ColorInfo,
    /// Ticks of two fields and ticks in a second.
    pub(crate) timing: Option<(u32, u32)>,
    pub(crate) reordered_frames: Option<u32>,
    pub(crate) buffered_frames: Option<u32>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Crop {
    pub(crate) left: u32,
    pub(crate) top: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sequence {
    pub(crate) id: u32,
    pub(crate) format: Format,
    pub(crate) bypasses_transform: bool,
    /// Slices of a picture may come in any order, so the one with the first macroblock does not have to begin it.
    pub(crate) allows_any_slice_order: bool,
    pub(crate) scaling: Option<Box<ScalingLists>>,
    pub(crate) frame_num_bits: u32,
    pub(crate) order: OrderCount,
    pub(crate) reference_frames: u32,
    pub(crate) allows_gaps: bool,
    /// In macroblocks.
    pub(crate) width: u32,
    /// Of a whole frame, in macroblocks.
    pub(crate) height: u32,
    pub(crate) frames_only: bool,
    pub(crate) adaptive_fields: bool,
    pub(crate) direct_8x8: bool,
    pub(crate) crop: Crop,
    pub(crate) display: Display,
    /// `MaxDpbFrames` of the level, or more when the stream needs it.
    pub(crate) buffer_frames: u32,
}

/// Profiles whose parameter sets tell the sample format, clause 7.3.2.1.1.
const PROFILES_WITH_FORMAT: [u32; 13] = [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135];
const PROFILES_OF_INTRA_ONLY: [u32; 4] = [100, 110, 122, 244];
const CAVLC_444_INTRA: u32 = 44;
/// Baseline and Extended.
const PROFILES_OF_ANY_ORDER: [u32; 2] = [66, 88];
/// `constraint_set1_flag`: the stream follows the rules of Main too.
const IS_MAIN: u32 = 0x40;

impl Sequence {
    pub(crate) fn parse(payload: &[u8]) -> Result<Self> {
        let mut fields = Fields::new(payload);
        let profile = fields.bits(8)?;
        let constraints = fields.bits(8)?;
        let level = fields.bits(8)?;
        let id = fields.up_to(MAX_SEQUENCE_ID, "H.264 sequence parameter set: number")?;
        let mut format = Format {
            chroma: Chroma::Yuv420,
            separate_planes: false,
            bit_depth: 8,
        };
        let mut chroma_depth = format.bit_depth;
        let mut bypasses_transform = false;
        let mut scaling = None;
        if PROFILES_WITH_FORMAT.contains(&profile) {
            const LARGE_LISTS: usize = 2;
            const LARGE_LISTS_444: usize = 6;
            format.chroma = match fields.unsigned()? {
                0 => Chroma::Monochrome,
                1 => Chroma::Yuv420,
                2 => Chroma::Yuv422,
                3 => Chroma::Yuv444,
                _ => return Err(Fault::Invalid("H.264 chroma format")),
            };
            format.separate_planes = format.chroma == Chroma::Yuv444 && fields.flag()?;
            format.bit_depth = 8 + fields.up_to(MAX_BIT_DEPTH - 8, "H.264 bit depth")?;
            chroma_depth = 8 + fields.up_to(MAX_BIT_DEPTH - 8, "H.264 bit depth")?;
            bypasses_transform = fields.flag()?;
            if fields.flag()? {
                let large = if format.chroma == Chroma::Yuv444 {
                    LARGE_LISTS_444
                } else {
                    LARGE_LISTS
                };
                scaling = Some(Box::new(ScalingLists::read(&mut fields, large, None)?));
            }
        }
        if chroma_depth != format.bit_depth && format.coded_chroma() != Chroma::Monochrome {
            return Err(Fault::Unsupported("with different depths of luma and chroma"));
        }
        let frame_num_bits = 4 + fields.up_to(MAX_LOG2_BITS, "H.264 length of frame_num")?;
        let order = read_order(&mut fields)?;
        let reference_frames = fields.up_to(MAX_REFERENCE_FRAMES, "H.264 number of reference frames")?;
        let allows_gaps = fields.flag()?;
        let width = 1 + fields.up_to(MAX_SIDE, "H.264 picture width")?;
        let units = 1 + fields.up_to(MAX_SIDE, "H.264 picture height")?;
        let frames_only = fields.flag()?;
        let height = units * if frames_only { 1 } else { 2 };
        let adaptive_fields = !frames_only && fields.flag()?;
        let direct_8x8 = fields.flag()?;
        if !frames_only && !direct_8x8 {
            return Err(Fault::Invalid("H.264 direct prediction of interlaced video"));
        }
        let crop = read_crop(&mut fields, format, (width, height), frames_only)?;
        // encoders exist that get the last part of this set wrong, and nothing of it is needed for decoding
        let display = match fields.flag() {
            Ok(true) => read_display(&mut fields).unwrap_or_default(),
            _ => Display::default(),
        };
        let is_intra_only =
            constraints & 0x10 != 0 && PROFILES_OF_INTRA_ONLY.contains(&profile) || profile == CAVLC_444_INTRA;
        let of_level = if is_intra_only {
            0
        } else {
            frames_of_level(level, constraints, width * height)
        };
        let buffer_frames = display.buffered_frames.unwrap_or(of_level);
        Ok(Self {
            id,
            format,
            bypasses_transform,
            allows_any_slice_order: PROFILES_OF_ANY_ORDER.contains(&profile) && constraints & IS_MAIN == 0,
            scaling,
            frame_num_bits,
            order,
            reference_frames,
            allows_gaps,
            width,
            height,
            frames_only,
            adaptive_fields,
            direct_8x8,
            crop,
            buffer_frames: buffer_frames.max(reference_frames).min(MAX_REFERENCE_FRAMES),
            display,
        })
    }

    /// Frames in a time and that time.
    pub(crate) fn frame_rate(&self) -> Option<(u32, u32)> {
        const FIELDS: u32 = 2;
        let (ticks, per_second) = self.display.timing?;
        let ticks = ticks.checked_mul(FIELDS)?;
        (ticks > 0 && per_second > 0).then_some((per_second, ticks))
    }

    pub(crate) const fn has_wide_samples(&self) -> bool {
        self.format.bit_depth > 8
    }
}

fn read_order(fields: &mut Fields<'_>) -> Result<OrderCount> {
    const MAX_CYCLE: u32 = 255;
    Ok(match fields.unsigned()? {
        0 => OrderCount::Coded {
            bits: 4 + fields.up_to(MAX_LOG2_BITS, "H.264 length of the picture order count")?,
        },
        1 => {
            let has_deltas = !fields.flag()?;
            let non_reference = fields.signed()?;
            let bottom = fields.signed()?;
            let count = fields.up_to(MAX_CYCLE, "H.264 cycle of the picture order count")?;
            OrderCount::Expected(ExpectedOrder {
                has_deltas,
                non_reference,
                bottom,
                cycle: (0..count).map(|_| fields.signed()).collect::<Result<_>>()?,
            })
        }
        2 => OrderCount::Decoding,
        _ => return Err(Fault::Invalid("H.264 type of the picture order count")),
    })
}

fn read_crop(fields: &mut Fields<'_>, format: Format, (width, height): (u32, u32), frames_only: bool) -> Result<Crop> {
    let (width, height) = (width * MACROBLOCK, height * MACROBLOCK);
    if !fields.flag()? {
        return Ok(Crop {
            left: 0,
            top: 0,
            width,
            height,
        });
    }
    let across = match format.coded_chroma() {
        Chroma::Yuv420 | Chroma::Yuv422 => 2,
        _ => 1,
    };
    let of_chroma = if format.coded_chroma() == Chroma::Yuv420 { 2 } else { 1 };
    let down = of_chroma * if frames_only { 1 } else { 2 };
    let mut side = |unit: u64| fields.unsigned().map(|count| u64::from(count) * unit);
    let (left, right) = (side(across)?, side(across)?);
    let (top, bottom) = (side(down)?, side(down)?);
    if left + right >= u64::from(width) || top + bottom >= u64::from(height) {
        return Err(Fault::Invalid("H.264 crop of the picture"));
    }
    Ok(Crop {
        left: left as u32,
        top: top as u32,
        width: width - (left + right) as u32,
        height: height - (top + bottom) as u32,
    })
}

/// Clause E.1.1.
fn read_display(fields: &mut Fields<'_>) -> Result<Display> {
    const EXTENDED_ASPECT: u8 = 255;
    let mut display = Display::default();
    if fields.flag()? {
        let code = fields.bits(8)? as u8;
        let relation = if code == EXTENDED_ASPECT {
            [fields.bits(16)? as u16, fields.bits(16)? as u16]
        } else {
            [0; 2]
        };
        display.pixel_aspect = PixelAspect::from_vui((code, relation));
    }
    if fields.flag()? {
        let _is_overscan_appropriate = fields.flag()?;
    }
    let (mut full_range, mut codes) = (false, [UNKNOWN_COLOR; 3]);
    if fields.flag()? {
        let _video_format = fields.bits(3)?;
        full_range = fields.flag()?;
        if fields.flag()? {
            codes = [fields.bits(8)? as u8, fields.bits(8)? as u8, fields.bits(8)? as u8];
        }
    }
    display.color = ColorInfo::from_h273(full_range, codes);
    if fields.flag()? {
        let _places_of_chroma = (fields.unsigned()?, fields.unsigned()?);
    }
    if fields.flag()? {
        display.timing = Some((fields.bits(32)?, fields.bits(32)?));
        let _is_fixed_rate = fields.flag()?;
    }
    // what follows only matters for the size of the buffer
    let _ = read_buffering(fields, &mut display);
    Ok(display)
}

fn read_buffering(fields: &mut Fields<'_>, display: &mut Display) -> Result<()> {
    let has_unit_buffer = fields.flag()?;
    if has_unit_buffer {
        skip_buffer_model(fields)?;
    }
    let has_slice_buffer = fields.flag()?;
    if has_slice_buffer {
        skip_buffer_model(fields)?;
    }
    if has_unit_buffer || has_slice_buffer {
        let _has_low_delay = fields.flag()?;
    }
    let _has_picture_structure = fields.flag()?;
    if fields.flag()? {
        let _vectors_over_edges = fields.flag()?;
        for _ in 0..4 {
            fields.unsigned()?;
        }
        let reordered = fields.unsigned()?;
        let buffered = fields.unsigned()?;
        if reordered <= buffered && buffered <= MAX_REFERENCE_FRAMES {
            display.reordered_frames = Some(reordered);
            display.buffered_frames = Some(buffered);
        }
    }
    Ok(())
}

/// Clause E.1.2.
fn skip_buffer_model(fields: &mut Fields<'_>) -> Result<()> {
    const MAX_COUNT: u32 = 31;
    let count = 1 + fields.up_to(MAX_COUNT, "H.264 buffer model")?;
    let _scales = fields.bits(8)?;
    for _ in 0..count {
        fields.unsigned()?;
        fields.unsigned()?;
        fields.flag()?;
    }
    let _lengths = fields.bits(20)?;
    Ok(())
}

/// `MaxDpbFrames` from table A-1, clause A.3.1.
fn frames_of_level(level: u32, constraints: u32, macroblocks: u32) -> u32 {
    const LEVEL_1B: u32 = 9;
    const IS_LEVEL_1B: u32 = 0x10;
    let buffer = match level {
        LEVEL_1B | 10 => 396,
        11 if constraints & IS_LEVEL_1B != 0 => 396,
        11 => 900,
        12 | 13 | 20 => 2_376,
        21 => 4_752,
        22 | 30 => 8_100,
        31 => 18_000,
        32 => 20_480,
        40 | 41 => 32_768,
        42 => 34_816,
        50 => 110_400,
        51 | 52 => 184_320,
        _ => 696_320,
    };
    (buffer / macroblocks).clamp(1, MAX_REFERENCE_FRAMES)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// One macroblock of 4:2:0 without anything special.
    pub(crate) fn sequence() -> Sequence {
        let bytes = crate::decoders::common::bit_writer::BitWriter::default()
            .u(8, 66)
            .u(8, 0)
            .u(8, 10)
            .ue(0)
            .ue(0)
            .ue(2)
            .ue(1)
            .u(1, 0)
            .ue(0)
            .ue(0)
            .u(1, 1)
            .u(1, 1)
            .u(1, 0)
            .u(1, 0)
            .finish();
        Sequence::parse(&bytes).unwrap()
    }

    #[test]
    fn a_plain_set() {
        let sequence = sequence();
        assert_eq!((sequence.width, sequence.height, sequence.frame_num_bits), (1, 1, 4));
        assert_eq!((sequence.crop.width, sequence.crop.height), (16, 16));
        assert_eq!(sequence.order, OrderCount::Decoding);
        assert_eq!(sequence.buffer_frames, 16);
    }
}
