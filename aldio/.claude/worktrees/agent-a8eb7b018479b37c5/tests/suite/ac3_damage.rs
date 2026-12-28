//! Damaged files of AC-3 and E-AC-3, alone and in containers.

use std::io::Cursor;

use aldio::{
    check::{CheckOptions, Verdict, check},
    repair::{ChangeKind, Outcome, Repair, RepairOptions, repair},
};

use crate::{
    mpeg_damage::{decoded, frames},
    samples::samples,
};

const BLOCKS: usize = 6;

/// All samples, or only those that are nothing but frames.
fn files(is_bare: bool) -> impl Iterator<Item = (String, Vec<u8>)> {
    let all = samples("ac3").into_iter().map(|sample| (sample.name, sample.data));
    all.filter(move |(name, _)| name.ends_with("ac3") == is_bare)
}

fn repaired(file: &[u8], name: &str) -> (Vec<u8>, Repair) {
    let before = check(file, &CheckOptions::default()).unwrap();
    assert_eq!(before.verdict, Verdict::Damaged, "{name}");
    let mut new = Cursor::new(Vec::new());
    let report = repair(file, &mut new, &RepairOptions::default()).unwrap();
    assert_eq!(report.outcome, Outcome::Repaired, "{name}: {report:?}");
    (new.into_inner(), report)
}

/// All sound but that of the lost frame and of the block behind it has to be as before.
fn assert_same_but(lost: usize, sound: &[f32], found: &[f32], frames: usize, name: &str) {
    assert_eq!(found.len(), sound.len(), "{name}");
    let values = sound.len() / frames;
    let behind = ((lost + 1) * values + values / BLOCKS).min(sound.len());
    assert_eq!(found[..lost * values], sound[..lost * values], "{name}");
    assert_eq!(found[behind..], sound[behind..], "{name}");
}

#[test]
fn missing_bytes_become_a_silent_frame() {
    for (name, whole) in files(true) {
        let places = frames(&whole);
        let (sound, _) = decoded(&whole);
        for lost in [0, places.len() / 2, places.len() - 1] {
            let mut file = whole.clone();
            let frame = places[lost].clone();
            file.drain(frame.start + frame.len() / 2..frame.end);
            let (new, report) = repaired(&file, &name);
            assert_eq!(report.changes.listed()[0].kind, ChangeKind::Silenced);
            let (found, problems) = decoded(&new);
            assert!(problems.is_empty(), "{name}: {problems:?}");
            assert_same_but(lost, &sound, &found, places.len(), &name);
        }
    }
}

#[test]
fn every_wrong_bit_is_found() {
    const STEP: usize = 97;
    for (name, whole) in files(true) {
        let frame = frames(&whole)[2].clone();
        for bit in (frame.start * 8..frame.end * 8).step_by(STEP) {
            let mut file = whole.clone();
            file[bit / 8] ^= 1 << (bit % 8);
            let report = check(file.as_slice(), &CheckOptions::default()).unwrap();
            assert_eq!(report.verdict, Verdict::Damaged, "{name}: bit {bit}");
        }
    }
}

#[test]
fn damaged_packets_in_containers_become_silent() {
    for (name, whole) in files(false) {
        let places = frames(&whole);
        let (sound, _) = decoded(&whole);
        for place in [0, places.len() / 2, places.len() - 1] {
            let mut file = whole.clone();
            file[places[place].clone()].fill(0xff);
            let (new, report) = repaired(&file, &name);
            assert!(
                report
                    .changes
                    .listed()
                    .iter()
                    .any(|change| change.kind == ChangeKind::Silenced)
            );
            let (found, problems) = decoded(&new);
            assert!(problems.is_empty(), "{name}: {problems:?}");
            assert_eq!(found.len(), sound.len(), "{name} {place}");
        }
    }
}

#[test]
fn a_file_without_its_tables_is_described_by_its_frames() {
    for (name, whole) in files(false).filter(|(name, _)| name.ends_with(".m4a")) {
        let places = frames(&whole);
        let (sound, _) = decoded(&whole);
        let cut = &whole[..places[places.len() - 2].end];
        let (new, _) = repaired(cut, &name);
        let (found, problems) = decoded(&new);
        assert!(problems.is_empty(), "{name}: {problems:?}");
        assert!(found.len() > sound.len() / places.len() * (places.len() - 2));
        assert_eq!(found[..], sound[..found.len()], "{name}");
    }
}
