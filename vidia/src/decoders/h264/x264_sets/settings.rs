//! What x264 says about its settings, and the parameter sets that follow from them.

use memchr::memmem;

use crate::decoders::h264::bit_writer::BitWriter;

const OPTIONS_MARKER: &[u8] = b"options: ";
pub(super) const MACROBLOCK: u32 = 16;
pub(super) const MIN_LOG2_BITS: u32 = 4;
/// Level 5.1: the buffer sizes in the set say more than the level.
const LEVEL: u32 = 51;
pub(super) const QP_BASE: i32 = 26;
/// How far one more bit of depth lowers the least quantiser.
const QP_STEPS_PER_BIT: i32 = 6;
const MAX_REFERENCE_FRAMES: u32 = 16;
/// Default largest quantiser for each bit depth.
const LARGEST_QUANTISERS: [(i32, u32); 2] = [(69, 8), (81, 10)];
/// Value of `cqm` for the matrices of the standard.
const DEFAULT_MATRICES: i32 = 1;

/// Settings of the encoder that decide what is in the parameter sets.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Settings {
    cabac: bool,
    references: u32,
    weighted_prediction: bool,
    chroma_qp_offset: i32,
    transform_8x8: bool,
    b_frames: u32,
    b_pyramid: bool,
    weighted_bipred: bool,
    pub(super) interlaced: bool,
    constrained_intra: bool,
    /// Quantiser in the picture parameter set, 26 when a bit rate is the target.
    pub(super) quantiser: Option<i32>,
    /// The quantiser is the same everywhere and counted from the lowest one of the bit depth.
    has_constant_quantiser: bool,
    /// The matrices of the standard instead of flat ones.
    default_matrices: bool,
    /// Follows from the largest quantiser, unless the user chose that one.
    bit_depth: Option<u32>,
}

/// Sample format, which the encoder does not write down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Format {
    pub(super) chroma_format_idc: u32,
    pub(super) bit_depth: u32,
}

impl Format {
    pub(super) const fn new(chroma_format_idc: u32, bit_depth: u32) -> Self {
        Self {
            chroma_format_idc,
            bit_depth,
        }
    }
}

/// `chroma_format_idc` of 4:4:4.
pub(super) const YUV_444: u32 = 3;

/// The likely ones first.
const FORMATS: [Format; 7] = [
    Format::new(1, 8),
    Format::new(1, 10),
    Format::new(2, 8),
    Format::new(2, 10),
    Format::new(0, 8),
    Format::new(YUV_444, 8),
    Format::new(YUV_444, 10),
];

#[derive(Debug, Clone, Copy)]
pub(super) struct Attempt {
    pub(super) format: Format,
    pub(super) quantiser: i32,
    pub(super) width: u32,
    pub(super) height: u32,
}

impl Settings {
    pub(super) fn parse(message: &[u8]) -> Option<Self> {
        let options = message.get(memmem::find(message, OPTIONS_MARKER)? + OPTIONS_MARKER.len()..)?;
        let options = String::from_utf8_lossy(options.split(|&byte| byte == 0).next()?).into_owned();
        let mut settings = Self {
            references: 1,
            ..Self::default()
        };
        let mut has_target_rate = false;
        let mut known = 0;
        for (key, value) in options.split_whitespace().filter_map(|pair| pair.split_once('=')) {
            let number = value.parse::<f32>().unwrap_or(0.0).round() as i32;
            let count = u32::try_from(number).unwrap_or(0);
            known += 1;
            match key {
                "cabac" => settings.cabac = number != 0,
                "ref" => settings.references = count.clamp(1, MAX_REFERENCE_FRAMES),
                "weightp" => settings.weighted_prediction = number > 0,
                "chroma_qp_offset" => settings.chroma_qp_offset = number,
                "8x8dct" => settings.transform_8x8 = number != 0,
                "bframes" => settings.b_frames = count.min(MAX_REFERENCE_FRAMES),
                "b_pyramid" => settings.b_pyramid = number > 0,
                "weightb" => settings.weighted_bipred = number != 0,
                // tff, bff or 1
                "interlaced" => settings.interlaced = value != "0",
                "constrained_intra" => settings.constrained_intra = number != 0,
                "rc" => {
                    has_target_rate = value == "abr" || value.ends_with("pass");
                    settings.has_constant_quantiser = value == "cqp";
                }
                "cqm" => settings.default_matrices = number == DEFAULT_MATRICES,
                "qpmax" => {
                    let known = LARGEST_QUANTISERS.iter().find(|(largest, _)| *largest == number);
                    settings.bit_depth = known.map(|&(_, bit_depth)| bit_depth);
                }
                "crf" | "qp" => settings.quantiser = Some(number),
                _ => known -= 1,
            }
        }
        if has_target_rate {
            settings.quantiser = Some(QP_BASE);
        }
        (known > 0).then_some(settings)
    }

    /// Coded without loss.
    fn is_lossless(&self) -> bool {
        self.has_constant_quantiser && self.quantiser == Some(0)
    }

    /// All formats, those of the likely bit depth first.
    pub(super) fn formats(&self) -> [Format; FORMATS.len()] {
        let mut formats = FORMATS;
        formats.sort_by_key(|format| self.bit_depth.is_some_and(|bit_depth| bit_depth != format.bit_depth));
        formats
    }

    const fn reordered_frames(&self) -> u32 {
        match (self.b_frames, self.b_pyramid) {
            (0, _) => 0,
            (_, false) => 1,
            (_, true) => 2,
        }
    }

    fn reference_frames(&self) -> u32 {
        const PYRAMID_REFERENCES: u32 = 4;
        let least = if self.b_pyramid { PYRAMID_REFERENCES } else { 1 };
        let wanted = self.references.max(1 + self.reordered_frames()).max(least);
        wanted.min(MAX_REFERENCE_FRAMES)
    }

    /// Bits of the picture order count, `None` when it is not coded.
    fn order_bits(&self) -> Option<u32> {
        let largest_step = (self.b_frames + 2) * (u32::from(self.b_pyramid) + 1) * 2;
        (self.b_frames > 0 || self.interlaced)
            .then(|| (2 * largest_step + 1).next_power_of_two().ilog2().max(MIN_LOG2_BITS))
    }

    fn is_high(&self, format: Format) -> bool {
        self.transform_8x8
            || self.default_matrices
            || self.is_lossless()
            || format.chroma_format_idc != 1
            || format.bit_depth > 8
    }

    fn sequence_set(&self, attempt: &Attempt, frame_num_bits: u32) -> Vec<u8> {
        const HIGH: u32 = 100;
        const HIGH_10: u32 = 110;
        const HIGH_422: u32 = 122;
        const HIGH_444: u32 = 244;
        const MAIN: u32 = 77;
        const MV_LENGTH_LOG2: u32 = 15;
        let format = attempt.format;
        let row_units = if self.interlaced { 2 } else { 1 };
        let columns = attempt.width.div_ceil(MACROBLOCK);
        let rows = attempt.height.div_ceil(MACROBLOCK * row_units);
        let mut bits = BitWriter::default();
        bits.u(
            8,
            match format {
                _ if self.is_lossless() => HIGH_444,
                Format {
                    chroma_format_idc: 2, ..
                } => HIGH_422,
                Format {
                    chroma_format_idc: YUV_444,
                    ..
                } => HIGH_444,
                Format { bit_depth: 10, .. } => HIGH_10,
                _ if self.is_high(format) => HIGH,
                _ => MAIN,
            },
        );
        bits.u(8, 0).u(8, LEVEL).ue(0);
        if self.is_high(format) {
            bits.ue(format.chroma_format_idc);
            if format.chroma_format_idc == YUV_444 {
                // no separate planes
                bits.u(1, 0);
            }
            bits.ue(format.bit_depth - 8)
                .ue(format.bit_depth - 8)
                .u(1, u32::from(self.is_lossless()))
                .u(1, 0);
        }
        bits.ue(frame_num_bits - MIN_LOG2_BITS);
        match self.order_bits() {
            Some(order_bits) => bits.ue(0).ue(order_bits - MIN_LOG2_BITS),
            None => bits.ue(2),
        };
        bits.ue(self.reference_frames()).u(1, 0).ue(columns - 1).ue(rows - 1);
        if self.interlaced {
            bits.u(1, 0);
        }
        // whole frames, or with interlacing macroblocks that switch; then direct prediction from 8x8 blocks
        bits.u(1, 1).u(1, 1);
        let unit = |is_halved: bool| if is_halved { 2 } else { 1 };
        let crop_x = (columns * MACROBLOCK - attempt.width) / unit(matches!(format.chroma_format_idc, 1 | 2));
        let crop_y =
            (rows * row_units * MACROBLOCK - attempt.height) / (unit(format.chroma_format_idc == 1) * row_units);
        bits.u(1, u32::from(crop_x + crop_y > 0));
        if crop_x + crop_y > 0 {
            bits.ue(0).ue(crop_x).ue(0).ue(crop_y);
        }
        // only the limits of the buffers are known of the additional information
        bits.u(1, 1)
            .u(8, 0)
            .u(1, 1)
            .u(1, 1)
            .ue(0)
            .ue(0)
            .ue(MV_LENGTH_LOG2)
            .ue(MV_LENGTH_LOG2);
        bits.ue(self.reordered_frames()).ue(self.reference_frames());
        let mut unit = vec![0x67];
        escape(&bits.finish(), &mut unit);
        unit
    }

    fn picture_set(&self, attempt: &Attempt) -> Vec<u8> {
        const IMPLICIT_WEIGHTS: u32 = 2;
        const LISTS_OF_4X4: u32 = 6;
        let quantiser = if self.has_constant_quantiser {
            attempt.quantiser - QP_STEPS_PER_BIT * (attempt.format.bit_depth as i32 - 8)
        } else {
            attempt.quantiser
        };
        let mut bits = BitWriter::default();
        bits.ue(0)
            .ue(0)
            .u(1, u32::from(self.cabac))
            .u(1, u32::from(self.interlaced))
            .ue(0);
        bits.ue(self.references - 1)
            .ue(0)
            .u(1, u32::from(self.weighted_prediction));
        bits.u(2, if self.weighted_bipred { IMPLICIT_WEIGHTS } else { 0 });
        bits.se(quantiser - QP_BASE).se(0).se(self.chroma_qp_offset);
        // control of the deblocking filter, constrained intra prediction, redundant pictures
        bits.u(1, 1).u(1, u32::from(self.constrained_intra)).u(1, 0);
        if self.is_high(attempt.format) {
            bits.u(1, u32::from(self.transform_8x8))
                .u(1, u32::from(self.default_matrices));
            if self.default_matrices {
                let lists_of_8x8 = match (self.transform_8x8, attempt.format.chroma_format_idc) {
                    (false, _) => 0,
                    (true, YUV_444) => 6,
                    (true, _) => 2,
                };
                // a list that is not there is that of the standard
                bits.u(LISTS_OF_4X4 + lists_of_8x8, 0);
            }
            bits.se(self.chroma_qp_offset);
        }
        let mut unit = vec![0x68];
        escape(&bits.finish(), &mut unit);
        unit
    }

    pub(super) fn sets(&self, attempt: &Attempt, frame_num_bits: u32) -> [Vec<u8>; 2] {
        [self.sequence_set(attempt, frame_num_bits), self.picture_set(attempt)]
    }
}

/// Adds the bytes that keep start codes out of a unit.
fn escape(payload: &[u8], unit: &mut Vec<u8>) {
    let mut zeros = 0;
    for &byte in payload {
        if zeros >= 2 && byte <= 3 {
            unit.push(3);
            zeros = 0;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        unit.push(byte);
    }
}
