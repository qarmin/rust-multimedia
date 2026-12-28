//! Every sample of this decoder in `tests/corpus` against ffmpeg.

#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "a panic is how a test fails"
)]

use crate::{
    Cancel, Limits, codecs, containers,
    media::{Plane, VideoCodec},
};

#[test]
fn samples_match_ffmpeg() {
    crate::decoders::testing::check_codecs(&[VideoCodec::Prores]);
}

#[test]
fn transparency_is_handed_out() {
    const LARGEST: u16 = (1 << 12) - 1;
    let data = std::fs::read(crate::decoders::testing::corpus().join("prores/alpha_4444.mov")).unwrap();
    let mut demuxer = containers::open(&data, Limits::default(), &Cancel::default()).unwrap();
    let mut decoder = codecs::open(&demuxer.info().tracks[0], Limits::default(), &Cancel::default()).unwrap();
    decoder.send(&demuxer.next_packet().unwrap().unwrap()).unwrap();
    let frame = decoder.receive().unwrap();
    let Some(Plane::U16(alpha)) = &frame.alpha else {
        panic!("{:?}", frame.alpha);
    };
    assert_eq!(alpha.len(), frame.width as usize * frame.height as usize);
    assert!(alpha.iter().all(|&sample| sample <= LARGEST));
}
