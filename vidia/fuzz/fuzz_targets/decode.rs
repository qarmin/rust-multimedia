//! Hands packets of any content to a decoder. The first byte chooses the codec, the packets are parted by a marker that
//! is unlikely in coded video, and the first one is the configuration. A decoder that only
//! checks has to find the same errors and as many frames. With the highest bit of the first byte the frames have to be the
//! same when several threads decode them.
#![no_main]

use std::borrow::Cow;

use libfuzzer_sys::fuzz_target;
use vidia::{
    Limits, codecs,
    media::{Frame, Packet, Orientation, TimeBase, Track, TrackKind, VideoCodec, VideoTrack},
};

const MARKER: &[u8] = b"PACK";
const ON_THREADS: u8 = 0x80;
const THREADS: usize = 3;
const CODECS: [VideoCodec; 24] = [
    VideoCodec::H264,
    VideoCodec::Hevc,
    VideoCodec::Av1,
    VideoCodec::Vp8,
    VideoCodec::Vp9,
    VideoCodec::Mpeg1,
    VideoCodec::Mpeg2,
    VideoCodec::Mpeg4Part2,
    VideoCodec::H263,
    VideoCodec::Sorenson,
    VideoCodec::Mjpeg,
    VideoCodec::Wmv3,
    VideoCodec::Vc1,
    VideoCodec::MsMpeg4V1,
    VideoCodec::MsMpeg4V2,
    VideoCodec::MsMpeg4V3,
    VideoCodec::Wmv1,
    VideoCodec::Theora,
    VideoCodec::Ffv1,
    VideoCodec::Prores,
    VideoCodec::Dnxhd,
    VideoCodec::Vp3,
    VideoCodec::Wmv2,
    VideoCodec::Dv,
];

fn parts(mut data: &[u8]) -> Vec<&[u8]> {
    let mut parts = Vec::new();
    while let Some(at) = data.windows(MARKER.len()).position(|window| window == MARKER) {
        parts.push(&data[..at]);
        data = &data[at + MARKER.len()..];
    }
    parts.push(data);
    parts
}

fn packet<'a>(index: usize, data: &'a [u8]) -> Packet<'a> {
    Packet {
        track: 1,
        offset: 0,
        pts: Some(index as i64),
        dts: None,
        key: index == 0,
        new_config: None,
        data: Cow::Borrowed(data),
    }
}

/// The errors of a decoder that does not have to make samples, and the count of its frames.
fn check(track: &Track, packets: &[&[u8]], limits: Limits) -> (Vec<String>, usize) {
    let Ok(mut decoder) = codecs::open(track, limits, &vidia::Cancel::default()) else {
        return Default::default();
    };
    decoder.only_check();
    let mut errors = Vec::new();
    let mut count = 0;
    for (index, data) in packets.iter().enumerate() {
        errors.extend(decoder.send(&packet(index, data)).err().map(|error| error.to_string()));
        count += std::iter::repeat_with(|| decoder.skip()).take_while(|&has| has).count();
    }
    errors.extend(decoder.flush().err().map(|error| error.to_string()));
    count += std::iter::repeat_with(|| decoder.skip()).take_while(|&has| has).count();
    (errors, count)
}

fn decode(track: &Track, packets: &[&[u8]], limits: Limits, threads: usize) -> (Vec<String>, Vec<Frame>) {
    let Ok(mut decoder) = codecs::open(track, limits, &vidia::Cancel::default()) else {
        return Default::default();
    };
    decoder.set_threads(threads);
    let mut errors = Vec::new();
    let mut frames = Vec::new();
    let mut keep = |frame: Frame| {
        assert!(u64::from(frame.width) * u64::from(frame.height) <= limits.max_pixels);
        drop(frame.to_rgb_buffer());
        frames.push(frame);
    };
    for (index, data) in packets.iter().enumerate() {
        errors.extend(decoder.send(&packet(index, data)).err().map(|error| error.to_string()));
        std::iter::from_fn(|| decoder.receive()).for_each(&mut keep);
    }
    errors.extend(decoder.flush().err().map(|error| error.to_string()));
    std::iter::from_fn(|| decoder.receive()).for_each(&mut keep);
    (errors, frames)
}

fuzz_target!(|data: &[u8]| {
    let Some((&choice, data)) = data.split_first() else {
        return;
    };
    let limits = Limits {
        max_pixels: 1 << 20,
        ..Limits::default()
    };
    let parts = parts(data);
    let Some((config, packets)) = parts.split_first() else {
        return;
    };
    let track = Track {
        id: 1,
        kind: TrackKind::Video(VideoTrack {
            codec: CODECS[usize::from(choice & !ON_THREADS) % CODECS.len()],
            width: 64,
            height: 64,
            orientation: Orientation::UPRIGHT,
            pixel_aspect: None,
            color: Default::default(),
            hdr: Default::default(),
            scanning: None,
        }),
        time_base: TimeBase::new(1, 25),
        duration: None,
        packet_count: None,
        byte_count: None,
        nominal_frame_rate: None,
        codec_config: config.to_vec(),
    };
    let (errors, one) = decode(&track, packets, limits, 1);
    assert_eq!(
        (errors, one.len()),
        check(&track, packets, limits),
        "other findings without samples"
    );
    if choice & ON_THREADS != 0 {
        assert!(
            one == decode(&track, packets, limits, THREADS).1,
            "other frames on threads"
        );
    }
});
