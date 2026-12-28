//! How a stream is described to NVENC, and what its headers say.

use super::library::version;
use crate::{
    decoders::common::{bit_reader::BitReader, error::Result, media::VideoCodec},
    encoders::common::{Codec, EncoderConfig, Look, Speed},
    hw::{
        decoder::refused,
        nvidia::ffi::{
            GUID, NV_ENC_CONFIG, NV_ENC_CONFIG_H264_VUI_PARAMETERS, NV_ENC_H264_ENTROPY_CODING_MODE_CAVLC,
            NV_ENC_INITIALIZE_PARAMS, NV_ENC_MULTI_PASS_DISABLED, NV_ENC_PARAMS_FRAME_FIELD_MODE_FRAME,
            NV_ENC_PARAMS_RC_CONSTQP, NV_ENC_QP, NV_ENC_RC_PARAMS, NV_ENC_SPLIT_DISABLE_MODE,
            NV_ENC_TEMPORAL_FILTER_LEVEL_0, NV_ENC_TUNING_INFO_HIGH_QUALITY, NV_ENC_VUI_VIDEO_FORMAT_UNSPECIFIED,
            NVENC_INFINITE_GOPLENGTH, nv_enc_config_av1_bitfield_1 as av1_flags,
            nv_enc_config_hevc_bitfield_1 as hevc_flags, nv_enc_initialize_params_bitfield_1 as flags,
        },
        packets,
        plain::Plain,
    },
};

/// `chroma_format_idc`
const CHROMA_420: u32 = 1;
/// Numbers of colours that nobody told, by ITU-T H.273.
const UNSPECIFIED: [u8; 3] = [2; 3];

const OBU_SEQUENCE_HEADER: u8 = 1;

const fn guid(first: u32, second: u16, third: u16, rest: [u8; 8]) -> GUID {
    GUID {
        Data1: first,
        Data2: second,
        Data3: third,
        Data4: rest,
    }
}

pub(super) const fn is_same(a: &GUID, b: &GUID) -> bool {
    a.Data1 == b.Data1
        && a.Data2 == b.Data2
        && a.Data3 == b.Data3
        && u64::from_be_bytes(a.Data4) == u64::from_be_bytes(b.Data4)
}

const BASELINE: GUID = guid(
    0x0727_BCAA,
    0x78C4,
    0x4C83,
    [0x8C, 0x2F, 0xEF, 0x3D, 0xFF, 0x26, 0x7C, 0x6A],
);
const HIGH: GUID = guid(
    0xE7CB_C309,
    0x4F7A,
    0x4B89,
    [0xAF, 0x2A, 0xD5, 0x37, 0xC9, 0x2B, 0xE3, 0x10],
);
const HEVC_MAIN: GUID = guid(
    0xB514_C39A,
    0xB55B,
    0x40FA,
    [0x87, 0x8F, 0xF1, 0x25, 0x3B, 0x4D, 0xFD, 0xEC],
);
const HEVC_MAIN_10: GUID = guid(
    0xFA4D_2B6C,
    0x3A5B,
    0x411A,
    [0x80, 0x18, 0x0A, 0x3F, 0x5E, 0x3C, 0x9B, 0xE5],
);
const AV1_MAIN: GUID = guid(
    0x5F2A_39F5,
    0xF14E,
    0x4F95,
    [0x9A, 0x9E, 0xB7, 0x6D, 0x56, 0x8F, 0xCF, 0x97],
);
/// `NV_ENC_PRESET_P2_GUID`
const PRESET_2: GUID = guid(
    0xF581_CFB8,
    0x88D6,
    0x4381,
    [0x93, 0xF0, 0xDF, 0x13, 0xF9, 0xC2, 0x7D, 0xAB],
);
/// `NV_ENC_PRESET_P4_GUID`
const PRESET_4: GUID = guid(
    0x90A7_B826,
    0xDF06,
    0x4862,
    [0xB9, 0xD2, 0xCD, 0x6D, 0x73, 0xA0, 0x86, 0x81],
);
/// `NV_ENC_PRESET_P6_GUID`
const PRESET_6: GUID = guid(
    0x8E75_C279,
    0x6299,
    0x4AB6,
    [0x83, 0x02, 0x0B, 0x21, 0x5A, 0x33, 0x5C, 0xF5],
);

pub(super) const fn preset_of(speed: Speed) -> GUID {
    match speed {
        Speed::Fast => PRESET_2,
        Speed::Balanced => PRESET_4,
        Speed::Slow => PRESET_6,
    }
}

/// The codecs that NVENC writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    H264,
    Hevc,
    Av1,
}

impl Kind {
    pub(super) const ALL: [Self; 3] = [Self::H264, Self::Hevc, Self::Av1];

    pub(super) const fn of(codec: Codec) -> Option<Self> {
        match codec {
            Codec::H264 => Some(Self::H264),
            Codec::Hevc => Some(Self::Hevc),
            Codec::Av1 => Some(Self::Av1),
            _ => None,
        }
    }

    pub(super) const fn codec(self) -> Codec {
        match self {
            Self::H264 => Codec::H264,
            Self::Hevc => Codec::Hevc,
            Self::Av1 => Codec::Av1,
        }
    }

    pub(super) const fn video_codec(self) -> VideoCodec {
        match self {
            Self::H264 => VideoCodec::H264,
            Self::Hevc => VideoCodec::Hevc,
            Self::Av1 => VideoCodec::Av1,
        }
    }

    pub(super) const fn bit_depths(self) -> &'static [u8] {
        match self {
            // our encoder for AV1, which takes over from the driver, has 8 bits too
            Self::H264 | Self::Av1 => &[8],
            Self::Hevc => &[8, 10],
        }
    }

    pub(super) const fn guid(self) -> GUID {
        match self {
            Self::H264 => guid(
                0x6BC8_2762,
                0x4E63,
                0x4CA4,
                [0xAA, 0x85, 0x1E, 0x50, 0xF3, 0x21, 0xF6, 0xBF],
            ),
            Self::Hevc => guid(
                0x790C_DC88,
                0x4522,
                0x4D7B,
                [0x94, 0x25, 0xBD, 0xA9, 0x97, 0x5F, 0x76, 0x03],
            ),
            Self::Av1 => guid(
                0x0A35_2289,
                0x0AA7,
                0x4759,
                [0x86, 0x2D, 0x5D, 0x15, 0xCD, 0x16, 0xD2, 0x54],
            ),
        }
    }

    const fn profile(self, config: &EncoderConfig) -> GUID {
        match self {
            Self::H264 if config.for_old_players => BASELINE,
            Self::H264 => HIGH,
            Self::Hevc if config.bit_depth > 8 => HEVC_MAIN_10,
            Self::Hevc => HEVC_MAIN,
            Self::Av1 => AV1_MAIN,
        }
    }

    /// From the scale of H.264 to that of the codec.
    pub(super) fn quantiser(self, qp: u8) -> u32 {
        match self {
            Self::H264 | Self::Hevc => u32::from(qp),
            Self::Av1 => u32::from(packets::av1_quantizer(qp)),
        }
    }

    pub(super) fn packet(self, stream: &[u8]) -> Result<Vec<u8>> {
        match self {
            Self::H264 => packets::h264(stream),
            Self::Hevc => packets::hevc(stream),
            Self::Av1 => packets::av1(stream),
        }
    }

    /// The record of the container from the headers of the driver.
    pub(super) fn record(self, headers: &[u8], bit_depth: u8) -> Result<Vec<u8>> {
        match self {
            Self::H264 => packets::record_of_h264(headers),
            Self::Hevc => packets::record_of_hevc(headers, bit_depth),
            Self::Av1 => {
                let missing = || refused("the driver tells no headers of the stream");
                let units = packets::av1_units(headers)?;
                let header = units.into_iter().find(|&(kind, _)| kind == OBU_SEQUENCE_HEADER);
                let (_, header) = header.ok_or_else(missing)?;
                let (level, is_high_tier) = level_of_av1(header).ok_or_else(missing)?;
                Ok(packets::av1_record(level, is_high_tier, bit_depth, header))
            }
        }
    }
}

/// `seq_level_idx` and `seq_tier` of the first operating point (section 5.5.1 of the specification).
fn level_of_av1(unit: &[u8]) -> Option<(u8, bool)> {
    const FIRST_WITH_TIERS: u8 = 8;
    let place = crate::decoders::av1::Unit::first(unit)?;
    let mut bits = BitReader::new(unit.get(place.payload..place.end)?);
    let _profile = bits.read(3);
    let _is_still = bits.flag();
    let is_reduced = bits.flag();
    if is_reduced {
        return Some((bits.read(5) as u8, false));
    }
    let has_timing = bits.flag();
    if has_timing {
        // it was not asked for
        return None;
    }
    let _has_delay = bits.flag();
    let _more_points = bits.read(5);
    let _layers = bits.read(12);
    let level = bits.read(5) as u8;
    let is_high_tier = level >= FIRST_WITH_TIERS && bits.flag();
    (!bits.is_overread()).then_some((level, is_high_tier))
}

/// Everything that NVENC is told about a stream.
pub(super) struct Parameters {
    /// Its pointer to `config` is set where it is handed to the driver.
    pub(super) initialize: NV_ENC_INITIALIZE_PARAMS,
    pub(super) config: NV_ENC_CONFIG,
}

// SAFETY: the pointers in the structures are null, or they are set anew before every use.
unsafe impl Send for Parameters {}

impl Parameters {
    /// `config` is that of the preset for the speed.
    pub(super) fn new(kind: Kind, stream: &EncoderConfig, look: Look, mut config: NV_ENC_CONFIG) -> Self {
        let mut initialize = NV_ENC_INITIALIZE_PARAMS::zeroed();
        initialize.version = version::INITIALIZE;
        initialize.encodeGUID = kind.guid();
        initialize.presetGUID = preset_of(stream.speed);
        initialize.tuningInfo = NV_ENC_TUNING_INFO_HIGH_QUALITY;
        initialize.encodeWidth = stream.width;
        initialize.encodeHeight = stream.height;
        initialize.darWidth = stream.width;
        initialize.darHeight = stream.height;
        initialize.frameRateNum = stream.frame_duration.denominator;
        initialize.frameRateDen = stream.frame_duration.numerator;
        initialize.enablePTD = 1;
        initialize.bitfield_1 = flags::SPLITENCODEMODE.of(NV_ENC_SPLIT_DISABLE_MODE);

        config.version = version::CONFIG;
        config.profileGUID = kind.profile(stream);
        // key pictures are asked for one by one
        config.gopLength = NVENC_INFINITE_GOPLENGTH;
        config.frameIntervalP = 1;
        config.frameFieldMode = NV_ENC_PARAMS_FRAME_FIELD_MODE_FRAME;
        // without the controllers and the look ahead that a preset may bring
        let mut rate = NV_ENC_RC_PARAMS::zeroed();
        rate.version = version::RATE;
        rate.rateControlMode = NV_ENC_PARAMS_RC_CONSTQP;
        rate.multiPass = NV_ENC_MULTI_PASS_DISABLED;
        config.rcParams = rate;
        match kind {
            Kind::H264 => describe_h264(&mut config, stream, look),
            Kind::Hevc => describe_hevc(&mut config, stream, look),
            Kind::Av1 => describe_av1(&mut config, stream, look),
        }
        Self { initialize, config }
    }

    /// Whether anything changed that the driver has to hear of before the picture.
    pub(super) fn set_quantiser(&mut self, is_key: bool, quantiser: u32) -> bool {
        let NV_ENC_QP {
            qpInterP: predicted,
            qpInterB: from_both_sides,
            qpIntra: key,
        } = &mut self.config.rcParams.constQP;
        let place = if is_key { key } else { predicted };
        let is_new = *place != quantiser;
        *place = quantiser;
        if !is_key {
            *from_both_sides = quantiser;
        }
        is_new
    }
}

fn colors(look: Look) -> NV_ENC_CONFIG_H264_VUI_PARAMETERS {
    let mut colors = NV_ENC_CONFIG_H264_VUI_PARAMETERS::zeroed();
    colors.videoSignalTypePresentFlag = 1;
    colors.videoFormat = NV_ENC_VUI_VIDEO_FORMAT_UNSPECIFIED;
    colors.videoFullRangeFlag = look.full_range.into();
    if let Some([primaries, transfer, matrix]) = look.color_codes {
        colors.colourDescriptionPresentFlag = 1;
        colors.colourPrimaries = primaries.into();
        colors.transferCharacteristics = transfer.into();
        colors.colourMatrix = matrix.into();
    }
    // tells players that no picture has to wait for a later one
    colors.bitstreamRestrictionFlag = 1;
    colors
}

fn describe_h264(config: &mut NV_ENC_CONFIG, stream: &EncoderConfig, look: Look) {
    // SAFETY: every member of the union is made of numbers and null pointers, for which any bits are valid.
    let h264 = unsafe { &mut config.encodeCodecConfig.h264Config };
    h264.idrPeriod = NVENC_INFINITE_GOPLENGTH;
    h264.chromaFormatIDC = CHROMA_420;
    h264.outputBitDepth = stream.bit_depth.into();
    h264.inputBitDepth = stream.bit_depth.into();
    h264.sliceMode = 0;
    h264.sliceModeData = 0;
    h264.useBFramesAsRef = 0;
    h264.tfLevel = NV_ENC_TEMPORAL_FILTER_LEVEL_0;
    h264.bitfield_1 = 0;
    if stream.for_old_players {
        h264.entropyCodingMode = NV_ENC_H264_ENTROPY_CODING_MODE_CAVLC;
    }
    h264.h264VUIParameters = colors(look);
}

fn describe_hevc(config: &mut NV_ENC_CONFIG, stream: &EncoderConfig, look: Look) {
    // SAFETY: every member of the union is made of numbers and null pointers, for which any bits are valid.
    let hevc = unsafe { &mut config.encodeCodecConfig.hevcConfig };
    hevc.idrPeriod = NVENC_INFINITE_GOPLENGTH;
    hevc.outputBitDepth = stream.bit_depth.into();
    hevc.inputBitDepth = stream.bit_depth.into();
    hevc.sliceMode = 0;
    hevc.sliceModeData = 0;
    hevc.useBFramesAsRef = 0;
    hevc.tfLevel = NV_ENC_TEMPORAL_FILTER_LEVEL_0;
    hevc.bitfield_1 = hevc_flags::CHROMAFORMATIDC.of(CHROMA_420);
    hevc.hevcVUIParameters = colors(look);
}

fn describe_av1(config: &mut NV_ENC_CONFIG, stream: &EncoderConfig, look: Look) {
    // SAFETY: every member of the union is made of numbers and null pointers, for which any bits are valid.
    let av1 = unsafe { &mut config.encodeCodecConfig.av1Config };
    av1.idrPeriod = NVENC_INFINITE_GOPLENGTH;
    av1.outputBitDepth = stream.bit_depth.into();
    av1.inputBitDepth = stream.bit_depth.into();
    av1.useBFramesAsRef = 0;
    av1.tfLevel = NV_ENC_TEMPORAL_FILTER_LEVEL_0;
    av1.bitfield_1 = av1_flags::CHROMAFORMATIDC.of(CHROMA_420) | av1_flags::REPEATSEQHDR.of(true);
    let [primaries, transfer, matrix] = look
        .color_codes
        .filter(|&codes| codes != packets::SRGB)
        .unwrap_or(UNSPECIFIED);
    av1.colorPrimaries = primaries.into();
    av1.transferCharacteristics = transfer.into();
    av1.matrixCoefficients = matrix.into();
    av1.colorRange = look.full_range.into();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoders::common::FrameDuration;

    fn parameters(kind: Kind, change: impl FnOnce(&mut EncoderConfig)) -> Parameters {
        let mut stream = EncoderConfig::new(640, 360, 25);
        change(&mut stream);
        let look = Look::of_colors(true, [9, 16, 9]);
        Parameters::new(kind, &stream, look, NV_ENC_CONFIG::zeroed())
    }

    #[test]
    fn streams_are_described() {
        let duration = FrameDuration::new(1001, 30_000);
        let parameters = parameters(Kind::Hevc, |stream| {
            stream.bit_depth = 10;
            stream.frame_duration = duration;
        });
        let initialize = &parameters.initialize;
        assert_eq!((initialize.encodeWidth, initialize.encodeHeight), (640, 360));
        assert_eq!((initialize.frameRateNum, initialize.frameRateDen), (30_000, 1001));
        assert!(is_same(&initialize.encodeGUID, &Kind::Hevc.guid()));
        assert!(is_same(&parameters.config.profileGUID, &HEVC_MAIN_10));
        // SAFETY: it is the member that was written.
        let hevc = unsafe { parameters.config.encodeCodecConfig.hevcConfig };
        assert_eq!((hevc.outputBitDepth, hevc.inputBitDepth), (10, 10));
        assert_eq!(hevc_flags::CHROMAFORMATIDC.read(hevc.bitfield_1), CHROMA_420);
        assert_eq!(hevc.hevcVUIParameters.transferCharacteristics, 16);
        assert_eq!(hevc.hevcVUIParameters.videoFullRangeFlag, 1);
    }

    #[test]
    fn old_players_get_the_baseline() {
        let parameters = parameters(Kind::H264, |stream| stream.for_old_players = true);
        assert!(is_same(&parameters.config.profileGUID, &BASELINE));
        // SAFETY: it is the member that was written.
        let h264 = unsafe { parameters.config.encodeCodecConfig.h264Config };
        assert_eq!(h264.entropyCodingMode, NV_ENC_H264_ENTROPY_CODING_MODE_CAVLC);
    }

    #[test]
    fn quantisers_change_only_when_they_differ() {
        let mut parameters = parameters(Kind::Av1, |_| ());
        assert!(parameters.set_quantiser(true, 80));
        assert!(parameters.set_quantiser(false, 90));
        assert!(!parameters.set_quantiser(true, 80));
        assert!(!parameters.set_quantiser(false, 90));
        assert!(parameters.set_quantiser(false, 91));
        let quantisers = parameters.config.rcParams.constQP;
        assert_eq!((quantisers.qpIntra, quantisers.qpInterP), (80, 91));
    }

    #[test]
    fn records_are_made_of_the_headers() {
        let h264 = [0, 0, 0, 1, 0x67, 100, 0, 40, 7, 0, 0, 1, 0x68, 9];
        assert_eq!(
            Kind::H264.record(&h264, 8).unwrap(),
            [
                1, 100, 0, 40, 0xFF, 0xE1, 0, 5, 0x67, 100, 0, 40, 7, 1, 0, 2, 0x68, 9, 0xFD, 0xF8, 0xF8, 0
            ]
        );
        Kind::H264.record(&h264[..9], 8).unwrap_err();

        let video = [0x40, 1, 1];
        let sequence = [0x42, 1, 1, 1, 0x60, 0, 0, 3, 0, 0x90, 0, 0, 3, 0, 0, 3, 0, 93, 5];
        let picture = [0x44, 1, 1];
        let headers = [video.as_slice(), &sequence, &picture].map(crate::hw::units::with_start_code);
        let record = Kind::Hevc.record(&headers.concat(), 8).unwrap();
        assert_eq!(record[..13], [1, 1, 0x60, 0, 0, 0, 0x90, 0, 0, 0, 0, 0, 93]);
        assert!(record.ends_with(&picture));
    }

    #[test]
    fn records_of_av1_tell_the_level() {
        let mut bits = crate::hw::units::BitWriter::default();
        // profile, still, reduced, timing, delay, points, layers
        for (value, length) in [(0_u32, 3), (0, 1), (0, 1), (0, 1), (0, 1), (0, 5), (0, 12)] {
            bits.put(value, length);
        }
        bits.put(13_u32, 5);
        bits.flag(true);
        let content = bits.finish();
        let mut header = vec![OBU_SEQUENCE_HEADER << 3 | 0b10, content.len() as u8];
        header.extend(content);
        let stream = [[0x12, 0].as_slice(), &header].concat();
        let record = Kind::Av1.record(&stream, 10).unwrap();
        assert_eq!(record[..4], [0x81, 13, 0b1100_1100, 0]);
        assert_eq!(record[4..], header);
    }
}
