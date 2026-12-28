//! Frames of AAC with headers of ADTS: other forms of them, damage and repair.

use std::io::Cursor;

use audia::{
    check::{CheckOptions, Verdict, check},
    repair::{ChangeKind, DamagedSound, Outcome, RepairOptions, repair},
};

use crate::{
    mpeg_damage::{decoded, frames},
    samples::samples,
};

const HEADER_BYTES: usize = 7;
/// Values of one frame of stereo.
const FRAME_VALUES: usize = 1024 * 2;

fn file(name: &str) -> Vec<u8> {
    let found = samples("aac").into_iter().find(|sample| sample.name == name);
    found.unwrap_or_else(|| panic!("no sample {name}")).data
}

/// A frame made of the blocks of two frames, with or without checksums, which nobody compares.
fn joined(first: &[u8], second: &[u8], has_checksum: bool) -> Vec<u8> {
    let checksum: &[u8] = if has_checksum { &[0; 2] } else { &[] };
    let mut frame = first[..HEADER_BYTES].to_vec();
    // The table of blocks and the checksum of the header.
    frame.extend([checksum, checksum].concat());
    for block in [first, second] {
        frame.extend(&block[HEADER_BYTES..]);
        frame.extend(checksum);
    }
    let len = frame.len();
    if has_checksum {
        frame[1] &= !1;
    }
    frame[3] = frame[3] & !3 | (len >> 11) as u8;
    frame[4] = (len >> 3) as u8;
    frame[5] = frame[5] & 0x1f | (len << 5) as u8;
    frame[6] = frame[6] & !3 | 1;
    frame
}

#[test]
fn a_frame_may_have_several_blocks() {
    let file = file("64k_stereo.aac");
    let frames = frames(&file);
    let (sound, _) = decoded(&file);
    for has_checksum in [false, true] {
        let joined: Vec<u8> = frames
            .as_chunks()
            .0
            .iter()
            .flat_map(|[first, second]| joined(&file[first.clone()], &file[second.clone()], has_checksum))
            .collect();
        let (found, problems) = decoded(&joined);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(found, sound[..found.len()]);
        assert_eq!(found.len(), frames.len() / 2 * 2 * FRAME_VALUES);
    }
}

#[test]
fn damaged_frames_are_replaced() {
    for name in [
        "64k_stereo.aac",
        "200k_surround.aac",
        "program.aac",
        "he_mono.aac",
        "he_v2.aac",
    ] {
        let mut file = file(name);
        let frames = frames(&file);
        let (sound, _) = decoded(&file);
        // Half of a frame is gone, and with it the start of the next one.
        let frame = frames[3].clone();
        file.drain(frame.start + frame.len() / 2..frame.end);
        assert_eq!(
            check(file.as_slice(), &CheckOptions::default()).unwrap().verdict,
            Verdict::Damaged
        );
        let mut new = Cursor::new(Vec::new());
        let report = repair(file.as_slice(), &mut new, &RepairOptions::default()).unwrap();
        assert_eq!(report.outcome, Outcome::Repaired, "{name}: {report:?}");
        assert_eq!(report.changes.listed()[0].kind, ChangeKind::Silenced);
        let (found, problems) = decoded(new.get_ref());
        assert!(problems.is_empty());
        assert_eq!(found.len(), sound.len(), "{name}");
        let values = sound.len() / frames.len();
        assert_eq!(found[..3 * values], sound[..3 * values]);
        if !name.starts_with("he_") {
            // The frame behind the lost one overlaps with it. High frequencies refer to all frames before.
            assert_eq!(found[5 * values..], sound[5 * values..]);
        }
    }
}

#[test]
fn damage_in_the_first_headers_moves_nothing() {
    for name in ["64k_stereo.aac", "200k_surround.aac", "program.aac"] {
        let whole = file(name);
        let (sound, _) = decoded(&whole);
        let places = frames(&whole);
        let values = sound.len() / places.len();
        for lost in 0..3 {
            for byte in 0..2 {
                let mut file = whole.clone();
                file[places[lost].start + byte] = 0;
                let report = check(file.as_slice(), &CheckOptions::default()).unwrap();
                assert_eq!(report.verdict, Verdict::Damaged, "{name} {lost} {byte}");
                let (found, _) = decoded(&file);
                assert_eq!(found.len(), sound.len(), "{name} {lost} {byte}");
                let (start, restored) = (lost * values, (lost + 2) * values);
                assert!(found[..start] == sound[..start], "{name} {lost} {byte}");
                assert!(found[restored..] == sound[restored..], "{name} {lost} {byte}");
            }
        }
    }
}

#[test]
fn a_damaged_start_does_not_hide_high_frequencies() {
    const LOST_FRAMES: usize = 9;
    for name in ["he_mono.aac", "he_v2.aac"] {
        let mut file = file(name);
        let all = frames(&file).len();
        let len = decoded(&file).0.len();
        let lost = frames(&file)[..LOST_FRAMES].to_vec();
        for frame in lost {
            file[frame.start + HEADER_BYTES..frame.end].fill(0xff);
        }
        let mut new = Cursor::new(Vec::new());
        let report = repair(file.as_slice(), &mut new, &RepairOptions::default()).unwrap();
        assert_eq!(report.outcome, Outcome::Repaired, "{name}: {report:?}");
        assert_eq!(report.changes.listed()[0].kind, ChangeKind::Removed);
        assert_eq!(decoded(&file).0.len(), len, "{name}");
        // Players take the sample rate from the first frame, which therefore must not be a silent one.
        assert_eq!(
            decoded(new.get_ref()).0.len(),
            len / all * (all - LOST_FRAMES),
            "{name}"
        );
    }
}

#[test]
fn high_frequencies_stay_right_when_frames_are_removed() {
    let options = RepairOptions {
        damaged_sound: DamagedSound::Remove,
        ..RepairOptions::default()
    };
    for name in ["he_mono.aac", "he_stereo.aac", "he_v2.aac"] {
        let whole = file(name);
        let frames = frames(&whole);
        for lost in 1..frames.len() - 1 {
            let mut file = whole.clone();
            file[frames[lost].clone()][HEADER_BYTES..].fill(0xff);
            let report = repair(file.as_slice(), &mut Cursor::new(Vec::new()), &options).unwrap();
            assert_eq!(report.outcome, Outcome::Repaired, "{name} {lost}: {report:?}");
        }
    }
}

#[test]
fn high_frequencies_of_a_damaged_frame_are_not_believed() {
    /// The kind of an element that fills space, the kind of the extension in it and an end.
    const FILL_WITH_REPLICATION: [u8; 2] = [0b1101_1111, 0b0110_1000];
    let mut file = file("64k_stereo.aac");
    let len = decoded(&file).0.len();
    let frame = frames(&file)[2].clone();
    let body = &mut file[frame][HEADER_BYTES..];
    body.fill(0);
    body[..2].copy_from_slice(&FILL_WITH_REPLICATION);
    assert_eq!(decoded(&file).0.len(), len);
}

/// Broadcasters call plain frames so, although they use nothing that the type Main has more.
#[test]
fn frames_of_the_type_main_are_read() {
    let mut file = file("64k_stereo.aac");
    let (sound, _) = decoded(&file);
    for frame in frames(&file) {
        file[frame.start + 2] &= 0x3f;
    }
    let (found, problems) = decoded(&file);
    assert!(problems.is_empty(), "{problems:?}");
    assert_eq!(found, sound);
}
