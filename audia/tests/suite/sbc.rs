//! Damaged files of SBC, and bytes around its frames.

use std::io::Cursor;

use audia::{
    check::{CheckOptions, Verdict, check},
    containers::ContainerFormat,
    repair::{ChangeKind, Outcome, RepairOptions, repair},
};

use crate::{
    mpeg_damage::{decoded, frames},
    samples::{Sample, samples},
};

/// The filter needs the ten blocks before.
const MEMORY_BLOCKS: usize = 10;
const MOST_BANDS: usize = 8;

fn verdict(file: &[u8]) -> Verdict {
    check(file, &CheckOptions::default()).unwrap().verdict
}

fn repaired(file: &[u8], name: &str) -> (Vec<u8>, Vec<ChangeKind>) {
    assert_eq!(verdict(file), Verdict::Damaged, "{name}");
    let mut new = Cursor::new(Vec::new());
    let report = repair(file, &mut new, &RepairOptions::default()).unwrap();
    assert_eq!(report.outcome, Outcome::Repaired, "{name}");
    let kinds = report.changes.listed().iter().map(|change| change.kind).collect();
    (new.into_inner(), kinds)
}

#[test]
fn damaged_frames_become_silent_and_the_others_stay() {
    for Sample { name, data: whole, .. } in samples("sbc") {
        let places = frames(&whole);
        let (sound, _) = decoded(&whole);
        let values = sound.len() / places.len();
        let channels = if name.starts_with("mono") { 1 } else { 2 };
        for lost in [0, places.len() / 2, places.len() - 1] {
            let place = places[lost].clone();
            let mut missing = whole.clone();
            missing.drain(place.start + place.len() / 2..place.end);
            let mut wrong = whole.clone();
            wrong[place.start + 5] ^= 0x10;
            // Behind the last whole header nothing tells a frame from other bytes.
            let is_last = lost == places.len() - 1;
            for file in [Some(missing), (!is_last).then_some(wrong)].into_iter().flatten() {
                let (new, kinds) = repaired(&file, &name);
                assert_eq!(kinds, [ChangeKind::Silenced], "{name}: frame {lost}");
                assert_eq!(new.len(), whole.len(), "{name}: frame {lost}");
                let (found, problems) = decoded(&new);
                assert!(problems.is_empty(), "{name}: {problems:?}");
                assert_eq!(found[..lost * values], sound[..lost * values], "{name}");
                let behind = (lost + 1) * values + MEMORY_BLOCKS * MOST_BANDS * channels;
                assert_eq!(found.get(behind..), sound.get(behind..), "{name}");
                let quiet = (lost * values + MEMORY_BLOCKS * MOST_BANDS * channels)..(lost + 1) * values;
                assert!(
                    found
                        .get(quiet)
                        .unwrap_or_default()
                        .iter()
                        .all(|value| value.abs() < 1e-6)
                );
            }
        }
    }
}

#[test]
fn wrong_bits_of_the_header_are_found() {
    /// The header and the first levels, which every frame has.
    const CHECKED: std::ops::Range<usize> = 0..8;
    for Sample { name, data, .. } in samples("sbc") {
        let start = frames(&data)[2].start;
        for bit in CHECKED.start * 8..CHECKED.end * 8 {
            let mut file = data.clone();
            file[start + bit / 8] ^= 1 << (bit % 8);
            assert_eq!(verdict(&file), Verdict::Damaged, "{name}: bit {bit}");
        }
    }
}

#[test]
fn a_file_may_begin_inside_of_a_frame() {
    for Sample { name, data, .. } in samples("sbc") {
        let first = frames(&data)[0].clone();
        assert_eq!(verdict(&data[first.end - 7..]), Verdict::Intact, "{name}");
        assert_eq!(verdict(&data[first.end - first.len() / 2..]), Verdict::Intact, "{name}");
    }
}

/// Recordings of what Bluetooth sends have a few frames in every packet, and are nothing that could be damaged.
#[test]
fn packets_with_some_frames_are_no_file_of_sbc() {
    const FRAMES: usize = 5;
    let sample = samples("sbc")
        .into_iter()
        .find(|sample| sample.name == "stereo.sbc")
        .unwrap();
    let places = frames(&sample.data);
    let mut recording = Vec::new();
    for frames in places.chunks(FRAMES) {
        recording.extend_from_slice(b"\x02\x80\x60a header");
        recording.extend_from_slice(&sample.data[frames[0].start..frames[frames.len() - 1].end]);
    }
    assert_ne!(ContainerFormat::detect(&recording), Some(ContainerFormat::Sbc));
}

/// Two bytes in front of every frame, of which the second one counts, and one behind it.
#[test]
fn speech_as_bluetooth_sends_it_sounds_the_same() {
    const NUMBERS: [u8; 4] = [0x08, 0x38, 0xc8, 0xf8];
    let sample = samples("sbc")
        .into_iter()
        .find(|sample| sample.name == "mono_speech.sbc")
        .unwrap();
    let mut sent = Vec::new();
    for (index, frame) in frames(&sample.data).into_iter().enumerate() {
        sent.extend([1, NUMBERS[index % NUMBERS.len()]]);
        sent.extend(&sample.data[frame]);
        sent.push(0);
    }
    let (sound, _) = decoded(&sample.data);
    assert_eq!(ContainerFormat::detect(&sent), Some(ContainerFormat::Sbc));
    assert_eq!(verdict(&sent), Verdict::Intact);
    assert_eq!(decoded(&sent).0, sound);

    let places = frames(&sent);
    let lost = places[places.len() / 2].clone();
    assert_eq!(lost.len(), 60);
    sent[lost.start + 5] ^= 0x10;
    let (new, kinds) = repaired(&sent, "speech");
    assert_eq!(kinds, [ChangeKind::Silenced]);
    assert_eq!(new.len(), sent.len());
    assert_eq!(new[lost.start], 1);
    assert_eq!(decoded(&new).0.len(), sound.len());
}
