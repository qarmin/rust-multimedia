//! Files of MP4 and CAF whose tables are lost or do not fit any more.

use std::io::Cursor;

use audia::{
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
        references: vec![Reference::read(whole.as_slice(), &Control::default()).unwrap()],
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
    // A single wrong bit would be put right.
    file[middle] ^= 0x10;
    file[middle + 30] ^= 0x04;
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

/// Sizes and names of the box with the description and of the header in it.
#[test]
fn a_broken_header_of_the_description_costs_nothing() {
    for (directory, name) in [
        ("mp4", "aac_fragments.m4a"),
        ("m4a", "flac_fragments.mp4"),
        ("m4a", "alac_s16_stereo.m4a"),
        ("mp4", "aac_stereo.m4a"),
        ("mp4_opus", "stereo.mp4"),
    ] {
        let healthy = file(directory, name);
        let (sound, _) = decoded(&healthy);
        let movie = place_of(&healthy, *b"moov") - 4;
        for place in movie..movie + 16 {
            let mut damaged = healthy.clone();
            damaged[place] ^= 0x15;
            if !is_damaged(&damaged) {
                assert_eq!(decoded(&damaged).0, sound, "{name} {place}");
                continue;
            }
            let (new, report) = repaired(&damaged);
            assert!(decoded(&new).0 == sound, "{name} {}: {report:?}", place - movie);
            for kind in [*b"mvhd", *b"tkhd", *b"mdhd"] {
                assert!(
                    new.windows(4).filter(|name| *name == kind).count() == 1,
                    "{name} {place}"
                );
            }
        }
    }
}

/// Places of all fragments with their descriptions.
fn fragments(file: &[u8]) -> Vec<usize> {
    let names = file.windows(4).enumerate();
    names
        .filter(|(_, name)| name == b"moof")
        .map(|(place, _)| place - 4)
        .collect()
}

fn is_damaged(file: &[u8]) -> bool {
    check(file, &CheckOptions::default()).unwrap().verdict == Verdict::Damaged
}

#[test]
fn missing_bytes_of_a_fragment_leave_the_others_alone() {
    for (directory, name, packet_samples) in [("mp4", "aac_fragments.m4a", 1024), ("m4a", "flac_fragments.mp4", 512)] {
        let healthy = file(directory, name);
        let (sound, _) = decoded(&healthy);
        let packets = frames(&healthy);
        for lost in 1..packets.len() - 3 {
            let mut damaged = healthy.clone();
            damaged.drain(packets[lost].start + 10..packets[lost].start + 40);
            assert!(is_damaged(&damaged), "{name} {lost}");
            let (played, _) = decoded(&damaged);
            assert_eq!(played.len(), sound.len(), "{name} {lost}");
            let (new, report) = repaired(&damaged);
            assert!(
                kinds(&report).contains(&ChangeKind::Silenced),
                "{name} {lost}: {report:?}"
            );
            // Other programs play nothing when these are 0, as they are in front of fragments.
            for (kind, length) in [(*b"mvhd", 16), (*b"tkhd", 20), (*b"mdhd", 16), (*b"elst", 12)] {
                let place = place_of(&new, kind) + 4 + length;
                assert_ne!(new[place..place + 4], [0; 4], "{name} {lost}: {}", kind.escape_ascii());
            }
            let (new, _) = decoded(&new);
            assert_eq!(new.len(), sound.len(), "{name} {lost}");
            let channels = sound.len() / decoded_samples(&healthy);
            let wrong = new
                .iter()
                .zip(&sound)
                .filter(|(new, old)| new.to_bits() != old.to_bits())
                .count();
            assert!(wrong <= 3 * packet_samples * channels, "{name} {lost}: {wrong}");
        }
    }
}

fn decoded_samples(file: &[u8]) -> usize {
    let info = audia::probe(file, &Control::default()).unwrap();
    info.tracks[0].samples.unwrap() as usize
}

#[test]
fn a_fragment_without_its_description_is_found() {
    let healthy = file("mp4", "aac_fragments.m4a");
    let (sound, _) = decoded(&healthy);
    for place in fragments(&healthy) {
        let mut damaged = healthy.clone();
        damaged[place + 5] ^= 1;
        assert!(is_damaged(&damaged), "{place}");
        assert_eq!(decoded(&damaged).0, sound, "{place}");
        assert_eq!(decoded(&repaired(&damaged).0).0, sound, "{place}");
        // Everything that tells sizes and times is gone.
        damaged[place..place + 120].fill(0);
        assert!(is_damaged(&damaged), "{place}");
        let (new, _) = decoded(&repaired(&damaged).0);
        assert!(new.len().abs_diff(sound.len()) <= 2 * 1024, "{place}: {}", new.len());
    }
}

#[test]
fn a_file_that_ends_in_the_description_of_a_fragment_keeps_the_others() {
    for (directory, name) in [("mp4", "aac_fragments.m4a"), ("m4a", "flac_fragments.mp4")] {
        let healthy = file(directory, name);
        let last = fragments(&healthy).pop().unwrap();
        let before = decoded(&healthy[..last]).0;
        for len in (last + 9..last + 100).step_by(7) {
            let cut = &healthy[..len];
            assert!(is_damaged(cut), "{name} {len}");
            assert!(decoded(cut).0.len() >= before.len(), "{name} {len}");
            assert!(decoded(&repaired(cut).0).0.len() >= before.len(), "{name} {len}");
        }
    }
}

#[test]
fn fragments_without_the_description_of_the_file_are_played_again() {
    let mut damaged = file("mp4", "aac_fragments.m4a");
    let (sound, _) = decoded(&damaged);
    damaged[100..600].fill(0);
    assert!(is_damaged(&damaged));
    let (new, _) = decoded(&repaired(&damaged).0);
    assert!(new.len().abs_diff(sound.len()) <= 2 * 1024, "{}", new.len());
}

#[test]
fn a_packet_of_opus_without_any_byte_but_zeros_is_damaged() {
    let mut file = file("mp4_opus", "stereo.mp4");
    let packets = frames(&file);
    file[packets[packets.len() / 2].clone()].fill(0);
    let report = check(file.as_slice(), &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Damaged, "{report:?}");
    let (new, report) = repaired(&file);
    assert_eq!(
        kinds(&report),
        [ChangeKind::TablesRewritten, ChangeKind::Silenced],
        "{report:?}"
    );
    assert_eq!(
        check(new.as_slice(), &CheckOptions::default()).unwrap().verdict,
        Verdict::Intact
    );
}
