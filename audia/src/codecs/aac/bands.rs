//! Scale factor bands: where the parts of the spectrum begin that share a scale factor.

// Borders and limits are those of ruaac (MIT).

#[derive(Debug, Clone, Copy)]
pub(super) struct Bands {
    /// Borders of the bands of long and short windows, from 0 to the end of the spectrum.
    pub(super) long: &'static [u16],
    pub(super) short: &'static [u16],
    /// Bands that temporal noise shaping may reach, for long and short windows.
    pub(super) shaped: [u8; 2],
    /// Coefficients that a filter of temporal noise shaping may have.
    pub(super) shaping_order: usize,
    /// Bands of long windows that can be predicted from earlier blocks, 0 when the type of the stream has no prediction.
    pub(super) predicted: usize,
}

/// Types of streams, by the tools that their frames may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ObjectType {
    Main,
    LowComplexity,
}

/// Sample rates in the order of their numbers in the headers.
pub(super) const RATES: [u32; 13] = [
    96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000, 7_350,
];

/// The lowest sample rates that use each of the tables for `RATES`.
const LOWEST_RATES: [u32; 11] = [
    92_017, 75_132, 55_426, 46_009, 37_566, 27_713, 23_004, 18_783, 13_856, 11_502, 9_391,
];

/// Bands that can be predicted, for the places in `LOWEST_RATES` and below them. Values of oxideav-aac (MIT).
const PREDICTED: [u8; 11] = [33, 33, 38, 40, 40, 40, 41, 41, 37, 37, 37];
const PREDICTED_BELOW: u8 = 34;

impl Bands {
    pub(super) fn new(object_type: ObjectType, sample_rate: u32) -> Self {
        let place = LOWEST_RATES.iter().position(|&lowest| sample_rate >= lowest);
        let (long, short, shaped): (&[u16], &[u16], _) = match place {
            Some(0 | 1) => (&LONG_96, &SHORT_96, [31, 9]),
            Some(2) => (&LONG_64, &SHORT_96, [34, 10]),
            Some(3) => (&LONG_48, &SHORT_48, [40, 14]),
            Some(4) => (&LONG_48, &SHORT_48, [42, 14]),
            Some(5) => (&LONG_32, &SHORT_48, [51, 14]),
            Some(6 | 7) => (&LONG_24, &SHORT_24, [46, 14]),
            Some(8..) => (&LONG_16, &SHORT_16, [42, 14]),
            None => (&LONG_8, &SHORT_8, [39, 14]),
        };
        let (shaping_order, predicted) = match object_type {
            ObjectType::Main => {
                let limit = place.and_then(|place| PREDICTED.get(place).copied());
                (20, limit.unwrap_or(PREDICTED_BELOW).into())
            }
            ObjectType::LowComplexity => (12, 0),
        };
        Self {
            long,
            short,
            shaped,
            shaping_order,
            predicted,
        }
    }
}

const LONG_96: [u16; 42] = [
    0, 4, 8, 12, 16, 20, 24, 28, 32, 36, 40, 44, 48, 52, 56, 64, 72, 80, 88, 96, 108, 120, 132, 144, 156, 172, 188,
    212, 240, 276, 320, 384, 448, 512, 576, 640, 704, 768, 832, 896, 960, 1024,
];

const LONG_64: [u16; 48] = [
    0, 4, 8, 12, 16, 20, 24, 28, 32, 36, 40, 44, 48, 52, 56, 64, 72, 80, 88, 100, 112, 124, 140, 156, 172, 192, 216,
    240, 268, 304, 344, 384, 424, 464, 504, 544, 584, 624, 664, 704, 744, 784, 824, 864, 904, 944, 984, 1024,
];

const LONG_48: [u16; 50] = [
    0, 4, 8, 12, 16, 20, 24, 28, 32, 36, 40, 48, 56, 64, 72, 80, 88, 96, 108, 120, 132, 144, 160, 176, 196, 216, 240,
    264, 292, 320, 352, 384, 416, 448, 480, 512, 544, 576, 608, 640, 672, 704, 736, 768, 800, 832, 864, 896, 928, 1024,
];

const LONG_32: [u16; 52] = [
    0, 4, 8, 12, 16, 20, 24, 28, 32, 36, 40, 48, 56, 64, 72, 80, 88, 96, 108, 120, 132, 144, 160, 176, 196, 216, 240,
    264, 292, 320, 352, 384, 416, 448, 480, 512, 544, 576, 608, 640, 672, 704, 736, 768, 800, 832, 864, 896, 928, 960,
    992, 1024,
];

const LONG_24: [u16; 48] = [
    0, 4, 8, 12, 16, 20, 24, 28, 32, 36, 40, 44, 52, 60, 68, 76, 84, 92, 100, 108, 116, 124, 136, 148, 160, 172, 188,
    204, 220, 240, 260, 284, 308, 336, 364, 396, 432, 468, 508, 552, 600, 652, 704, 768, 832, 896, 960, 1024,
];

const LONG_16: [u16; 44] = [
    0, 8, 16, 24, 32, 40, 48, 56, 64, 72, 80, 88, 100, 112, 124, 136, 148, 160, 172, 184, 196, 212, 228, 244, 260, 280,
    300, 320, 344, 368, 396, 424, 456, 492, 532, 572, 616, 664, 716, 772, 832, 896, 960, 1024,
];

const LONG_8: [u16; 41] = [
    0, 12, 24, 36, 48, 60, 72, 84, 96, 108, 120, 132, 144, 156, 172, 188, 204, 220, 236, 252, 268, 288, 308, 328, 348,
    372, 396, 420, 448, 476, 508, 544, 580, 620, 664, 712, 764, 820, 880, 944, 1024,
];

const SHORT_96: [u16; 13] = [0, 4, 8, 12, 16, 20, 24, 32, 40, 48, 64, 92, 128];

const SHORT_48: [u16; 15] = [0, 4, 8, 12, 16, 20, 28, 36, 44, 56, 68, 80, 96, 112, 128];

const SHORT_24: [u16; 16] = [0, 4, 8, 12, 16, 20, 24, 28, 36, 44, 52, 64, 76, 92, 108, 128];

const SHORT_16: [u16; 16] = [0, 4, 8, 12, 16, 20, 24, 28, 32, 40, 48, 60, 72, 88, 108, 128];

const SHORT_8: [u16; 16] = [0, 4, 8, 12, 16, 20, 24, 28, 36, 44, 52, 60, 72, 88, 108, 128];
