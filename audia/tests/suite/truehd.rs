//! Damaged files of Dolby TrueHD and MLP. Nothing of the sound is needed behind a unit that begins anew.

use std::io::Cursor;

use audia::{
    check::{CheckOptions, Verdict, check},
    containers::ContainerFormat,
    media::Codec,
    repair::{ChangeKind, Outcome, RepairOptions, repair},
};

use crate::{
    mpeg_damage::{decoded, frames},
    samples::{Sample, samples},
};

fn verdict(file: &[u8]) -> Verdict {
    check(file, &CheckOptions::default()).unwrap().verdict
}

fn bare() -> impl Iterator<Item = Sample> {
    samples("truehd")
        .into_iter()
        .filter(|sample| sample.name.ends_with(".thd") || sample.name.ends_with(".mlp"))
}

fn in_matroska() -> impl Iterator<Item = Sample> {
    samples("truehd")
        .into_iter()
        .filter(|sample| sample.name.ends_with(".mka"))
}

fn repaired(file: &[u8], name: &str) -> Vec<u8> {
    let mut new = Cursor::new(Vec::new());
    let report = repair(file, &mut new, &RepairOptions::default()).unwrap();
    assert_eq!(report.outcome, Outcome::Repaired, "{name}");
    let silenced = report
        .changes
        .listed()
        .iter()
        .any(|change| change.kind == ChangeKind::Silenced);
    assert!(silenced, "{name}: {:?}", report.changes);
    new.into_inner()
}

#[test]
fn units_behind_damage_are_silent_until_one_begins_anew() {
    for Sample { name, data: whole, .. } in bare() {
        let places = frames(&whole);
        assert!(places.len() > 2, "{name}");
        let (sound, _) = decoded(&whole);
        let (before, _) = decoded(&whole[..places[1].start]);
        let (up_to, _) = decoded(&whole[..places[1].end]);
        for bit in [0, 3] {
            let mut file = whole.clone();
            file[places[1].start + places[1].len() / 2] ^= 1 << bit;
            assert_eq!(verdict(&file), Verdict::Damaged, "{name}");
            let (heard, problems) = decoded(&file);
            assert_eq!(heard.len(), sound.len(), "{name}");
            assert!(!problems.is_empty(), "{name}");
            assert_eq!(heard[up_to.len()..], sound[up_to.len()..], "{name}");

            let (found, problems) = decoded(&repaired(&file, &name));
            assert!(problems.is_empty(), "{name}: {problems:?}");
            assert_eq!(found.len(), sound.len(), "{name}");
            assert_eq!(found[..before.len()], sound[..before.len()], "{name}");
            assert_eq!(found, heard, "{name}");
        }
    }
}

#[test]
fn units_behind_a_loss_are_silent_in_matroska_until_one_begins_anew() {
    for Sample { name, data: whole, .. } in in_matroska() {
        let (sound, _) = decoded(&whole);
        let mut file = whole.clone();
        // More than what the checksum of a cluster can correct.
        let places = frames(&whole);
        let place = places[places.len() / 3].clone();
        file[place.start + place.len() / 2..][..8].fill(0x55);
        let (heard, problems) = decoded(&file);
        assert_eq!(heard.len(), sound.len(), "{name}");
        assert!(!problems.is_empty(), "{name}");
        let (found, problems) = decoded(&repaired(&file, &name));
        assert!(problems.is_empty(), "{name}: {problems:?}");
        assert_eq!(found, heard, "{name}");
        assert_eq!(found[sound.len() * 3 / 4..], sound[sound.len() * 3 / 4..], "{name}");
        assert_eq!(found[..sound.len() / 6], sound[..sound.len() / 6], "{name}");
    }
}

/// Units are shorter than what the times of Matroska are rounded to.
#[test]
fn as_many_units_come_back_in_matroska_as_are_gone() {
    const MOST_LOST: usize = 10;
    for Sample { name, data: whole, .. } in in_matroska() {
        let (sound, _) = decoded(&whole);
        let places = frames(&whole);
        let unit = sound.len() / places.len();
        let first = places.len() / 3;
        for lost in 2..MOST_LOST {
            let mut file = whole.clone();
            file[places[first].start - 1..places[first + lost].start].fill(0x55);
            let new = repaired(&file, &name);
            let (found, problems) = decoded(&new);
            assert!(problems.is_empty(), "{name}, {lost}: {problems:?}");
            assert!(found.len().abs_diff(sound.len()) <= unit, "{name}, {lost}");
            assert_eq!(frames(&new).len(), found.len() / unit, "{name}, {lost}");
            let behind = sound.len() / 16;
            assert_eq!(
                found[found.len() - behind..],
                sound[sound.len() - behind..],
                "{name}, {lost}"
            );
            assert_eq!(found[..sound.len() / 6], sound[..sound.len() / 6], "{name}, {lost}");
        }
    }
}

#[test]
fn a_file_may_begin_inside_of_a_unit() {
    for Sample { name, data, .. } in bare() {
        let first = frames(&data)[0].clone();
        for rest in [&data[first.end - 7..], &data[first.start + 1..]] {
            assert_eq!(ContainerFormat::detect(rest), Some(ContainerFormat::TrueHd), "{name}");
            assert_eq!(verdict(rest), Verdict::Intact, "{name}");
        }
    }
}

#[test]
fn both_codecs_are_told_apart() {
    for Sample { name, data, .. } in samples("truehd") {
        let expected = if name.ends_with(".mlp") || name == "stereo.mka" {
            Codec::Mlp
        } else {
            Codec::TrueHd
        };
        let report = check(data.as_slice(), &CheckOptions::default()).unwrap();
        assert_eq!(report.tracks[0].codec, expected, "{name}");
    }
}

#[test]
fn matroska_without_its_start_is_no_bare_file() {
    let sample = samples("truehd")
        .into_iter()
        .find(|sample| sample.name == "stereo.mka")
        .unwrap();
    let rest = &sample.data[sample.data.len() / 3..];
    let report = check(rest, &CheckOptions::default()).unwrap();
    assert_eq!((report.verdict, report.format), (Verdict::Damaged, None));
    let mut new = Cursor::new(Vec::new());
    repair(rest, &mut new, &RepairOptions::default()).unwrap();
    let (sound, problems) = decoded(&new.into_inner());
    assert!(problems.is_empty(), "{problems:?}");
    let (whole, _) = decoded(&sample.data);
    let behind = whole.len() / 8;
    assert_eq!(sound[sound.len() - behind..], whole[whole.len() - behind..]);
}
