//! Damaged, cut and joined files of MPEG audio.

use std::{io::Cursor, ops::Range};

use aldio::{
    AudioReader, Control, Problem, ProblemKind, ReaderOptions,
    check::{CheckOptions, Verdict, check},
    containers, decode, probe,
    repair::{ChangeKind, DamagedSound, Outcome, Repair, RepairOptions, repair},
};

use crate::samples::samples;

const CHANNELS: usize = 2;
/// Values of one frame of layer III at 44.1 kHz.
const FRAME_VALUES: usize = 1152 * CHANNELS;
const DELAY_VALUES: usize = 1105 * CHANNELS;

pub(crate) fn file(name: &str) -> Vec<u8> {
    let found = samples("mpeg").into_iter().find(|sample| sample.name == name);
    found.unwrap_or_else(|| panic!("no sample {name}")).data
}

/// Places of the frames of sound.
pub(crate) fn frames(file: &[u8]) -> Vec<Range<usize>> {
    let mut demuxer = containers::open(file, &Control::default()).unwrap();
    let mut frames = Vec::new();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        let start = packet.offset as usize;
        frames.push(start..start + packet.data.len());
    }
    frames
}

pub(crate) fn decoded(file: &[u8]) -> (Vec<f32>, Vec<Problem>) {
    let sound = decode::<f32>(file, &ReaderOptions::default()).unwrap();
    (sound.samples, sound.problems.listed().to_vec())
}

fn verdict(file: &[u8]) -> Verdict {
    check(file, &CheckOptions::default()).unwrap().verdict
}

/// Without the frame that describes the file, whose length would be wrong after a change.
fn bare(name: &str) -> Vec<u8> {
    let file = file(name);
    let start = frames(&file)[0].start;
    file[start..].to_vec()
}

#[test]
fn a_file_may_begin_inside_of_a_frame() {
    let whole = bare("l3_128k_joint.mp3");
    let second = frames(&whole)[1].start;
    let (sound, _) = decoded(&whole);
    for start in [second - 100, second] {
        let piece = &whole[start..];
        assert_eq!(verdict(piece), Verdict::Intact);
        let (found, problems) = decoded(piece);
        assert!(problems.is_empty());
        assert_eq!(found.len(), sound.len() - FRAME_VALUES);
        let joined = 4 * FRAME_VALUES;
        assert_eq!(found[joined..], sound[joined + FRAME_VALUES..]);
    }
}

#[test]
fn a_broken_first_frame_is_no_piece() {
    let mut whole = bare("l3_128k_joint.mp3");
    let second = frames(&whole)[1].start;
    whole.drain(second - 100..second);
    assert_eq!(verdict(&whole), Verdict::Damaged);
}

#[test]
fn files_that_were_joined_play_to_the_end() {
    let first = file("l3_128k_joint.mp3");
    let both = [first.as_slice(), &file("l3_vbr_stereo.mp3")].concat();
    assert_eq!(verdict(&both), Verdict::Intact);
    let (sound, problems) = decoded(&both);
    assert!(problems.is_empty());
    assert!(sound.len() > 2 * decoded(&first).0.len());
}

#[test]
fn a_tag_without_length_ends() {
    for name in ["l3_128k_joint.mp3", "l3_mpeg_2.mp3"] {
        let mut file = bare(name);
        let place = frames(&file)[2].start;
        let tag = [&b"APETAGEX\xd0\x07\0\0"[..], &[0; 20]].concat();
        file.splice(place..place, tag);
        assert_eq!(verdict(&file), Verdict::Damaged);
    }
}

#[test]
fn a_change_of_the_rate_starts_another_track() {
    let both = ["l3_128k_joint.mp3", "l3_mpeg_2.mp3"].map(bare).concat();
    assert_eq!(verdict(&both), Verdict::Intact);
    let mut reader = AudioReader::new(both.as_slice(), &ReaderOptions::default()).unwrap();
    let mut rates = Vec::new();
    while let Some(block) = reader.next_block().unwrap() {
        rates.push(block.spec.sample_rate);
    }
    rates.dedup();
    assert_eq!(rates, [44_100, 22_050]);
}

#[test]
fn a_file_that_ends_too_early_is_damaged() {
    let whole = file("l3_128k_joint.mp3");
    let end = frames(&whole)[4].end;
    let report = check(&whole[..end], &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Damaged);
    assert_eq!(report.problems.listed()[0].kind, ProblemKind::MissingData);
    assert_eq!(report.problems.listed()[0].offset, Some(end as u64));
}

#[test]
fn a_lost_header_becomes_silence_of_one_frame() {
    let mut file = file("l3_128k_joint.mp3");
    let (sound, _) = decoded(&file);
    let lost = frames(&file)[3].start;
    file[lost] = 0;
    let (found, problems) = decoded(&file);
    assert_eq!(found.len(), sound.len());
    assert_eq!((problems.len(), problems[0].offset), (1, Some(lost as u64)));
    let info = probe(file.as_slice(), &Control::default()).unwrap();
    assert_eq!(info.tracks[0].samples, Some((sound.len() / CHANNELS) as u64));
    let silent = 3 * FRAME_VALUES - DELAY_VALUES..4 * FRAME_VALUES - DELAY_VALUES;
    assert!(found[silent.clone()].iter().all(|&value| value == 0.0));
    assert_eq!(found[..silent.start], sound[..silent.start]);
    // Frames that take sound from the lost one are silent, too.
    let restored = silent.end + 3 * FRAME_VALUES;
    assert_eq!(found[restored..], sound[restored..]);
}

fn repaired(file: &[u8], options: &RepairOptions) -> (Vec<u8>, Repair) {
    let mut out = Cursor::new(Vec::new());
    let report = repair(file, &mut out, options).unwrap();
    assert_eq!(report.outcome, Outcome::Repaired, "{report:?}");
    (out.into_inner(), report)
}

fn count(report: &Repair, kind: ChangeKind) -> usize {
    report
        .changes
        .listed()
        .iter()
        .filter(|change| change.kind == kind)
        .count()
}

/// A file whose fourth frame claims more values than there are, and what the intact one sounds like.
fn with_a_broken_frame() -> (Vec<u8>, Vec<f32>) {
    let mut file = file("l3_128k_joint.mp3");
    let (sound, _) = decoded(&file);
    let broken = frames(&file)[3].start;
    file[broken + 4 + 4..broken + 4 + 8].fill(0xff);
    (file, sound)
}

#[test]
fn a_broken_frame_becomes_silent() {
    let (file, sound) = with_a_broken_frame();
    let (new, report) = repaired(&file, &RepairOptions::default());
    assert_eq!(count(&report, ChangeKind::Silenced), 1);
    assert_eq!(new.len(), file.len());
    let (found, problems) = decoded(&new);
    assert!(problems.is_empty());
    let start = 3 * FRAME_VALUES - DELAY_VALUES;
    assert_eq!(found.len(), sound.len());
    assert_eq!(found[..start], sound[..start]);
    let middle = start + FRAME_VALUES * 7 / 8..start + FRAME_VALUES;
    assert!(found[middle].iter().all(|value| value.abs() < 1e-4));
    // The frames behind it still find their sound in the broken one.
    assert_eq!(found[start + 2 * FRAME_VALUES..], sound[start + 2 * FRAME_VALUES..]);
}

#[test]
fn a_lost_frame_is_replaced() {
    let mut file = file("l3_128k_joint.mp3");
    let lost = frames(&file)[3].clone();
    file[lost.start] = 0;
    let (before, _) = decoded(&file);
    let (new, _) = repaired(&file, &RepairOptions::default());
    assert_eq!(new.len(), file.len());
    let (found, _) = decoded(&new);
    let start = 3 * FRAME_VALUES - DELAY_VALUES;
    assert_eq!(found[..start], before[..start]);
    assert_eq!(found[start + FRAME_VALUES..], before[start + FRAME_VALUES..]);
}

/// The frame with the description tells how many frames there were.
#[test]
fn missing_bytes_become_as_much_silence() {
    for name in ["l3_128k_joint.mp3", "l3_vbr_stereo.mp3"] {
        let mut file = file(name);
        let (sound, _) = decoded(&file);
        let places = frames(&file);
        file.drain(places[1].start + 50..places[4].start + 70);
        let (new, _) = repaired(&file, &RepairOptions::default());
        assert_eq!(frames(&new).len(), places.len());
        let (found, problems) = decoded(&new);
        assert_eq!((found.len(), problems.len()), (sound.len(), 0));
        let restored = sound.len() - FRAME_VALUES / 2;
        assert_eq!(found[restored..], sound[restored..]);
    }
}

/// Nothing is missing, so the sound of the new file is that of the old one before the damage.
#[test]
fn foreign_bytes_between_frames_are_removed() {
    let whole = file("l3_128k_joint.mp3");
    let mut file = whole.clone();
    let place = frames(&file)[3].start;
    file.splice(place..place, [7; 300]);
    let (new, report) = repaired(&file, &RepairOptions::default());
    assert_eq!(count(&report, ChangeKind::ForeignBytesRemoved), 1);
    assert_eq!(count(&report, ChangeKind::Silenced), 0);
    assert_eq!(decoded(&new).0, decoded(&whole).0);
}

#[test]
fn a_broken_frame_can_be_removed() {
    let (file, sound) = with_a_broken_frame();
    let options = RepairOptions {
        damaged_sound: DamagedSound::Remove,
        ..RepairOptions::default()
    };
    let (new, report) = repaired(&file, &options);
    assert_eq!(count(&report, ChangeKind::Removed), 1);
    assert_eq!(decoded(&new).0.len(), sound.len() - FRAME_VALUES);
}

#[test]
fn both_ends_can_be_trimmed() {
    let mut file = file("l3_128k_joint.mp3");
    let frames = frames(&file);
    for index in [0, frames.len() - 1] {
        let start = frames[index].start + 4;
        file[start + 4..start + 8].fill(0xff);
    }
    let options = RepairOptions {
        trim_start: true,
        trim_end: true,
        ..RepairOptions::default()
    };
    let (new, report) = repaired(&file, &options);
    assert_eq!(count(&report, ChangeKind::Removed), 2);
    let decoder_delay = 529 * CHANNELS;
    assert_eq!(decoded(&new).0.len(), (frames.len() - 2) * FRAME_VALUES - decoder_delay);
}

#[test]
fn a_cut_file_gets_the_right_length() {
    let whole = file("l3_vbr_stereo.mp3");
    let end = frames(&whole)[4].end;
    let cut = &whole[..end];
    let (new, report) = repaired(cut, &RepairOptions::default());
    assert_eq!(report.changes.count(), 1);
    assert_eq!(new[end - 100..], cut[end - 100..]);
    let info = probe(new.as_slice(), &Control::default()).unwrap();
    let (found, _) = decoded(&new);
    assert_eq!(info.tracks[0].samples, Some((found.len() / CHANNELS) as u64));
    assert_eq!(found, decoded(cut).0);
}

/// All that ffmpeg wrote into the description of a file is what the library writes as well, but for the rounding of the table.
#[test]
fn an_unchanged_description_is_the_same() {
    const TABLE: Range<usize> = 52..152;
    const OWN_CHECKSUM: Range<usize> = 190..192;
    let whole = file("l3_128k_joint.mp3");
    let start = whole.windows(2).position(|bytes| bytes == [0xff, 0xfb]).unwrap();
    // Zeros in front make the file damaged, but not its sound.
    let damaged = [&[0; 600], &whole[start..]].concat();
    let (new, report) = repaired(&damaged, &RepairOptions::default());
    assert_eq!(count(&report, ChangeKind::DescriptionRewritten), 1);
    let (new, old) = (&new[..], &whole[start..]);
    assert_eq!(new.len(), old.len());
    for (place, (new, old)) in new.iter().zip(old).enumerate() {
        if !TABLE.contains(&place) && !OWN_CHECKSUM.contains(&place) {
            assert_eq!(new, old, "byte {place}");
        }
    }
    assert!(new[TABLE].is_sorted());
}
