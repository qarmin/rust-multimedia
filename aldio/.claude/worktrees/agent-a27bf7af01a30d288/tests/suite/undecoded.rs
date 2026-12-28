//! TTA and Speex, whose sound is not decoded: length, tags, hashes and damage of the structure.

use std::io::Cursor;

use aldio::{
    Control, ReaderOptions,
    check::{CheckOptions, Report, Verdict, check},
    containers, hash, probe,
    repair::{ChangeKind, Outcome, RepairOptions, repair},
    samples::SampleFormat,
    tags::{self, TagEdit, TagKey, TagOptions},
};

use crate::samples::samples;

fn data_of(name: &str) -> Vec<u8> {
    let found = samples("unsupported").into_iter().find(|sample| sample.name == name);
    found.unwrap_or_else(|| panic!("no sample {name}")).data
}

fn checked(file: &[u8]) -> Report {
    check(file, &CheckOptions::default()).unwrap()
}

/// Places and lengths of all packets.
fn packets(data: &[u8]) -> Vec<(usize, usize)> {
    let mut demuxer = containers::open(data, &Control::default()).unwrap();
    let mut packets = Vec::new();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        packets.push((packet.offset as usize, packet.data.len()));
    }
    packets
}

#[test]
fn the_description_is_read() {
    let data = data_of("mono.tta");
    let info = probe(&*data, &Control::default()).unwrap();
    let track = &info.tracks[0];
    assert_eq!(info.format.to_string(), "tta");
    assert_eq!(track.samples, Some(20_000));
    assert_eq!(track.sample_format, SampleFormat::Int { bits: 24 });
    assert_eq!(packets(&data).len(), 3);
    assert_eq!(checked(&data).verdict, Verdict::Unsupported);
}

#[test]
fn tags_change_neither_the_sound_nor_its_length() {
    let data = data_of("mono.tta");
    let edit = TagEdit::default().set(TagKey::Title, "a title");
    let plan = tags::plan(&*data, &edit, &Control::default()).unwrap();
    let mut tagged = Cursor::new(Vec::new());
    plan.write(&*data, &mut tagged, &Control::default()).unwrap();
    let tagged = tagged.into_inner();
    assert_ne!(tagged, data);
    let found = tags::read(&*tagged, &TagOptions::default()).unwrap();
    assert_eq!(found.get(&TagKey::Title), Some("a title"));
    let hash = |data: &[u8]| hash::coded(data, &ReaderOptions::default()).unwrap();
    assert_eq!(hash(&tagged).hash, hash(&data).hash);
    assert_eq!(hash(&tagged).problems.count(), 0);
    assert_eq!(checked(&tagged).verdict, Verdict::Unsupported);
}

#[test]
fn every_wrong_byte_of_tta_is_found() {
    let data = data_of("mono.tta");
    for position in (4..data.len()).step_by(97) {
        let mut damaged = data.clone();
        damaged[position] ^= 0x10;
        assert_eq!(checked(&damaged).verdict, Verdict::Damaged, "byte {position}");
    }
}

#[test]
fn missing_parts_are_found() {
    let data = data_of("mono.tta");
    for end in [data.len() - 1, data.len() / 2, data.len() / 5] {
        assert_eq!(checked(&data[..end]).verdict, Verdict::Damaged, "up to {end}");
    }
}

#[test]
fn dts_is_not_taken_for_damaged_mpeg_audio() {
    let mut data = vec![0x7f, 0xfe, 0x80, 0x01];
    for _ in 0..40 {
        data.extend(data_of_mpeg());
    }
    assert_eq!(checked(&data).verdict, Verdict::Unsupported);
}

fn data_of_mpeg() -> Vec<u8> {
    let found = samples("mpeg").into_iter().find(|sample| sample.name.ends_with(".mp3"));
    found.unwrap().data
}

/// The letters `TAG` in the header of APEv2 lie where ID3v1 would begin when the tag has 131 bytes.
#[test]
fn ape_tags_of_every_length_are_told_from_id3v1() {
    let data = data_of("mono.tta");
    for len in 1..150 {
        let title = "t".repeat(len);
        let edit = TagEdit::default().set(TagKey::Title, title.as_str());
        let plan = tags::plan(&*data, &edit, &Control::default()).unwrap();
        let mut tagged = Cursor::new(Vec::new());
        plan.write(&*data, &mut tagged, &Control::default()).unwrap();
        let tagged = tagged.into_inner();
        let found = tags::read(&*tagged, &TagOptions::default()).unwrap();
        assert_eq!(found.get(&TagKey::Title), Some(title.as_str()));
        assert_eq!(checked(&tagged).verdict, Verdict::Unsupported, "{len}");
    }
}

#[test]
fn speex_has_a_length_and_tags() {
    let data = data_of("speech.spx");
    let info = probe(&*data, &Control::default()).unwrap();
    let track = &info.tracks[0];
    assert_eq!((track.sample_rate, track.channels.count()), (8000, 1));
    // The encoder looks a few milliseconds ahead.
    let samples = track.samples.unwrap();
    assert!((15_900..=16_000).contains(&samples), "{samples}");
    assert_eq!(checked(&data).verdict, Verdict::Unsupported);
    let title = |data: &[u8]| {
        let found = tags::read(data, &TagOptions::default()).unwrap();
        found.get(&TagKey::Title).map(ToOwned::to_owned)
    };
    assert_eq!(title(&data).as_deref(), Some("a title"));

    let edit = TagEdit::default().set(
        TagKey::Title,
        "another one, which is far longer than the first title was",
    );
    let plan = tags::plan(&*data, &edit, &Control::default()).unwrap();
    let mut tagged = Cursor::new(Vec::new());
    plan.write(&*data, &mut tagged, &Control::default()).unwrap();
    let tagged = tagged.into_inner();
    assert!(title(&tagged).unwrap().starts_with("another one"));
    let hash = |data: &[u8]| hash::coded(data, &ReaderOptions::default()).unwrap().hash;
    assert_eq!(hash(&tagged), hash(&data));
}

#[test]
fn damaged_pages_of_speex_are_found_and_filled() {
    let data = data_of("speech.spx");
    let samples = |data: &[u8]| probe(data, &Control::default()).unwrap().tracks[0].samples;
    let (offset, _) = packets(&data)[30];
    let mut damaged = data.clone();
    // More than the checksum of a page can correct.
    for (byte, wrong) in damaged[offset..].iter_mut().step_by(5).zip([0x20, 0x11, 0x7e]) {
        *byte ^= wrong;
    }
    assert_eq!(checked(&damaged).verdict, Verdict::Damaged);
    let mut new = Cursor::new(Vec::new());
    let report = repair(&*damaged, &mut new, &RepairOptions::default()).unwrap();
    let new = new.into_inner();
    assert_eq!(report.outcome, Outcome::Repaired);
    let kinds: Vec<_> = report.changes.listed().iter().map(|change| change.kind).collect();
    assert_eq!(kinds, [ChangeKind::Silenced]);
    assert_eq!(checked(&new).verdict, Verdict::Unsupported, "{report:?}");
    assert_eq!(samples(&new), samples(&data));
    assert_eq!(packets(&new).len(), packets(&data).len());
}
