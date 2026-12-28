//! Files of MP4 and CAF whose tables are lost or do not fit any more.

use std::io::Cursor;

use aldio::{
    Control,
    check::{CheckOptions, Verdict, check},
    repair::{ChangeKind, DamagedSound, Outcome, Reference, Repair, RepairOptions, repair},
    tags::{self, TagOptions},
};

use crate::{
    mpeg_damage::{decoded, frames},
    samples::samples,
};

fn file(directory: &str, name: &str) -> Vec<u8> {
    let found = samples(directory).into_iter().find(|sample| sample.name == name);
    found.unwrap_or_else(|| panic!("no sample {name}")).data
}

fn repaired_with(file: &[u8], options: &RepairOptions) -> (Vec<u8>, Repair) {
    let mut out = Cursor::new(Vec::new());
    let report = repair(file, &mut out, options).unwrap();
    assert_eq!(report.outcome, Outcome::Repaired, "{report:?}");
    (out.into_inner(), report)
}

fn repaired(file: &[u8]) -> (Vec<u8>, Repair) {
    repaired_with(file, &RepairOptions::default())
}

fn kinds(report: &Repair) -> Vec<ChangeKind> {
    report.changes.listed().iter().map(|change| change.kind).collect()
}

/// Files whose description stands behind the sound, with samples of one channel in a packet and the number of channels.
const LOSSLESS: [(&str, &str, usize, usize); 3] = [
    ("m4a", "alac_s16_stereo.m4a", 4096, 2),
    ("m4a", "flac.mp4", 0, 0),
    ("caf", "alac_s16_stereo.caf", 4096, 2),
];

#[test]
fn missing_bytes_only_cost_the_packets_that_held_them() {
    for (directory, name, samples, channels) in LOSSLESS {
        let mut file = file(directory, name);
        let packets = frames(&file);
        let (sound, _) = decoded(&file);
        let index = packets.len() / 2;
        let lost = &packets[index];
        file.drain(lost.start + 10..lost.start + 30);
        assert_eq!(
            check(file.as_slice(), &CheckOptions::default()).unwrap().verdict,
            Verdict::Damaged
        );
        let (new, report) = repaired(&file);
        assert_eq!(
            kinds(&report),
            [ChangeKind::TablesRewritten, ChangeKind::Silenced],
            "{name}"
        );
        let (found, problems) = decoded(&new);
        assert!(problems.is_empty());
        assert_eq!(found.len(), sound.len(), "{name}");
        let differs = |index: usize| found[index].to_bits() != sound[index].to_bits();
        let first = (0..sound.len()).find(|&index| differs(index)).unwrap();
        let last = (0..sound.len()).rev().find(|&index| differs(index)).unwrap();
        if channels > 0 {
            let values = samples * channels;
            assert!(first >= index * values && last < (index + 1) * values, "{name}");
        } else {
            assert!(last - first < sound.len() / packets.len() * 2, "{name}");
        }
    }
}

#[test]
fn a_lost_description_is_found_out_from_the_sound() {
    for (directory, name, ..) in LOSSLESS {
        let whole = file(directory, name);
        let packets = frames(&whole);
        let (sound, _) = decoded(&whole);
        let cut = &whole[..packets[packets.len() - 2].end + 5];
        let (new, report) = repaired(cut);
        assert_eq!(kinds(&report), [ChangeKind::TablesRewritten], "{name}");
        let (found, problems) = decoded(&new);
        assert!(problems.is_empty() && !found.is_empty(), "{name}");
        assert_eq!(found[..], sound[..found.len()], "{name}");
        assert_eq!(frames(&new).len(), packets.len() - 1, "{name}");
    }
}

#[test]
fn a_reference_tells_what_the_sound_does_not() {
    // The sound says nothing about its sample rate, which is 48 kHz.
    let whole = file("m4a", "alac_s24_surround.m4a");
    let cut = &whole[..frames(&whole).last().unwrap().end];
    let rate = |file: &[u8]| check(file, &CheckOptions::default()).unwrap().tracks[0].sample_rate;
    assert_eq!(rate(&whole), 48_000);
    assert_eq!(rate(&repaired(cut).0), 44_100);
    let options = RepairOptions {
        reference: Some(Reference::read(whole.as_slice(), &Control::default()).unwrap()),
        ..RepairOptions::default()
    };
    let new = repaired_with(cut, &options).0;
    assert_eq!(rate(&new), 48_000);
    assert_eq!(decoded(&new).0, decoded(&whole).0);
    Reference::read(file("caf", "pcm_s16le.caf").as_slice(), &Control::default()).unwrap_err();
}

#[test]
fn a_lost_start_leaves_the_rest_in_its_place() {
    let whole = file("m4a", "alac_s16_stereo.m4a");
    let packets = frames(&whole);
    let (sound, _) = decoded(&whole);
    let (new, report) = repaired(&whole[packets[1].start - 7..]);
    assert_eq!(kinds(&report), [ChangeKind::TablesRewritten, ChangeKind::Silenced]);
    let (found, _) = decoded(&new);
    let values = 4096 * 2;
    assert!(found[..values].iter().all(|&value| value == 0.0));
    assert_eq!(found[values..], sound[values..]);
}

#[test]
fn a_whole_file_behind_something_else_is_not_damaged() {
    let photo = [&[0xff, 0xd8, 0xff, 0xe0][..], &[7; 500], &file("mp4", "aac_stereo.m4a")].concat();
    let report = check(photo.as_slice(), &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Unsupported);
}

#[test]
fn damaged_packets_can_be_left_out() {
    let mut file = file("m4a", "alac_s16_stereo.m4a");
    let packets = frames(&file);
    let (sound, _) = decoded(&file);
    file[packets[0].clone()].fill(0xff);
    let (values, len) = (4096 * 2, sound.len());
    let options = RepairOptions {
        damaged_sound: DamagedSound::Remove,
        ..RepairOptions::default()
    };
    let (new, report) = repaired_with(&file, &options);
    assert_eq!(kinds(&report), [ChangeKind::TablesRewritten, ChangeKind::Removed]);
    assert_eq!(decoded(&new).0, sound[values..]);

    file[packets[1].clone()].fill(0xff);
    let options = RepairOptions {
        trim_start: true,
        ..RepairOptions::default()
    };
    let (new, _) = repaired_with(&file, &options);
    assert_eq!(decoded(&new).0, sound[2 * values..len]);
}

#[test]
fn damaged_flac_in_mp4_becomes_silent() {
    let mut file = file("m4a", "flac.mp4");
    let packets = frames(&file);
    let middle = packets[1].start + 40;
    file[middle] ^= 0x10;
    let (new, report) = repaired(&file);
    assert_eq!(kinds(&report), [ChangeKind::TablesRewritten, ChangeKind::Silenced]);
    assert_eq!(decoded(&new).0, decoded(&file).0);
}

#[test]
fn tags_stay_when_tables_are_written_anew() {
    let mut file = file("mp4", "aac_stereo.m4a");
    let options = TagOptions::default();
    let edit = tags::TagEdit::default().set(tags::TagKey::Title, "a title");
    let plan = tags::plan(file.as_slice(), &edit, &Control::default()).unwrap();
    let mut out = Cursor::new(Vec::new());
    plan.write(file.as_slice(), &mut out, &Control::default()).unwrap();
    file = out.into_inner();
    let lost = frames(&file)[3].clone();
    file.drain(lost.start + 10..lost.start + 30);
    let (new, _) = repaired(&file);
    let found = tags::read(new.as_slice(), &options).unwrap();
    assert_eq!(found.get(&tags::TagKey::Title), Some("a title"));
}

fn place_of(file: &[u8], name: [u8; 4]) -> usize {
    file.array_windows().position(|&found| found == name).unwrap()
}

#[test]
fn billions_of_packets_that_are_too_long_are_reported_once() {
    let mut file = file("mp4", "aac_stereo.m4a");
    // Behind the name of `stsz` stand flags, the size and the number of packets, behind that of `stsc` flags, the number of entries, the first chunk and its packets.
    let sizes = place_of(&file, *b"stsz") + 8;
    file[sizes..sizes + 8].fill(0xcb);
    let count = place_of(&file, *b"stsc") + 16;
    file[count..count + 4].fill(0xff);
    let report = check(file.as_slice(), &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Damaged);
    assert_eq!(report.problems.listed().len(), 1, "{report:?}");
}

#[test]
fn a_lost_start_with_too_many_channels_is_no_error() {
    let mut file = file("m4a", "alac_s16_stereo.m4a");
    // The sample entry counts the channels 16 bytes behind its reserved start of 8 bytes.
    let channels = place_of(&file, *b"alac") + 4 + 16;
    file[channels..channels + 2].fill(0xff);
    let start = frames(&crate::salvage::file("m4a", "alac_s16_stereo.m4a"))[1].start;
    let report = repair(&file[start..], &mut Cursor::new(Vec::new()), &RepairOptions::default()).unwrap();
    assert!(matches!(report.outcome, Outcome::Unsupported(_)), "{report:?}");
}
