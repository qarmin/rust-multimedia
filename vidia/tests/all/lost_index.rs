//! MP4 files without an index whose video says nothing about itself, as those of phones and cameras.
#![cfg(all(feature = "repair", feature = "containers", feature = "codecs", feature = "h264"))]

use vidia::{
    Cancel, Limits, Threads, VideoReader,
    media::Frame,
    repair::{Method, Outcome, RepairOptions, Repaired, repair},
};

use crate::repair::{assert_faithful, read};

const SAMPLES: [&str; 10] = [
    "h264/baseline_cavlc.mp4",
    "h264/high422.mp4",
    "h264/high_8x8dct_cabac.mp4",
    "h264/interlaced_cabac.mp4",
    "h264/main_cabac_b.mp4",
    "h264/no_deblock_low_qp.mp4",
    "h264/open_gop.mp4",
    "h264/slices_cabac.mp4",
    "h264/weighted_fade.mp4",
    "h264/zerolatency_refresh.mp4",
];

/// The data of a sample without its index and without the note that x264 leaves about its settings.
fn without_settings(name: &str) -> Vec<u8> {
    const NOTE: &[u8] = b"x264 - core";
    const INDEX: &[u8] = b"moov";
    let mut data = read(name);
    let find = |data: &[u8], text: &[u8]| data.windows(text.len()).position(|bytes| bytes == text);
    if let Some(note) = find(&data, NOTE) {
        data[note..note + NOTE.len()].fill(b'-');
    }
    let index = find(&data, INDEX).unwrap() - size_of::<u32>();
    let size = u32::from_be_bytes(data[index..index + size_of::<u32>()].try_into().unwrap()) as usize;
    data.drain(index..index + size);
    data
}

fn options() -> RepairOptions {
    RepairOptions {
        threads: Threads::new(4),
        ..RepairOptions::default()
    }
}

fn rebuilt<'a>(name: &str, data: &'a [u8]) -> Repaired<'a> {
    let Outcome::Repaired(result) = repair(data, &options()).unwrap() else {
        panic!("{name} is not repaired");
    };
    assert_eq!(result.method, Method::IndexRebuilt, "{name}");
    assert!(result.has_guessed_settings && result.verified, "{name}");
    *result
}

fn frames(data: &[u8]) -> Vec<Frame> {
    let mut reader = VideoReader::open(data, Limits::default(), &Cancel::default()).unwrap();
    std::iter::from_fn(|| Some(reader.next_frame().unwrap()?.1)).collect()
}

#[test]
fn settings_of_h264_are_found_by_decoding() {
    for name in SAMPLES {
        let original = read(name);
        let data = without_settings(name);
        let result = rebuilt(name, &data);
        assert_faithful(name, &original, &result);
        assert_eq!(
            frames(&result.output.to_bytes()).len(),
            frames(&original).len(),
            "{name}"
        );
    }
}

#[test]
fn noise_has_no_settings() {
    let mut data = without_settings("h264/main_cabac_b.mp4");
    let start = data.len() / 8;
    let mut state = 1_u32;
    for byte in &mut data[start..] {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *byte = (state >> 24) as u8;
    }
    assert!(matches!(repair(&data, &options()).unwrap(), Outcome::Unrecoverable(_)));
}

#[test]
fn lost_macroblocks_are_counted() {
    const NAME: &str = "h264/baseline_cavlc.mp4";
    let mut data = read(NAME);
    let whole = frames(&data);
    assert!(whole.iter().all(|frame| frame.lost_blocks.is_none()));
    let start = data.windows(4).position(|bytes| bytes == b"mdat").unwrap();
    // in the middle of the first picture
    data[start + 3000..start + 3016].fill(0xFF);
    let mut reader = VideoReader::open(data.as_slice(), Limits::default(), &Cancel::default()).unwrap();
    let damaged = loop {
        match reader.next_frame() {
            Ok(Some((_, frame))) if frame.damaged => break frame,
            Ok(Some(_)) | Err(_) => {}
            Ok(None) => panic!("no picture is damaged"),
        }
    };
    let lost = damaged.lost_blocks.unwrap();
    assert_eq!(
        lost.total,
        damaged.width.div_ceil(lost.side) * damaged.height.div_ceil(lost.side)
    );
    assert!(
        lost.first > 0 && lost.count > 0 && lost.first + lost.count <= lost.total,
        "{lost:?}"
    );
}
