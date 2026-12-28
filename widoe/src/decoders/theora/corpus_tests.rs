//! Every sample of this decoder in `tests/corpus` against ffmpeg.

use crate::media::VideoCodec;

#[test]
fn samples_match_ffmpeg() {
    crate::decoders::testing::check_codecs(&[VideoCodec::Theora]);
}
