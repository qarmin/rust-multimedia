//! Places of the coefficients in the order of the stream, section 11.9 of the standard, as indices into rows of eight whatever the size of the transform.

pub(crate) use crate::decoders::common::windows_media::scan::{
    INTER_8X8, INTRA_HORIZONTAL, INTRA_NORMAL, INTRA_VERTICAL, SIMPLE_4X8, SIMPLE_8X4,
};

pub(crate) const INTER_4X4: [u8; 16] = [0, 8, 16, 1, 9, 24, 17, 2, 10, 18, 25, 3, 11, 26, 19, 27];

pub(crate) const ADVANCED_8X4: [u8; 32] = [
    0, 8, 1, 16, 2, 9, 10, 3, 24, 17, 4, 11, 18, 12, 5, 19, 25, 13, 20, 26, 27, 6, 21, 28, 14, 22, 29, 7, 30, 15, 23,
    31,
];

pub(crate) const ADVANCED_4X8: [u8; 32] = [
    0, 1, 8, 2, 9, 16, 17, 24, 10, 32, 25, 18, 40, 3, 33, 26, 48, 11, 56, 41, 34, 49, 57, 42, 19, 50, 27, 58, 35, 43,
    51, 59,
];

pub(crate) const INTERLACED_8X8: [u8; 64] = [
    0, 8, 1, 16, 24, 9, 2, 32, 40, 48, 56, 17, 10, 3, 25, 18, 11, 4, 33, 41, 49, 57, 26, 34, 42, 50, 58, 19, 12, 5, 27,
    20, 13, 6, 35, 28, 21, 14, 7, 15, 22, 29, 36, 43, 51, 59, 60, 52, 44, 37, 30, 23, 31, 38, 45, 53, 61, 62, 54, 46,
    39, 47, 55, 63,
];

pub(crate) const INTERLACED_8X4: [u8; 32] = [
    0, 8, 16, 24, 1, 9, 2, 17, 25, 10, 3, 18, 26, 4, 11, 19, 12, 5, 13, 20, 27, 6, 21, 28, 14, 22, 29, 7, 30, 15, 23,
    31,
];

pub(crate) const INTERLACED_4X8: [u8; 32] = [
    0, 1, 2, 8, 16, 9, 24, 17, 10, 3, 32, 40, 48, 56, 25, 18, 33, 26, 41, 34, 49, 57, 11, 42, 19, 50, 27, 58, 35, 43,
    51, 59,
];

pub(crate) const INTERLACED_4X4: [u8; 16] = [0, 8, 16, 24, 1, 9, 17, 2, 25, 10, 18, 3, 26, 11, 19, 27];
