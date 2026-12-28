//! Every sample of this decoder in `tests/corpus` against ffmpeg, and damaged copies on several threads.

#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "a sample that cannot be read fails the test"
)]

use std::{fs, iter, path::Path};

use crate::{
    Limits, codecs, containers,
    media::{Frame, VideoCodec},
};

/// Decodes a sample after inverting a few bytes of every packet and returns the errors as well.
fn decode_damaged(path: &Path, threads: usize) -> (Vec<Frame>, Vec<String>) {
    const DISTANCE: usize = 1009;
    let data = fs::read(path).unwrap();
    let mut demuxer = containers::open(&data, Limits::default(), &crate::Cancel::default()).unwrap();
    let mut decoder = codecs::open(&demuxer.info().tracks[0], Limits::default(), &crate::Cancel::default()).unwrap();
    decoder.set_threads(threads);
    let (mut frames, mut errors) = (Vec::new(), Vec::new());
    while let Some(mut packet) = demuxer.next_packet().unwrap() {
        for byte in packet.data.to_mut().iter_mut().skip(DISTANCE / 2).step_by(DISTANCE) {
            *byte ^= 0xFF;
        }
        errors.extend(decoder.send(&packet).err().map(|error| error.to_string()));
        frames.extend(iter::from_fn(|| decoder.receive()));
    }
    errors.extend(decoder.flush().err().map(|error| error.to_string()));
    frames.extend(iter::from_fn(|| decoder.receive()));
    (frames, errors)
}

#[test]
fn samples_match_ffmpeg() {
    crate::decoders::testing::check_codecs(&[VideoCodec::Mpeg1, VideoCodec::Mpeg2]);
}

#[test]
fn damage_gives_the_same_on_threads() {
    let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/mpeg2");
    for name in ["simple.mkv", "bidirectional.mp4", "interlaced.mkv", "yuv422.mov"] {
        let single = decode_damaged(&samples.join(name), 1);
        assert!(!single.1.is_empty(), "{name}: the damage was not noticed");
        assert!(
            single == decode_damaged(&samples.join(name), 4),
            "{name}: other frames or errors"
        );
    }
}
