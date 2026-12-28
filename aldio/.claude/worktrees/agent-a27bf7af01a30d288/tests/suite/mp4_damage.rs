//! Damaged and cut files of MP4.

use std::io::Cursor;

use aldio::{
    ProblemKind,
    check::{CheckOptions, Verdict, check},
    repair::{ChangeKind, Outcome, RepairOptions, repair},
};

use crate::{
    mpeg_damage::{decoded, frames},
    samples::samples,
};

fn file(directory: &str, name: &str) -> Vec<u8> {
    let found = samples(directory).into_iter().find(|sample| sample.name == name);
    found.unwrap_or_else(|| panic!("no sample {name}")).data
}

#[test]
fn damaged_packets_become_silent_in_their_place() {
    for (directory, name) in [
        ("mp4", "aac_stereo.m4a"),
        ("mp4", "aac_mono_8000.m4a"),
        ("mp4", "he_v2.m4a"),
        ("m4a", "alac_s16_stereo.m4a"),
        ("m4a", "alac_s24_surround.m4a"),
    ] {
        let whole = file(directory, name);
        let packets = frames(&whole);
        let (sound, _) = decoded(&whole);
        // The last one of ALAC is shorter than the others.
        for index in [0, packets.len() / 2, packets.len() - 1] {
            let mut file = whole.clone();
            file[packets[index].clone()].fill(0xff);
            assert_eq!(
                check(file.as_slice(), &CheckOptions::default()).unwrap().verdict,
                Verdict::Damaged
            );
            let mut new = Cursor::new(Vec::new());
            let report = repair(file.as_slice(), &mut new, &RepairOptions::default()).unwrap();
            assert_eq!(report.outcome, Outcome::Repaired, "{name} {index}: {report:?}");
            let changes = report.changes.listed();
            assert_eq!((changes.len(), changes[0].kind), (1, ChangeKind::Silenced));
            assert_eq!(new.get_ref().len(), whole.len());
            let (found, problems) = decoded(new.get_ref());
            assert!(problems.is_empty());
            assert_eq!(found.len(), sound.len(), "{name}");
            if directory == "m4a" {
                assert_eq!(found, decoded(&file).0, "{name} {index}");
            }
        }
    }
}

#[test]
fn a_cut_file_plays_to_its_end() {
    // Its description stands in front of the sound.
    let whole = file("mp4", "aac_mono_8000.m4a");
    let packets = frames(&whole);
    let (sound, _) = decoded(&whole);
    let cut = &whole[..packets[3].end - 1];
    let (found, problems) = decoded(cut);
    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0].kind, ProblemKind::MissingData);
    assert!(!found.is_empty() && found[..] == sound[..found.len()]);
}

#[test]
fn a_file_without_its_description_is_damaged() {
    let whole = file("mp4", "aac_stereo.m4a");
    let end = frames(&whole).last().unwrap().end;
    let report = check(&whole[..end], &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Damaged);
}
