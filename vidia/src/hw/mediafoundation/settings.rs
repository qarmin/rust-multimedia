//! How a stream is described to Media Foundation.

use std::mem::ManuallyDrop;

use windows::{
    Win32::{
        Foundation::VARIANT_TRUE,
        Media::MediaFoundation::{
            CODECAPI_AVEncCommonLowLatency, CODECAPI_AVEncCommonQualityVsSpeed, CODECAPI_AVEncCommonRateControlMode,
            CODECAPI_AVEncMPVDefaultBPictureCount, CODECAPI_AVEncMPVGOPSize, CODECAPI_AVEncVideoEncodeQP, ICodecAPI,
            IMFMediaType, MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
            MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
            MF_MT_TRANSFER_FUNCTION, MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_VIDEO_PRIMARIES, MF_MT_YUV_MATRIX,
            MFMediaType_Video, MFNominalRange_0_255, MFNominalRange_16_235, MFVideoFormat_H264, MFVideoFormat_HEVC,
            MFVideoFormat_NV12, MFVideoFormat_P010, MFVideoInterlace_Progressive, MFVideoPrimaries_BT470_2_SysBG,
            MFVideoPrimaries_BT470_2_SysM, MFVideoPrimaries_BT709, MFVideoPrimaries_BT2020, MFVideoPrimaries_SMPTE170M,
            MFVideoPrimaries_SMPTE240M, MFVideoTransFunc_22, MFVideoTransFunc_28, MFVideoTransFunc_240M,
            MFVideoTransFunc_709, MFVideoTransFunc_2084, MFVideoTransFunc_HLG, MFVideoTransFunc_sRGB,
            MFVideoTransferMatrix_BT601, MFVideoTransferMatrix_BT709, MFVideoTransferMatrix_BT2020_10,
            MFVideoTransferMatrix_SMPTE240M, eAVEncCommonRateControlMode_Quality, eAVEncH264VProfile_ConstrainedBase,
            eAVEncH264VProfile_High, eAVEncH265VProfile_Main_420_8, eAVEncH265VProfile_Main_420_10,
        },
        System::Variant::{VARENUM, VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_BOOL, VT_UI4},
    },
    core::GUID,
};

use crate::{
    decoders::common::error::Result,
    encoders::common::{EncoderConfig, Look, Speed},
    hw::{com::failed, frames::Format, written::Kind},
};

pub(super) const fn subtype_of(kind: Kind) -> GUID {
    match kind {
        Kind::H264 => MFVideoFormat_H264,
        Kind::Hevc => MFVideoFormat_HEVC,
    }
}

const fn profile_of(kind: Kind, config: &EncoderConfig) -> u32 {
    let number = match kind {
        Kind::H264 if config.for_old_players => eAVEncH264VProfile_ConstrainedBase.0,
        Kind::H264 => eAVEncH264VProfile_High.0,
        Kind::Hevc if config.bit_depth > 8 => eAVEncH265VProfile_Main_420_10.0,
        Kind::Hevc => eAVEncH265VProfile_Main_420_8.0,
    };
    number.cast_unsigned()
}

pub(super) const fn pixels_of(format: Format) -> GUID {
    match format {
        Format::Nv12 => MFVideoFormat_NV12,
        Format::P010 => MFVideoFormat_P010,
    }
}

/// Bytes of a row of samples.
pub(super) const fn stride_of(format: Format, width: u32) -> u32 {
    match format {
        Format::Nv12 => width,
        Format::P010 => 2 * width,
    }
}

const fn pair(high: u32, low: u32) -> u64 {
    (high as u64) << 32 | low as u64
}

/// The numbers of Media Foundation for those of ITU-T H.273, `None` where it has none or nobody told.
fn colors_of(codes: [u8; 3]) -> [Option<u32>; 3] {
    let [primaries, transfer, matrix] = codes;
    let primaries = match primaries {
        1 => Some(MFVideoPrimaries_BT709),
        4 => Some(MFVideoPrimaries_BT470_2_SysM),
        5 => Some(MFVideoPrimaries_BT470_2_SysBG),
        6 => Some(MFVideoPrimaries_SMPTE170M),
        7 => Some(MFVideoPrimaries_SMPTE240M),
        9 => Some(MFVideoPrimaries_BT2020),
        _ => None,
    };
    let transfer = match transfer {
        // the curves of BT.601 and BT.2020 are the same as that of BT.709
        1 | 6 | 14 | 15 => Some(MFVideoTransFunc_709),
        4 => Some(MFVideoTransFunc_22),
        5 => Some(MFVideoTransFunc_28),
        7 => Some(MFVideoTransFunc_240M),
        13 => Some(MFVideoTransFunc_sRGB),
        16 => Some(MFVideoTransFunc_2084),
        18 => Some(MFVideoTransFunc_HLG),
        _ => None,
    };
    let matrix = match matrix {
        1 => Some(MFVideoTransferMatrix_BT709),
        5 | 6 => Some(MFVideoTransferMatrix_BT601),
        7 => Some(MFVideoTransferMatrix_SMPTE240M),
        9 => Some(MFVideoTransferMatrix_BT2020_10),
        _ => None,
    };
    [
        primaries.map(|number| number.0.cast_unsigned()),
        transfer.map(|number| number.0.cast_unsigned()),
        matrix.map(|number| number.0.cast_unsigned()),
    ]
}

/// What both sides of the encoder have in common.
fn describe(target: &IMFMediaType, subtype: &GUID, config: &EncoderConfig, look: Look) -> windows::core::Result<()> {
    let rate = config.frame_duration;
    let range = if look.full_range {
        MFNominalRange_0_255
    } else {
        MFNominalRange_16_235
    };
    let colors = look.color_codes.map(colors_of).unwrap_or_default();
    let keys = [MF_MT_VIDEO_PRIMARIES, MF_MT_TRANSFER_FUNCTION, MF_MT_YUV_MATRIX];
    // SAFETY: the type is valid, and each key gets a value of the kind that its description names.
    unsafe {
        target.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        target.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        target.SetUINT64(&MF_MT_FRAME_SIZE, pair(config.width, config.height))?;
        target.SetUINT64(&MF_MT_FRAME_RATE, pair(rate.denominator, rate.numerator))?;
        target.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
        target.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0.cast_unsigned())?;
        target.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, range.0.cast_unsigned())?;
        for (key, value) in keys.iter().zip(colors) {
            if let Some(value) = value {
                target.SetUINT32(key, value)?;
            }
        }
    }
    Ok(())
}

pub(super) fn describe_output(target: &IMFMediaType, kind: Kind, config: &EncoderConfig, look: Look) -> Result<()> {
    describe(target, &subtype_of(kind), config, look).map_err(failed("the type of the output"))?;
    let rate = config.frame_duration;
    // one bit for each sample; it only has to be there, as the quantiser decides
    let bits = u64::from(config.width) * u64::from(config.height) * u64::from(rate.denominator)
        / u64::from(rate.numerator.max(1));
    let bits = u32::try_from(bits).unwrap_or(u32::MAX);
    // SAFETY: as in `describe`.
    unsafe {
        target
            .SetUINT32(&MF_MT_AVG_BITRATE, bits)
            .and_then(|()| target.SetUINT32(&MF_MT_MPEG2_PROFILE, profile_of(kind, config)))
    }
    .map_err(failed("the profile of the output"))
}

pub(super) fn describe_input(target: &IMFMediaType, format: Format, config: &EncoderConfig, look: Look) -> Result<()> {
    describe(target, &pixels_of(format), config, look).map_err(failed("the type of the input"))?;
    // SAFETY: as in `describe`.
    unsafe { target.SetUINT32(&MF_MT_DEFAULT_STRIDE, stride_of(format, config.width)) }
        .map_err(failed("the rows of the input"))
}

fn variant(kind: VARENUM, value: VARIANT_0_0_0) -> VARIANT {
    VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                vt: kind,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: value,
            }),
        },
    }
}

pub(super) fn number(value: u32) -> VARIANT {
    variant(VT_UI4, VARIANT_0_0_0 { ulVal: value })
}

/// Counts for the pictures that are handed over from now on.
pub(super) fn set_quantiser(encoder: &ICodecAPI, qp: u8) -> Result<()> {
    // SAFETY: the interface is valid, and this property is a number of 64 bits.
    unsafe { encoder.SetValue(&CODECAPI_AVEncVideoEncodeQP, &VARIANT::from(u64::from(qp))) }
        .map_err(failed("CODECAPI_AVEncVideoEncodeQP"))
}

/// Has to come before the types of the media, after which drivers take some of it no more.
pub(super) fn set_encoder(encoder: &ICodecAPI, config: &EncoderConfig, qp: u8) -> Result<()> {
    /// From the least time to the best files.
    const EFFORT_OF_FAST: u32 = 0;
    const EFFORT_OF_BALANCED: u32 = 50;
    const EFFORT_OF_SLOW: u32 = 100;
    let mode = number(eAVEncCommonRateControlMode_Quality.0.cast_unsigned());
    // SAFETY: the interface is valid, and the value is a number of 32 bits, as this property wants it.
    unsafe { encoder.SetValue(&CODECAPI_AVEncCommonRateControlMode, &raw const mode) }
        .map_err(failed("CODECAPI_AVEncCommonRateControlMode"))?;
    set_quantiser(encoder, qp)?;
    let effort = match config.speed {
        Speed::Fast => EFFORT_OF_FAST,
        Speed::Balanced => EFFORT_OF_BALANCED,
        Speed::Slow => EFFORT_OF_SLOW,
    };
    let no_delay = variant(VT_BOOL, VARIANT_0_0_0 { boolVal: VARIANT_TRUE });
    let wishes = [
        (CODECAPI_AVEncMPVGOPSize, number(config.keyframe_interval.max(1))),
        (CODECAPI_AVEncMPVDefaultBPictureCount, number(0)),
        (CODECAPI_AVEncCommonQualityVsSpeed, number(effort)),
        (CODECAPI_AVEncCommonLowLatency, no_delay),
    ];
    for (key, value) in &wishes {
        // SAFETY: as above, with the kind of value that the description of each property names.
        let result = unsafe { encoder.SetValue(key, value) };
        // drivers without the property have nothing to change
        drop(result);
    }
    Ok(())
}
