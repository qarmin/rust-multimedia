//! Repair of MP4 files whose tables of times, of key pictures or of sound are damaged.
#![cfg(all(feature = "repair", feature = "containers", feature = "codecs"))]

use std::{fs, ops::Range, path::Path};

use widoe::{
    Cancel, Limits, VideoReader,
    check::{CheckOptions, Verdict, check},
    containers,
    media::{Track, TrackKind},
    repair::{Outcome, RepairOptions, repair},
};

const NAME: usize = 4;
/// Version, flags and count of the entries.
const TABLE_HEAD: usize = 8;
const TICK: f64 = 0.001;

/// Times of all pictures, with their content.
fn shown(data: &[u8]) -> Vec<(f64, String)> {
    let mut reader = VideoReader::open(data, Limits::default(), &Cancel::default()).unwrap();
    let next = || {
        let (time, frame) = reader.next_frame().unwrap()?;
        Some((time, format!("{:?}", frame.planes)))
    };
    std::iter::from_fn(next).collect()
}

/// The entries of the table with this name for one of the tracks, of which the video is the first.
fn entries(data: &[u8], table: [u8; NAME], track: usize) -> Range<usize> {
    let mut places = data.windows(NAME).enumerate().filter(|(_, kind)| *kind == table);
    let (name_at, _) = places.nth(track).unwrap();
    let size = u32::from_be_bytes(*data[name_at - NAME..].first_chunk().unwrap()) as usize;
    name_at + NAME + TABLE_HEAD..name_at - NAME + size
}

fn corpus_file(name: &str) -> Vec<u8> {
    fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus").join(name)).unwrap()
}

/// What repair makes of a file that `check` finds damaged, and nothing wrong with any more.
fn repaired(name: &str, damaged: &[u8]) -> Vec<u8> {
    let report = check(damaged, &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Damaged, "{name}");
    let result = match repair(damaged, &RepairOptions::default()).unwrap() {
        Outcome::Repaired(result) => result,
        other => panic!("{name}: {other:?}"),
    };
    assert!(result.verified, "{name}");
    let output = result.output.to_bytes();
    let report = check(&output, &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Intact, "{name}: {:?}", report.problems);
    output.into_owned()
}

/// The new file has every picture, and each at its time if those are kept.
fn assert_mended(name: &str, original: &[u8], damaged: &[u8], keeps_times: bool) {
    let output = repaired(name, damaged);
    let (old, new) = (shown(original), shown(&output));
    assert_eq!(old.len(), new.len(), "{name}");
    let pairs = || old.iter().zip(&new);
    assert!(pairs().all(|(old, new)| old.1 == new.1), "{name}: other pictures");
    if keeps_times {
        let (old_start, new_start) = (old[0].0, new[0].0);
        let late = pairs().map(|(old, new)| (new.0 - new_start) - (old.0 - old_start));
        for late in late {
            assert!(late.abs() < TICK, "{name}: {late}");
        }
    }
}

fn sound_settings(data: &[u8]) -> Vec<u8> {
    let demuxer = containers::open(data, Limits::default(), &Cancel::default()).unwrap();
    demuxer.info().tracks[1].codec_config.clone()
}

fn sound(data: &[u8]) -> Vec<(Option<i64>, Vec<u8>)> {
    let mut demuxer = containers::open(data, Limits::default(), &Cancel::default()).unwrap();
    let is_sound = |track: &&Track| matches!(track.kind, TrackKind::Audio { .. });
    let track = demuxer.info().tracks.iter().find(is_sound).unwrap().id;
    let packets = std::iter::from_fn(|| demuxer.next_packet().unwrap());
    packets
        .filter(|packet| packet.track == track)
        .map(|packet| (packet.pts, packet.data.to_vec()))
        .collect()
}

#[test]
fn sound_is_found_between_the_pictures() {
    let original = corpus_file("mp4/audio_faststart.mp4");
    for table in [*b"stsc", *b"stco"] {
        for filling in [0xA5, 0] {
            let mut data = original.clone();
            let entries = entries(&data, table, 1);
            data[entries.start + entries.len() / 8 * 4..entries.end].fill(filling);
            let name = format!("{} with {filling}", String::from_utf8_lossy(&table));
            let result = repaired(&name, &data);
            assert!(sound(&original) == sound(&result), "{name}");
        }
    }
}

/// Overwrites five sizes of the sound.
fn without_sizes(original: &[u8], filling: u8) -> Vec<u8> {
    let mut data = original.to_vec();
    let sizes = entries(&data, *b"stsz", 1);
    // the common size of all samples stands in front of the entries
    let first = sizes.start + 4 + 10 * 4;
    data[first..first + LOST_SIZES * 4].fill(filling);
    data
}

const LOST_SIZES: usize = 5;

#[cfg(feature = "sound")]
#[test]
fn frames_of_sound_tell_their_sizes() {
    let original = corpus_file("mp4/audio_faststart.mp4");
    for filling in [0, 0xA5] {
        let result = repaired(&format!("sizes with {filling}"), &without_sizes(&original, filling));
        assert!(sound(&original) == sound(&result), "{filling}");
    }
}

#[test]
fn sound_without_sizes_is_lost_and_told() {
    let original = corpus_file("mp4/audio_faststart.mp4");
    /// The kind of AAC in the upper five bits, one whose frames `check` cannot read.
    const SCALABLE_RATE: u8 = 3 << 3;
    let mut data = without_sizes(&original, 0);
    let settings = sound_settings(&data);
    let place = data.windows(settings.len()).position(|bytes| bytes == settings);
    data[place.unwrap()] = SCALABLE_RATE | settings[0] & 0b111;
    let result = repaired("sizes", &data);
    let (old, new) = (sound(&original), sound(&result));
    assert_eq!(new.len(), old.len() - LOST_SIZES);
    assert!(new.iter().all(|(_, data)| !data.is_empty()));
    assert_eq!(new.last().unwrap().0, old.last().unwrap().0);
}

#[test]
fn damaged_times_and_key_pictures_cost_nothing() {
    for name in ["mp4/audio_faststart.mp4", "h264/avc3_in_band.mp4", "hevc/open_gop.mp4"] {
        let original = corpus_file(name);
        for (table, keeps_times) in [(*b"stts", true), (*b"ctts", true), (*b"stss", true)] {
            for filling in [0xA5, 0] {
                let mut data = original.clone();
                let entries = entries(&data, table, 0);
                data[entries].fill(filling);
                let name = format!("{name}, {} with {filling}", String::from_utf8_lossy(&table));
                assert_mended(&name, &original, &data, keeps_times);
            }
        }
    }
}
