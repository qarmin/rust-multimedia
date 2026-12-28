//! Damage between the tags of FLV.

use std::{io::Cursor, ops::Range};

use aldio::{
    AudioReader, Control, ReaderOptions,
    check::{CheckOptions, Verdict, check},
    containers,
    repair::{ChangeKind, DamagedSound, Outcome, RepairOptions, repair},
};

use crate::{flac_damage::decoded, samples::samples};

fn file() -> Vec<u8> {
    let found = samples("flv").into_iter().find(|sample| sample.name == "pcm.flv");
    found.unwrap().data
}

fn verdict(data: &[u8]) -> Verdict {
    check(data, &CheckOptions::default()).unwrap().verdict
}

fn length(data: &[u8]) -> usize {
    let mut reader = AudioReader::new(data, &ReaderOptions::default()).unwrap();
    let mut length = 0;
    while let Some(block) = reader.next_block().unwrap() {
        length += block.samples.len();
    }
    length
}

/// Of the packet in the middle.
fn middle(data: &[u8]) -> usize {
    let mut demuxer = containers::open(data, &Control::default()).unwrap();
    let mut places = Vec::new();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        places.push(packet.offset as usize);
    }
    places[places.len() / 2]
}

#[test]
fn the_sound_goes_on_behind_damage() {
    let healthy = file();
    assert_eq!(verdict(&healthy), Verdict::Intact);
    let whole = length(&healthy);
    let packet = middle(&healthy);

    let mut wrong_kind = healthy.clone();
    wrong_kind[packet - 12] = 0x77;
    let missing = [&healthy[..packet + 100], &healthy[packet + 200..]].concat();
    for damaged in [wrong_kind, missing] {
        assert_eq!(verdict(&damaged), Verdict::Damaged);
        // The time of the next packet tells that sound is missing, but only to a millisecond or two.
        assert!(
            length(&damaged).abs_diff(whole) < 200,
            "{} of {whole}",
            length(&damaged)
        );
    }
}

#[test]
fn a_cut_file_is_damaged() {
    let healthy = file();
    let packet = middle(&healthy);
    assert_eq!(verdict(&healthy[..packet + 50]), Verdict::Damaged);
    assert_eq!(verdict(&healthy[..healthy.len() - 6]), Verdict::Damaged);
}

const TAG_HEADER_BYTES: usize = 11;
const SIZE_BYTES: usize = 4;
const HEADER_BYTES: usize = 13;
const SOUND: u8 = 8;
const PICTURE: u8 = 9;
const NOTES: u8 = 18;

fn lossy(name: &str) -> Vec<u8> {
    let found = samples("flv_lossy").into_iter().find(|sample| sample.name == name);
    found.unwrap().data
}

/// Kinds and places of all tags of a healthy file.
fn tags(data: &[u8]) -> Vec<(u8, Range<usize>)> {
    let mut start = HEADER_BYTES;
    let mut tags = Vec::new();
    while start < data.len() {
        let size = u32::from_be_bytes([0, data[start + 1], data[start + 2], data[start + 3]]) as usize;
        let end = start + TAG_HEADER_BYTES + size + SIZE_BYTES;
        assert_eq!(
            data[end - 2..end],
            (size as u16 + TAG_HEADER_BYTES as u16).to_be_bytes()
        );
        tags.push((data[start], start..end));
        start = end;
    }
    tags
}

fn tag(kind: u8, time: u8, body: &[u8]) -> Vec<u8> {
    let header = [kind, 0, 0, body.len() as u8, 0, 0, time, 0, 0, 0, 0];
    let size = (body.len() + TAG_HEADER_BYTES) as u32;
    [&header, body, &size.to_be_bytes()].concat()
}

fn repaired_with(data: &[u8], damaged_sound: DamagedSound) -> (Vec<u8>, Vec<ChangeKind>) {
    let options = RepairOptions {
        damaged_sound,
        ..RepairOptions::default()
    };
    let mut out = Cursor::new(Vec::new());
    let report = repair(data, &mut out, &options).unwrap();
    assert_eq!(report.outcome, Outcome::Repaired, "{report:?}");
    let new = out.into_inner();
    tags(&new);
    (new, report.changes.listed().iter().map(|change| change.kind).collect())
}

fn repaired(data: &[u8]) -> (Vec<u8>, Vec<ChangeKind>) {
    repaired_with(data, DamagedSound::Silence)
}

#[test]
fn missing_bytes_cost_one_packet_and_no_time() {
    let healthy = file();
    let (sound, _) = decoded(&healthy);
    let packet = middle(&healthy);
    let missing = [&healthy[..packet + 100], &healthy[packet + 200..]].concat();
    let (new, kinds) = repaired(&missing);
    assert_eq!(kinds, [ChangeKind::Silenced]);
    assert_eq!(new.len(), healthy.len());
    let (found, _) = decoded(&new);
    assert_eq!(found.len(), sound.len());
    let differing: Vec<_> = (0..sound.len()).filter(|&index| sound[index] != found[index]).collect();
    let (_, place) = tags(&healthy)
        .into_iter()
        .find(|(_, tag)| tag.contains(&packet))
        .unwrap();
    let values = (place.len() - TAG_HEADER_BYTES - SIZE_BYTES - 1) / 2;
    assert!(differing.last().unwrap() - differing[0] < values);
    assert!(differing.iter().all(|&index| found[index] == 0));
}

#[test]
fn a_wrong_header_of_a_tag_costs_nothing() {
    let healthy = file();
    let (sound, _) = decoded(&healthy);
    let packet = middle(&healthy);
    let (_, tag) = tags(&healthy)
        .into_iter()
        .find(|(_, tag)| tag.contains(&packet))
        .unwrap();
    // The kind, the size, the time and the number of the stream, which is always 0.
    for place in [0, 1, 2, 3, 4, 5, 8] {
        let mut damaged = healthy.clone();
        damaged[tag.start + place] ^= 0x44;
        assert_eq!(decoded(&damaged).0, sound, "byte {place}");
        if verdict(&damaged) == Verdict::Damaged {
            assert_eq!(decoded(&repaired(&damaged).0).0, sound, "byte {place}");
        }
    }
}

#[test]
fn a_lost_start_is_no_loss() {
    for (name, healthy) in [
        ("pcm.flv", file()),
        ("mp3.flv", lossy("mp3.flv")),
        ("aac.flv", lossy("aac.flv")),
    ] {
        let tags = tags(&healthy);
        // In the middle of the second packet of sound, behind the description of AAC.
        let (_, cut) = tags.iter().filter(|(kind, _)| *kind == SOUND).nth(2).unwrap();
        let rest = &healthy[cut.start + 20..];
        assert_eq!(verdict(rest), Verdict::Damaged, "{name}");
        let (new, _) = repaired(rest);
        let mut start = containers::open(&new[..], &Control::default()).unwrap();
        let mut whole = containers::open(&healthy[..], &Control::default()).unwrap();
        // What an encoder says about high frequencies is not found out.
        let [found, wanted] = [&start, &whole].map(|demuxer| demuxer.tracks()[0].codec_config.clone());
        assert!(
            found.is_empty() == wanted.is_empty() && wanted.starts_with(&found),
            "{name}"
        );
        assert_eq!(start.tracks()[0].spec(), whole.tracks()[0].spec(), "{name}");
        while whole.next_packet().unwrap().unwrap().offset < cut.end as u64 {}
        start.next_packet().unwrap().unwrap();
        while let Some(packet) = start.next_packet().unwrap() {
            assert_eq!(packet.data, whole.next_packet().unwrap().unwrap().data, "{name}");
        }
        assert!(whole.next_packet().unwrap().is_none());
    }
}

#[test]
fn a_file_behind_something_else_is_not_damaged() {
    let other = [&b"something else"[..], &file()].concat();
    assert_eq!(verdict(&other), Verdict::Unsupported);
}

#[test]
fn damaged_packets_can_be_removed_or_kept() {
    let healthy = lossy("mp3.flv");
    let packet = middle(&healthy);
    let mut damaged = healthy.clone();
    // The description of a granule promises more than there is.
    damaged[packet + 4..packet + 30].fill(0xff);
    assert_eq!(verdict(&damaged), Verdict::Damaged);
    let count = |data: &[u8]| tags(data).len();
    let (silent, _) = repaired(&damaged);
    let (removed, kinds) = repaired_with(&damaged, DamagedSound::Remove);
    assert!(kinds.contains(&ChangeKind::Removed), "{kinds:?}");
    assert_eq!(
        (count(&silent), count(&removed)),
        (count(&healthy), count(&healthy) - 1)
    );
    let mut out = Cursor::new(Vec::new());
    let options = RepairOptions {
        damaged_sound: DamagedSound::Keep,
        ..RepairOptions::default()
    };
    let report = repair(&damaged[..], &mut out, &options).unwrap();
    assert_eq!(report.outcome, Outcome::Improved);
    assert_eq!(out.get_ref().len(), healthy.len());
}

#[test]
fn pictures_stay_and_jumps_lead_to_them() {
    const PICTURE_DATA: &[u8] = b"\x17 a picture";
    let mp3 = lossy("mp3.flv");
    let sounds: Vec<_> = tags(&mp3).into_iter().filter(|(kind, _)| *kind == SOUND).collect();
    let mut notes = b"\x02\0\x0aonMetaData\x08\0\0\0\x02\0\x08filesize\0".to_vec();
    let size_place = HEADER_BYTES + TAG_HEADER_BYTES + notes.len();
    notes.extend([0; 8]);
    notes.extend(b"\0\x0dfilepositions\x0a\0\0\0\x01\0");
    let jump_place = HEADER_BYTES + TAG_HEADER_BYTES + notes.len();
    notes.extend([0; 8]);
    notes.extend(b"\0\x05times\x0a\0\0\0\x01\0");
    notes.extend(0.1_f64.to_be_bytes());
    notes.extend(b"\0\0\x09");
    let mut healthy = [&mp3[..HEADER_BYTES], &tag(NOTES, 0, &notes)].concat();
    for (index, (_, sound)) in sounds.iter().enumerate() {
        if index == 5 {
            let place = healthy.len() as f64;
            healthy[jump_place..jump_place + 8].copy_from_slice(&place.to_be_bytes());
            healthy.extend(tag(PICTURE, 100, PICTURE_DATA));
        }
        healthy.extend(&mp3[sound.clone()]);
    }
    let lost = tags(&healthy)[2].1.clone();
    let damaged = [&healthy[..lost.start + 40], &healthy[lost.end - 10..]].concat();
    assert_eq!(verdict(&healthy), Verdict::Intact);
    // Its sound may not be removed, because the picture would come too early.
    for wanted in [DamagedSound::Silence, DamagedSound::Remove] {
        let (new, kinds) = repaired_with(&damaged, wanted);
        assert!(kinds.contains(&ChangeKind::Silenced), "{kinds:?}");
        let number = |place: usize| f64::from_be_bytes(new[place..place + 8].try_into().unwrap()) as usize;
        assert_eq!(number(size_place), new.len());
        assert!(new[number(jump_place)..].starts_with(&tag(PICTURE, 100, PICTURE_DATA)));
        assert_eq!(length(&new), length(&healthy));
    }
}
