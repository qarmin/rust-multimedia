//! Monkey's Audio with damage: wrong sound is found, and a repair leaves all good frames as they are.

use std::io::Cursor;

use aldio::{
    AudioReader, Control, ReaderOptions,
    check::{CheckOptions, Depth, Verdict, check},
    containers, decode,
    repair::{ChangeKind, DamagedSound, Outcome, RepairOptions, repair},
};
use md5::{Digest, Md5};

use crate::samples::samples;

/// All versions and numbers of channels.
const NAMES: [&str; 10] = [
    "stereo.ape",
    "mono_u8.ape",
    "s24_insane.ape",
    "3_98.ape",
    "3_97.ape",
    "3_95_mono.ape",
    "3_94.ape",
    "3_93_mono.ape",
    "vendor_6_channels_s24.ape",
    "vendor_s32_insane.ape",
];
const SPLIT: [&str; 4] = ["stereo.ape", "mono_u8.ape", "s24_insane.ape", "3_98.ape"];

fn data_of(name: &str) -> Vec<u8> {
    let found = samples("ape").into_iter().find(|sample| sample.name == name);
    found.unwrap_or_else(|| panic!("no sample {name}")).data
}

fn verdict(file: &[u8]) -> Verdict {
    check(file, &CheckOptions::default()).unwrap().verdict
}

fn sound(data: &[u8]) -> Vec<i32> {
    decode::<i32>(data, &ReaderOptions::default()).unwrap().samples
}

fn channels(data: &[u8]) -> usize {
    let reader = AudioReader::new(data, &ReaderOptions::default()).unwrap();
    reader.track().channels.count().into()
}

/// Places, lengths in bytes and samples of all frames.
fn frames(data: &[u8]) -> Vec<(usize, usize, usize)> {
    let mut demuxer = containers::open(data, &Control::default()).unwrap();
    let mut frames = Vec::new();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        let samples = packet.duration.unwrap() as usize;
        frames.push((packet.offset as usize, packet.data.len(), samples));
    }
    frames
}

fn repaired(data: &[u8], damaged_sound: DamagedSound) -> (Vec<u8>, Vec<ChangeKind>) {
    let mut out = Cursor::new(Vec::new());
    let options = RepairOptions {
        damaged_sound,
        ..RepairOptions::default()
    };
    let report = repair(data, &mut out, &options).unwrap();
    assert!(report.outcome.is_written(), "{report:?}");
    if damaged_sound != DamagedSound::Keep {
        assert_eq!(report.outcome, Outcome::Repaired, "{report:?}");
    }
    let kinds = report.changes.listed().iter().map(|change| change.kind).collect();
    (out.into_inner(), kinds)
}

#[test]
fn every_wrong_byte_inside_a_frame_is_found() {
    // The first byte of the numbers and the ones behind the last number mean nothing, and words are turned around.
    const START: usize = 12;
    const UNUSED: usize = 16;
    for name in NAMES {
        let data = data_of(name);
        let &(offset, len, _) = frames(&data).last().unwrap();
        for position in (offset + START..offset + len - UNUSED).step_by(len / 60 + 1) {
            let mut damaged = data.clone();
            damaged[position] ^= 0x10;
            assert_eq!(verdict(&damaged), Verdict::Damaged, "{name}: byte {position}");
        }
    }
}

#[test]
fn cut_files_are_damaged() {
    for name in NAMES {
        let data = data_of(name);
        for end in [data.len() - 16, data.len() / 2] {
            assert_eq!(verdict(&data[..end]), Verdict::Damaged, "{name} up to {end}");
        }
    }
}

#[test]
fn a_damaged_frame_becomes_silent_and_the_others_stay() {
    for name in SPLIT {
        let data = data_of(name);
        let (channels, expected, frames) = (channels(&data), sound(&data), frames(&data));
        for (index, &(offset, len, samples)) in frames.iter().enumerate() {
            let mut damaged = data.clone();
            damaged[offset + len / 2] ^= 0x55;
            let start = channels * frames[..index].iter().map(|frame| frame.2).sum::<usize>();
            let end = start + channels * samples;

            let (new, changes) = repaired(&damaged, DamagedSound::Silence);
            assert_eq!(changes, [ChangeKind::Silenced], "{name}: {index}");
            let mut silent = expected.clone();
            silent[start..end].fill(0);
            assert_eq!(verdict(&new), Verdict::Intact, "{name}: {index}");
            assert!(sound(&new) == silent, "{name}: {index}");

            let (new, changes) = repaired(&damaged, DamagedSound::Remove);
            assert_eq!(changes, [ChangeKind::Removed], "{name}: {index} removed");
            assert_eq!(verdict(&new), Verdict::Intact, "{name}: {index} removed");
            assert!(
                sound(&new) == [&expected[..start], &expected[end..]].concat(),
                "{name}: {index} removed"
            );
        }
    }
}

#[test]
fn a_wrong_offset_costs_only_its_own_frame() {
    const TABLE_AT: usize = 52 + 24;
    const WRONG: usize = 2;
    let mut data = data_of("stereo.ape");
    let (channels, mut expected, frames) = (channels(&data), sound(&data), frames(&data));
    // It now leads behind the starts of the next two frames.
    data[TABLE_AT + 4 * WRONG + 1] ^= 0x20;
    assert_eq!(verdict(&data), Verdict::Damaged);
    let (new, changes) = repaired(&data, DamagedSound::Silence);
    assert_eq!(changes, [ChangeKind::Silenced]);
    let start = channels * frames[..WRONG].iter().map(|frame| frame.2).sum::<usize>();
    expected[start..start + channels * frames[WRONG].2].fill(0);
    assert_eq!(verdict(&new), Verdict::Intact);
    assert!(sound(&new) == expected, "the sound differs");
}

#[test]
fn a_cut_file_keeps_its_whole_frames() {
    for name in SPLIT {
        let data = data_of(name);
        let frames = frames(&data);
        let last = frames.len() - 1;
        let (new, _) = repaired(&data[..frames[last].0 + 8], DamagedSound::Remove);
        assert_eq!(verdict(&new), Verdict::Intact, "{name}");
        let kept = channels(&data) * frames[..last].iter().map(|frame| frame.2).sum::<usize>();
        assert!(sound(&new) == sound(&data)[..kept], "{name}");
    }
}

#[test]
fn a_new_file_has_the_md5_of_its_parts() {
    const DESCRIPTOR: usize = 52;
    const HEADER: usize = 24;
    const MD5_AT: usize = 36;
    let mut data = data_of("stereo.ape");
    let (offset, len, _) = frames(&data)[2];
    data[offset + len / 2] ^= 0x55;
    let (new, _) = repaired(&data, DamagedSound::Silence);
    let size_at = |at: usize| u32::from_le_bytes(new[at..][..4].try_into().unwrap()) as usize;
    let sound_at = DESCRIPTOR + HEADER + size_at(16) + size_at(20);
    let mut digest = Md5::new();
    digest.update(&new[sound_at - size_at(20)..]);
    digest.update(&new[DESCRIPTOR..sound_at - size_at(20)]);
    assert_eq!(digest.finalize().as_slice(), &new[MD5_AT..][..16]);
}

#[test]
fn a_length_that_only_a_wrong_header_tells_makes_no_silence() {
    const FRAME_SAMPLES_AT: usize = 52 + 4;
    let mut data = data_of("stereo.ape");
    let whole = sound(&data);
    data[FRAME_SAMPLES_AT + 2] ^= 0x8c;
    let (new, changes) = repaired(&data, DamagedSound::Silence);
    assert_eq!(changes, [ChangeKind::Removed]);
    assert!(whole.ends_with(&sound(&new)));
}

#[test]
fn a_wrong_md5_of_the_file_is_found_without_decoding() {
    const ORIGINAL_HEADER_IN_FILE: usize = 52 + 24 + 4;
    let options = CheckOptions {
        depth: Depth::Structure,
        ..CheckOptions::default()
    };
    let mut data = data_of("vendor_6_channels_s24.ape");
    let verdict = |data: &[u8]| check(data, &options).unwrap().verdict;
    assert_eq!(verdict(&data), Verdict::Intact);
    data[ORIGINAL_HEADER_IN_FILE + 8] ^= 1;
    assert_eq!(verdict(&data), Verdict::Damaged);
}

/// Programs that take the sound from a pipe do not know how much of the original follows it.
#[test]
fn an_original_without_a_known_length_is_no_damage() {
    const BYTES_BEHIND_THE_SOUND: std::ops::Range<usize> = 20..24;
    let sample = samples("ape")
        .into_iter()
        .find(|sample| sample.name == "3_97.ape")
        .unwrap();
    let sound = decode::<i32>(sample.data.as_slice(), &ReaderOptions::default()).unwrap();
    let mut file = sample.data;
    file[BYTES_BEHIND_THE_SOUND].fill(0xff);
    let report = check(file.as_slice(), &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Intact, "{report:?}");
    let found = decode::<i32>(file.as_slice(), &ReaderOptions::default()).unwrap();
    assert_eq!(found.samples, sound.samples);
}
