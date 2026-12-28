//! Damaged files of AC-3 and E-AC-3, alone and in containers.

use std::io::Cursor;

use aldio::{
    ReaderOptions,
    check::{CheckOptions, Verdict, check},
    decode,
    repair::{ChangeKind, Outcome, Repair, RepairOptions, repair},
};

use crate::{
    mpeg_damage::{decoded, frames},
    samples::{AC3_SWAPPED, samples},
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
fn swapped_bytes_are_put_in_order() {
    let normal = samples("ac3")
        .into_iter()
        .find(|sample| sample.name == "stereo.ac3")
        .unwrap()
        .data;
    let swapped = samples(AC3_SWAPPED).pop().unwrap().data;
    assert!(normal != swapped && normal.len() == swapped.len());
    assert_eq!(decoded(&normal), decoded(&swapped));
    // Tags do not consist of words.
    let tag = [&b"TAG"[..], b"a title", &[0; 118]].concat();
    let tagged = [&swapped[..], &tag].concat();
    assert_eq!(
        check(&*tagged, &CheckOptions::default()).unwrap().verdict,
        Verdict::Intact
    );
    let mut damaged = tagged;
    damaged[2000..2020].fill(0x55);
    let (new, _) = repaired(&damaged, "swapped");
    assert!(new.starts_with(&normal[..4]) && new.ends_with(&tag));
}

#[test]
fn a_wrong_first_header_costs_one_frame() {
    for (name, whole) in files(true) {
        let places = frames(&whole);
        let (sound, _) = decoded(&whole);
        let mut file = whole;
        file[0] = 0;
        let (new, _) = repaired(&file, &name);
        assert_same_but(0, &sound, &decoded(&new).0, places.len(), &name);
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

/// The first of two checksums saves a third of a frame whose end is damaged.
#[test]
fn the_good_start_of_a_frame_is_kept() {
    let in_avi = samples("avi_lossy")
        .into_iter()
        .filter(|sample| sample.name == "ac3.avi");
    let in_avi = in_avi.map(|sample| (sample.name, sample.data));
    let bare = files(true).filter(|(name, _)| !name.contains("eac3"));
    for (name, whole) in bare.chain(in_avi) {
        let places = frames(&whole);
        let (sound, _) = decoded(&whole);
        let lost = places.len() / 2;
        let mut file = whole.clone();
        let frame = places[lost].clone();
        file[frame.start + frame.len() * 3 / 4] ^= 0x10;
        let (new, report) = repaired(&file, &name);
        assert_eq!(new.len(), whole.len(), "{name}");
        assert_eq!(report.changes.listed()[0].kind, ChangeKind::Silenced);
        let (found, problems) = decoded(&new);
        assert!(problems.is_empty(), "{name}: {problems:?}");
        assert_same_but(lost, &sound, &found, places.len(), &name);
        let values = sound.len() / places.len();
        let energy = |part: &[f32]| part.iter().map(|sample| sample * sample).sum::<f32>();
        let start = lost * values..lost * values + values / BLOCKS * 2;
        // Noise in place of lines without bits is another one, because the checksum is its seed.
        let difference: Vec<_> = sound[start.clone()]
            .iter()
            .zip(&found[start.clone()])
            .map(|(old, new)| old - new)
            .collect();
        assert!(energy(&difference) <= 0.1 * energy(&sound[start.clone()]), "{name}");

        // The damaged file plays the same part, and silence behind it.
        let (played, problems) = decoded(&file);
        assert_eq!(problems.len(), 1, "{name}: {problems:?}");
        assert_same_but(lost, &sound, &played, places.len(), &name);
        let difference: Vec<_> = sound[start.clone()]
            .iter()
            .zip(&played[start.clone()])
            .map(|(old, new)| old - new)
            .collect();
        assert!(energy(&difference) <= 0.1 * energy(&sound[start.clone()]), "{name}");
        let silence = start.end + values / BLOCKS..(lost + 1) * values;
        assert!(played[silence].iter().all(|&sample| sample == 0.0), "{name}");
    }
}

#[test]
fn gains_for_a_smaller_range_can_be_left_out() {
    let options = ReaderOptions {
        full_range: true,
        ..ReaderOptions::default()
    };
    for (name, file) in files(true).chain(files(false)) {
        let (usual, _) = decoded(&file);
        let full = decode::<f32>(file.as_slice(), &options).unwrap();
        assert_eq!(full.problems.count(), 0, "{name}");
        assert_eq!(full.samples.len(), usual.len(), "{name}");
    }
}
