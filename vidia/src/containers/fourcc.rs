//! Codec identifiers of `BITMAPINFOHEADER`, used by AVI and by the Video for Windows mode of Matroska; IVF and some `QuickTime` files use the same names.

#[cfg(any(feature = "mkv", feature = "avi", feature = "asf"))]
pub(super) use bitmap::BitmapInfo;

use crate::media::VideoCodec;

#[cfg(any(feature = "mkv", feature = "avi", feature = "asf"))]
mod bitmap {
    use super::codec_of;
    use crate::media::VideoCodec;

    /// Bytes of the header before the configuration of the codec.
    const HEADER_SIZE: usize = 40;
    const COMPRESSION_AT: usize = 16;
    #[cfg(any(feature = "avi", feature = "asf"))]
    const WIDTH_AT: usize = 4;
    #[cfg(any(feature = "avi", feature = "asf"))]
    const HEIGHT_AT: usize = 8;

    /// `None` when the header is cut.
    pub(in super::super) struct BitmapInfo<'a> {
        pub(in super::super) codec: VideoCodec,
        #[cfg(any(feature = "avi", feature = "asf"))]
        pub(in super::super) width: u32,
        #[cfg(any(feature = "avi", feature = "asf"))]
        pub(in super::super) height: u32,
        pub(in super::super) codec_config: &'a [u8],
    }

    impl<'a> BitmapInfo<'a> {
        pub(in super::super) fn parse(data: &'a [u8]) -> Option<Self> {
            let stated = u32::from_le_bytes(*data.first_chunk()?) as usize;
            // ffmpeg counts the byte that pads the chunk of an AVI file as part of it, though not in the header
            let data = data.get(..stated).filter(|_| stated + 1 == data.len()).unwrap_or(data);
            let field = |at: usize| data.get(at..)?.first_chunk::<4>().copied();
            Some(Self {
            codec: codec_of(field(COMPRESSION_AT)?),
    #[cfg(any(feature = "avi", feature = "asf"))]
            width: i32::from_le_bytes(field(WIDTH_AT)?).unsigned_abs(),
    #[cfg(any(feature = "avi", feature = "asf"))]
            // negative for pictures stored from the top
            height: i32::from_le_bytes(field(HEIGHT_AT)?).unsigned_abs(),
            codec_config: data.get(HEADER_SIZE..).unwrap_or_default(),
        })
        }
    }
}

pub(super) fn codec_of(id: [u8; 4]) -> VideoCodec {
    let mut name = id;
    name.make_ascii_uppercase();
    match &name {
        b"H264" | b"X264" | b"AVC1" | b"DAVC" | b"VSSH" | b"SMV2" => VideoCodec::H264,
        b"HEVC" | b"H265" | b"X265" | b"HVC1" | b"HEV1" => VideoCodec::Hevc,
        b"XVID" | b"DIVX" | b"DX50" | b"FMP4" | b"MP4V" | b"MP4S" | b"M4S2" | b"3IV2" | b"3IVX" | b"RMP4" | b"BLZ0"
        | b"UMP4" | b"SEDG" | b"SMP4" | b"WV1F" => VideoCodec::Mpeg4Part2,
        b"H263" | b"S263" | b"X263" => VideoCodec::H263,
        b"FLV1" => VideoCodec::Sorenson,
        b"MPG1" | b"MPEG" => VideoCodec::Mpeg1,
        b"MPG2" | b"M2V1" | b"EM2V" => VideoCodec::Mpeg2,
        b"MJPG" | b"AVRN" | b"JPGL" | b"JPEG" => VideoCodec::Mjpeg,
        b"VP80" | b"VP08" => VideoCodec::Vp8,
        b"VP90" | b"VP09" => VideoCodec::Vp9,
        b"MPG4" | b"MP41" | b"DIV1" => VideoCodec::MsMpeg4V1,
        b"MP42" | b"DIV2" => VideoCodec::MsMpeg4V2,
        b"MP43" | b"MPG3" | b"DIV3" | b"DIV4" | b"DIV5" | b"DIV6" | b"DVX3" | b"AP41" | b"COL0" | b"COL1" | b"3IVD" => {
            VideoCodec::MsMpeg4V3
        }
        b"WMV1" => VideoCodec::Wmv1,
        b"WMV2" => VideoCodec::Wmv2,
        b"FFV1" => VideoCodec::Ffv1,
        b"APCH" | b"APCN" | b"APCS" | b"APCO" | b"AP4H" | b"AP4X" => VideoCodec::Prores,
        b"AVDN" | b"AVDH" => VideoCodec::Dnxhd,
        b"DVSD" | b"DVSL" | b"DVCS" | b"DV25" | b"DV50" | b"DVHD" | b"DVH1" | b"DVIS" | b"CDVC" | b"CDV5" => {
            VideoCodec::Dv
        }
        b"VP31" => VideoCodec::Vp3,
        b"THEO" => VideoCodec::Theora,
        b"WMV3" => VideoCodec::Wmv3,
        b"WVC1" | b"WMVA" | b"VC-1" => VideoCodec::Vc1,
        b"AV01" => VideoCodec::Av1,
        _ => VideoCodec::Other(id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padding_is_no_configuration() {
        let header = |stated: u8, length: usize| {
            let mut header = vec![0; length];
            header[0] = stated;
            header
        };
        let config_size = |stated, length| BitmapInfo::parse(&header(stated, length)).unwrap().codec_config.len();
        assert_eq!(config_size(57, 58), 17);
        assert_eq!(config_size(58, 58), 18);
        // some programs leave the configuration out of the size
        assert_eq!(config_size(40, 58), 18);
    }
}
