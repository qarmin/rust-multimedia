//! MP4 files without an index whose video says nothing about itself, as those of phones and cameras.
#![cfg(all(feature = "repair", feature = "containers", feature = "codecs", feature = "h264"))]

use vidia::{
    Cancel, Limits, Threads, VideoReader, containers,
    media::Frame,
    repair::{Method, Outcome, Reference, RepairOptions, Repaired, repair},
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

fn find(data: &[u8], text: &[u8]) -> Option<usize> {
    data.windows(text.len()).position(|bytes| bytes == text)
}

/// The data of a sample without its index and without the note that x264 leaves about its settings.
fn without_settings(name: &str) -> Vec<u8> {
    const NOTE: &[u8] = b"x264 - core";
    let mut data = without_index(name);
    if let Some(note) = find(&data, NOTE) {
        data[note..note + NOTE.len()].fill(b'-');
    }
    data
}

fn without_index(name: &str) -> Vec<u8> {
    const INDEX: &[u8] = b"moov";
    let mut data = read(name);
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

/// Data of the packets of the first track that is no video, and the seconds from its start to the start of the last one.
fn sound(data: &[u8]) -> (Vec<Vec<u8>>, f64) {
    let mut demuxer = containers::open(data, Limits::default(), &Cancel::default()).unwrap();
    let track = demuxer.info().tracks.iter().find(|track| track.video().is_none());
    let track = track.expect("a track of sound").clone();
    let packets = std::iter::from_fn(|| demuxer.next_packet().unwrap()).filter(|packet| packet.track == track.id);
    let packets: Vec<_> = packets.collect();
    let times: Vec<_> = packets.iter().filter_map(|packet| packet.pts).collect();
    let length = times.iter().max().unwrap() - times.iter().min().unwrap();
    (
        packets.into_iter().map(|packet| packet.data.into_owned()).collect(),
        track.time_base.seconds(length),
    )
}

#[test]
fn sound_comes_back_with_the_pictures() {
    for name in ["mp4/audio_moov_last.mp4", "mp4/quicktime_pcm.mov"] {
        let original = read(name);
        let data = without_index(name);
        let result = crate::repair::fixed(&data);
        assert_eq!(result.method, Method::IndexRebuilt, "{name}");
        assert_faithful(name, &original, &result);
        let output = result.output.to_bytes();
        let ((old, old_length), (new, new_length)) = (sound(&original), sound(&output));
        assert_eq!(new.concat(), old.concat(), "{name}");
        assert!(
            (new_length - old_length).abs() < 0.05,
            "{name}: {new_length} {old_length}"
        );
        let last = |data: &[u8]| frames(data).last().unwrap().pts;
        assert!(last(&output).is_some(), "{name}");
        assert!(
            matches!(repair(&output, &options()).unwrap(), Outcome::Intact),
            "{name}"
        );
    }
}

/// Pictures that begin with a start code, and nothing tells where they end.
#[test]
fn old_codecs_of_phones_come_back() {
    const WITH_SOUND: &str = "h263/phone_sound.3gp";
    for name in [
        WITH_SOUND,
        "h263/four_vectors.mov",
        "h263/groups.mov",
        "h263/phone.3gp",
        "h263/version_2_tools.mov",
        "mpeg4/four_vectors.mp4",
        "mpeg4/partitioned.mp4",
        "mpeg4/video_packets.mp4",
    ] {
        let original = read(name);
        let reference = name
            .starts_with("mpeg4")
            .then(|| Reference::new(&original, Limits::default()).unwrap());
        let options = RepairOptions { reference, ..options() };
        let data = without_index(name);
        let Outcome::Repaired(result) = repair(&data, &options).unwrap() else {
            panic!("{name} is not repaired");
        };
        assert_eq!(result.method, Method::IndexRebuilt, "{name}");
        assert_faithful(name, &original, &result);
        let new = result.output.to_bytes();
        assert_eq!(frames(&new).len(), frames(&original).len(), "{name}");
        if name == WITH_SOUND {
            let ((packets, length), (new_packets, new_length)) = (sound(&original), sound(&new));
            // the one in front of the first picture lies alone among headers
            assert!(
                new_packets == packets[1..],
                "{name}: {} of {}",
                new_packets.len(),
                packets.len()
            );
            assert!(
                (new_length - length).abs() < 0.05,
                "{name}: {new_length} instead of {length} s"
            );
        }
    }
}
