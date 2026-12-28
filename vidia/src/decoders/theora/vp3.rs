//! What VP3.1 has fixed where Theora has headers, appendix B of its specification.

use super::{
    header::{Headers, LEVELS, MACROBLOCK, PLANES, Ranges},
    tokens::Tree,
    vp3_codes::CODES,
};
use crate::decoders::common::{
    error::{Error, Result},
    limits::Limits,
    media::{Chroma, ColorInfo},
};

#[rustfmt::skip]
const FILTER_LIMITS: [i32; LEVELS] = [
    30, 25, 20, 20, 15, 15, 14, 14, 13, 13, 12, 12, 11, 11, 10, 10,
    9, 9, 8, 8, 7, 7, 7, 7, 6, 6, 6, 6, 5, 5, 5, 5,
    4, 4, 4, 4, 3, 3, 3, 3, 2, 2, 2, 2, 2, 2, 2, 2,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];
/// For the coefficient of zero frequency and for the others.
#[rustfmt::skip]
const SCALES: [[i32; LEVELS]; 2] = [
    [
        220, 200, 190, 180, 170, 170, 160, 160, 150, 150, 140, 140, 130, 130, 120, 120,
        110, 110, 100, 100, 90, 90, 90, 80, 80, 80, 70, 70, 70, 60, 60, 60,
        60, 50, 50, 50, 50, 40, 40, 40, 40, 40, 30, 30, 30, 30, 30, 30,
        30, 20, 20, 20, 20, 20, 20, 20, 20, 10, 10, 10, 10, 10, 10, 10,
    ],
    [
        500, 450, 400, 370, 340, 310, 285, 265, 245, 225, 210, 195, 185, 180, 170, 160,
        150, 145, 135, 130, 125, 115, 110, 107, 100, 96, 93, 89, 85, 82, 75, 74,
        70, 68, 64, 60, 57, 56, 52, 50, 49, 45, 44, 43, 40, 38, 37, 35,
        33, 32, 30, 29, 28, 25, 24, 22, 21, 19, 18, 17, 15, 13, 12, 10,
    ],
];
/// For intra blocks of luma, for those of chroma and for all others.
#[rustfmt::skip]
const MATRICES: [[u8; 64]; 3] = [
    [
        16, 11, 10, 16, 24, 40, 51, 61,
        12, 12, 14, 19, 26, 58, 60, 55,
        14, 13, 16, 24, 40, 57, 69, 56,
        14, 17, 22, 29, 51, 87, 80, 62,
        18, 22, 37, 58, 68, 109, 103, 77,
        24, 35, 55, 64, 81, 104, 113, 92,
        49, 64, 78, 87, 103, 121, 120, 101,
        72, 92, 95, 98, 112, 100, 103, 99,
    ],
    [
        17, 18, 24, 47, 99, 99, 99, 99,
        18, 21, 26, 66, 99, 99, 99, 99,
        24, 26, 56, 99, 99, 99, 99, 99,
        47, 66, 99, 99, 99, 99, 99, 99,
        99, 99, 99, 99, 99, 99, 99, 99,
        99, 99, 99, 99, 99, 99, 99, 99,
        99, 99, 99, 99, 99, 99, 99, 99,
        99, 99, 99, 99, 99, 99, 99, 99,
    ],
    [
        16, 16, 16, 20, 24, 28, 32, 40,
        16, 16, 20, 24, 28, 32, 40, 48,
        16, 20, 24, 28, 32, 40, 48, 64,
        20, 24, 28, 32, 40, 48, 64, 64,
        24, 28, 32, 40, 48, 64, 64, 64,
        28, 32, 40, 48, 64, 64, 64, 96,
        32, 40, 48, 64, 64, 64, 96, 128,
        40, 48, 64, 64, 64, 96, 128, 128,
    ],
];
const INTRA_LUMA: usize = 0;
const INTRA_CHROMA: usize = 1;
const INTER: usize = 2;

const fn length_and_token(code: u16) -> (u8, u8) {
    const HUNDRED: u16 = 100;
    ((code / HUNDRED) as u8, (code % HUNDRED) as u8)
}

impl Headers {
    /// `visible` comes from the container.
    pub(super) fn vp3(visible: (u32, u32), limits: Limits) -> Result<Self> {
        const MOST_MACROBLOCKS: usize = 0xFFFF;
        limits.check_frame_size(visible.0, visible.1)?;
        let in_macroblocks = |side: u32| (side as usize).div_ceil(MACROBLOCK);
        let (width, height) = (in_macroblocks(visible.0), in_macroblocks(visible.1));
        if width.min(height) == 0 || width.max(height) > MOST_MACROBLOCKS {
            return Err(Error::Malformed {
                what: "size of a VP3 picture",
                offset: 0,
            });
        }
        let range = |matrix| Ranges {
            sizes: vec![LEVELS - 1],
            matrices: vec![matrix; 2],
        };
        Ok(Self {
            size: (width, height),
            visible,
            offset: (0, height * MACROBLOCK - visible.1 as usize),
            chroma: Chroma::Yuv420,
            pixel_aspect: None,
            color: ColorInfo::default(),
            filter_limits: FILTER_LIMITS,
            scales: SCALES,
            matrices: MATRICES.to_vec(),
            ranges: [
                std::array::from_fn::<_, PLANES, _>(|plane| range(if plane == 0 { INTRA_LUMA } else { INTRA_CHROMA })),
                std::array::from_fn(|_| range(INTER)),
            ],
            trees: CODES
                .iter()
                .map(|codes| Tree::of_codes(&codes.map(length_and_token)))
                .collect(),
            is_vp3: true,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use super::*;
    use crate::decoders::{
        common::{
            VideoDecoder,
            media::{Orientation, Packet, Plane, VideoCodec, VideoTrack},
        },
        theora::TheoraDecoder,
    };

    #[test]
    fn codes_use_up_all_numbers() {
        for codes in CODES {
            let codes = codes.map(length_and_token);
            let used: u32 = codes.iter().map(|&(length, _)| 1 << (16 - length)).sum();
            let tokens = codes.iter().fold(0_u32, |tokens, &(_, token)| tokens | 1 << token);
            assert_eq!((used, tokens), (1 << 16, u32::MAX));
        }
    }

    #[test]
    fn gray_picture() {
        let send = |data: &[u8]| {
            let video = VideoTrack {
                codec: VideoCodec::Vp3,
                width: 30,
                height: 18,
                orientation: Orientation::UPRIGHT,
                pixel_aspect: None,
                color: Default::default(),
                hdr: Default::default(),
                scanning: None,
            };
            let mut decoder = TheoraDecoder::vp3(&video, Limits::default()).unwrap();
            let result = decoder.send(&Packet {
                track: 1,
                offset: 0,
                pts: None,
                dts: None,
                key: true,
                new_config: None,
                data: Cow::Borrowed(data),
            });
            result.map(|()| decoder.receive().unwrap())
        };
        // no choice of codes, a token (01001111101) that ends all blocks, no choice again, padding
        let picture = [0x24, 0, 1 << 3, 0, 0b0100_1111, 0b1010_0000, 0, 0, 0, 0, 0];
        let frame = send(&picture).unwrap();
        assert_eq!((frame.width, frame.height), (30, 18));
        assert_eq!(frame.planes[0], Plane::U8(vec![128; 30 * 18]));
        assert_eq!(frame.planes[1], Plane::U8(vec![128; 15 * 9]));
        assert!(matches!(send(&[0x24, 0, 0, 0]), Err(Error::Unsupported(_))));
        send(&[0x24, 0, 1 << 3]).unwrap_err();
    }
}
