use super::*;
use crate::{decoders::vp9::MapFacts, hw::jobs::vp9::job};

#[expect(clippy::unnecessary_wraps, reason = "stands for a search that may fail")]
const fn find(number: u32) -> Option<i32> {
    Some(number as i32 + 10)
}

#[test]
fn header_reaches_its_fields() {
    let mut job = job();
    job.coded.filter_deltas = Some(([1, 0, -1, -1], [0; 2]));
    job.coded.quantizer_deltas = [-2, 3, 0];
    let parameters = picture_parameters(&job, &find).unwrap();
    assert_eq!(
        (parameters.LastRefIdx, parameters.GoldenRefIdx, parameters.AltRefIdx),
        (11, 12, 14)
    );
    assert_eq!(parameters.refFrameSignBias, [0, 0, 0, 1]);
    assert_eq!((parameters.frameTagSize, parameters.offsetToDctParts), (2, 3));
    assert_eq!(parameters.mbRefLfDelta, [1, 0, u32::MAX, u32::MAX]);
    assert_eq!((parameters.qpYAc, parameters.qpYDc, parameters.qpChDc), (40, -2, 3));
    assert_eq!(parameters.bitfield_2, 0);
    let expected = frame::FRAMECONTEXTIDX.of(1_u32)
        | frame::FRAMETYPE.of(true)
        | frame::SHOWFRAME.of(true)
        | frame::SUBSAMPLINGX.of(true)
        | frame::SUBSAMPLINGY.of(true)
        | frame::ALLOW_HIGH_PRECISION_MV.of(true)
        | frame::REFRESHENTROPYPROBS.of(true);
    assert_eq!(u32::from(parameters.bitfield_1), expected);
}

#[test]
fn segments_are_told_as_they_are_coded() {
    let mut job = job();
    job.is_segmented = true;
    job.map = Some(MapFacts {
        tree: [1, 2, 3, 4, 5, 6, 7],
        prediction: None,
    });
    job.coded.features[2] = [Some(-9), None, Some(3), Some(0)];
    let parameters = picture_parameters(&job, &find).unwrap();
    assert_eq!(parameters.bitfield_2, 0b11);
    assert_eq!(parameters.segmentFeatureEnable[2], [1, 0, 1, 1]);
    assert_eq!(parameters.segmentFeatureData[2], [-9, 0, 3, 0]);
    assert_eq!(parameters.segment_pred_probs, [CERTAIN; 3]);
}

#[test]
fn missing_reference_is_refused() {
    let mut job = job();
    job.references[1] = 2;
    assert!(picture_parameters(&job, &find).is_err());
    job.kind = FrameType::Intra;
    let parameters = picture_parameters(&job, &find).unwrap();
    assert_eq!(parameters.GoldenRefIdx, NO_SURFACE);
}
