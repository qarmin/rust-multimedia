//! Which streams the interfaces of drivers can describe at all, whatever a device takes.

use crate::{
    decoders::{
        av1::{FilterMode, RestorationType, SegmentData},
        common::{error::Result, media::Chroma},
        vp9::Interpolation,
    },
    hw::{decoder::refused, frames::Format},
};

/// `profile_idc` of H.264, which has data partitions and switching slices that no driver knows.
const EXTENDED: u8 = 88;
/// The first level whose blocks with two references are never smaller than 8x8, table A-4.
pub(crate) const FIRST_H264_LEVEL_OF_LARGE_BLOCKS: u8 = 31;
/// Table A.8 of H.265
const MOST_COLUMNS: usize = 20;
const MOST_ROWS: usize = 22;
pub(crate) const MOST_HEVC_REFERENCES: usize = 15;
/// Frames of AV1 may pass the size in the sequence header up to the next whole block, which some encoders do.
const AV1_BLOCK: u32 = 8;
/// Up to this one the index of a chroma quantiser is never above 57, as that of luma ends at 51.
const LARGEST_EXACT_CHROMA_OFFSET: i32 = 6;
/// Bit of a quantizer in a segment.
const QUANTIZER_FEATURE: u8 = 1;

pub(crate) fn format_of_h264(job: &crate::decoders::h264::PictureJob) -> Result<Format> {
    let sequence = &job.sequence;
    if sequence.chroma != Chroma::Yuv420 || sequence.separate_planes || sequence.bypasses_transform {
        return Err(refused("H.264 with other samples than 4:2:0"));
    }
    if sequence.profile == EXTENDED || job.picture.has_slice_groups || job.picture.has_redundant_slices {
        return Err(refused("H.264 with tools of the Baseline and Extended profiles"));
    }
    if job.deviates_like_x264 {
        return Err(refused(
            "H.264 with the constrained prediction of x264 in interlaced video",
        ));
    }
    if !job.slices.is_sorted_by_key(|slice| slice.first_macroblock) {
        return Err(refused("H.264 with slices in any order"));
    }
    Format::of_depth(sequence.bit_depth)
}

pub(crate) fn format_of_hevc(job: &crate::decoders::hevc::PictureJob) -> Result<Format> {
    let sequence = &job.sequence;
    let [luma, chroma] = sequence.bit_depths;
    if sequence.chroma != Chroma::Yuv420 || luma != chroma || sequence.is_extended {
        return Err(refused("HEVC with tools of the extended profiles"));
    }
    let [columns, rows] = &job.picture.tiles;
    if columns.len() > MOST_COLUMNS || rows.len() > MOST_ROWS || job.references.len() > MOST_HEVC_REFERENCES {
        return Err(refused("HEVC above the limits of its levels"));
    }
    Format::of_depth(luma as u8)
}

/// The filter of Intel cuts the index of the chroma quantiser at 57, clause 8.7.2.5.5 does not. The larger one is only of
/// consequence with a negative offset, as the strength ends at the last entry of its table otherwise.
pub(crate) fn refuse_inexact_filter_of_hevc(job: &crate::decoders::hevc::PictureJob) -> Result<()> {
    let is_weakened = |segment: &crate::decoders::hevc::SegmentJob| {
        !segment.is_deblocking_disabled && segment.deblocking_offsets[1] < 0
    };
    let offsets = job.picture.chroma_qp_offsets;
    if offsets.iter().any(|&offset| offset > LARGEST_EXACT_CHROMA_OFFSET) && job.segments.iter().any(is_weakened) {
        return Err(refused("HEVC with chroma that hardware does not filter exactly"));
    }
    Ok(())
}

pub(crate) fn format_of_vp9(job: &crate::decoders::vp9::FrameJob) -> Result<Format> {
    if job.chroma != Chroma::Yuv420 {
        return Err(refused("VP9 with more chroma than 4:2:0"));
    }
    Format::of_depth(job.bit_depth)
}

/// The number of a filter inside decoders, which differs from the one in the header of a frame. `None` is for frames where
/// every block chooses.
pub(crate) const fn filter_number_of_vp9(filter: Option<Interpolation>) -> u32 {
    match filter {
        Some(Interpolation::Regular) => 0,
        Some(Interpolation::Smooth) => 1,
        Some(Interpolation::Sharp) => 2,
        Some(Interpolation::Bilinear) => 3,
        None => 4,
    }
}

/// With the largest size of a frame.
pub(crate) fn format_of_av1(job: &crate::decoders::av1::FrameJob) -> Result<((u32, u32), Format)> {
    if job.chroma() != Chroma::Yuv420 {
        return Err(refused("AV1 with other samples than 4:2:0"));
    }
    if job.header.film_grain.present != 0 {
        return Err(refused("AV1 with film grain"));
    }
    if job.scales_references {
        return Err(refused("AV1 with references of another size"));
    }
    let largest = |size: i32| (size as u32).next_multiple_of(AV1_BLOCK);
    let size = (largest(job.sequence.max_width), largest(job.sequence.max_height));
    Ok((size, Format::of_depth(job.bit_depth())?))
}

pub(crate) const fn filter_number_of_av1(filter: FilterMode) -> u8 {
    match filter {
        FilterMode::Regular8Tap => 0,
        FilterMode::Smooth8Tap => 1,
        FilterMode::Sharp8Tap => 2,
        FilterMode::Bilinear => 3,
        FilterMode::Switchable => 4,
    }
}

/// `FrameRestorationType`, whose order is not that of the bits in the header.
pub(crate) const fn restoration_number_of_av1(kind: RestorationType) -> u8 {
    match kind {
        RestorationType::None => 0,
        RestorationType::Wiener => 1,
        RestorationType::SgrProj(_) => 2,
        RestorationType::Switchable => 3,
    }
}

/// Values of the features and a bit for each one in use, by segment.
pub(crate) fn segment_features_of_av1(data: &SegmentData) -> ([[i16; 8]; 8], [u8; 8]) {
    let mut values = [[0; 8]; 8];
    let mut masks = [0; 8];
    for ((segment, values), mask) in data.d.iter().zip(&mut values).zip(&mut masks) {
        let levels = [
            segment.delta_lf_y_v,
            segment.delta_lf_y_h,
            segment.delta_lf_u,
            segment.delta_lf_v,
        ];
        let [vertical, horizontal, blue, red] = levels.map(i16::from);
        *values = [
            segment.delta_q,
            vertical,
            horizontal,
            blue,
            red,
            i16::from(segment.r#ref.max(0)),
            0,
            0,
        ];
        let is_used = [
            segment.delta_q != 0,
            vertical != 0,
            horizontal != 0,
            blue != 0,
            red != 0,
            segment.r#ref >= 0,
            segment.skip != 0,
            segment.globalmv != 0,
        ];
        *mask = is_used
            .iter()
            .rev()
            .fold(0, |mask, &is_used| mask << 1 | u8::from(is_used));
    }
    // the last segment with a feature limits how segments are coded, also when the feature changes nothing
    if let Ok(last) = usize::try_from(data.last_active_segid)
        && let Some(mask) = masks.get_mut(last)
        && *mask == 0
    {
        *mask = QUANTIZER_FEATURE;
    }
    (values, masks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn features_of_segments() {
        let mut data = SegmentData::default();
        for segment in &mut data.d {
            segment.r#ref = -1;
        }
        data.d[1].delta_q = -9;
        data.d[1].delta_lf_u = 3;
        data.d[2].r#ref = 0;
        data.d[2].globalmv = 1;
        data.last_active_segid = 4;
        let (values, masks) = segment_features_of_av1(&data);
        assert_eq!(values[1], [-9, 0, 0, 3, 0, 0, 0, 0]);
        assert_eq!(masks, [0, 0b1001, 0b1010_0000, 0, 1, 0, 0, 0]);
    }
}
