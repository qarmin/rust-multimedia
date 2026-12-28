//! Damage between the tags of FLV.

use std::{io::Cursor, ops::Range};

use audia::{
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

/// As some encoders end a file.
#[test]
fn a_tag_may_hold_several_frames() {
    let healthy = lossy("mp3.flv");
    let places = tags(&healthy);
    let sounds: Vec<_> = places
        .iter()
        .filter(|(kind, _)| *kind == SOUND)
        .map(|(_, place)| place.clone())
        .collect();
    let [.., before, last] = &sounds[..] else {
        panic!("too few tags");
    };
    let body = |place: &Range<usize>| &healthy[place.start + TAG_HEADER_BYTES..place.end - SIZE_BYTES];
    let joined = [body(before), &body(last)[1..]].concat();
    let mut data = [&healthy[..before.start], &tag(SOUND, 0, &joined)].concat();
    // The time stays that of the first one.
    let time = before.start + 4..before.start + 8;
    data[time.clone()].copy_from_slice(&healthy[time]);
    assert_eq!(verdict(&data), Verdict::Intact);
    assert_eq!(decoded(&data), decoded(&healthy));
}

/// Servers tell when a frame was sent.
#[test]
fn wavering_times_of_live_streams_are_no_gaps() {
    for name in ["aac.flv", "he_v2.flv", "mp3.flv"] {
        let healthy = lossy(name);
        let mut wavering = healthy.clone();
        for (index, (_, place)) in tags(&healthy)
            .iter()
            .filter(|(kind, _)| *kind == SOUND)
            .enumerate()
            .skip(2)
        {
            let time = place.start + 5..place.start + 7;
            let told = u16::from_be_bytes(healthy[time.clone()].try_into().unwrap());
            let late = told + [0, 8, 3, 9, 1][index % 5];
            wavering[time].copy_from_slice(&late.to_be_bytes());
        }
        assert_eq!(decoded(&wavering), decoded(&healthy), "{name}");
    }
}

/// The clock of the sender is not that of the samples.
#[test]
fn small_steps_that_add_up_are_no_gap() {
    let healthy = lossy("aac.flv");
    let sounds: Vec<_> = tags(&healthy).into_iter().filter(|(kind, _)| *kind == SOUND).collect();
    let later = |steps: [u16; 2]| {
        let mut data = healthy.clone();
        for (index, (_, place)) in sounds.iter().enumerate() {
            let time: &mut [u8; 2] = data[place.start + 5..].first_chunk_mut().unwrap();
            let steps = steps.iter().enumerate();
            let late: u16 = steps
                .filter(|(step, _)| index > sounds.len() * (step + 1) / 3)
                .map(|(_, &step)| step)
                .sum();
            *time = (u16::from_be_bytes(*time) + late).to_be_bytes();
        }
        decoded(&data).0
    };
    let (sound, _) = decoded(&healthy);
    assert_eq!(later([10, 13]), sound);
    assert!(later([10, 23]).len() > sound.len());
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

#[test]
fn the_newer_form_is_repaired() {
    for (directory, name) in [
        ("flv_new", "flac.flv"),
        ("flv_new_lossy", "ac3.flv"),
        ("flv_new_lossy", "eac3.flv"),
        ("flv_new_opus", "stereo.flv"),
    ] {
        let found = samples(directory).into_iter().find(|sample| sample.name == name);
        let healthy = found.unwrap().data;
        assert_eq!(verdict(&healthy), Verdict::Intact, "{name}");
        let packet = middle(&healthy);
        let (_, lost) = tags(&healthy)
            .into_iter()
            .find(|(_, tag)| tag.contains(&packet))
            .unwrap();
        let missing = [&healthy[..lost.start + 30], &healthy[lost.end - 10..]].concat();
        assert_eq!(verdict(&missing), Verdict::Damaged, "{name}");
        let (new, kinds) = repaired(&missing);
        assert_eq!(kinds, [ChangeKind::Silenced], "{name}");
        assert_eq!(verdict(&new), Verdict::Intact, "{name}");
        assert_eq!(length(&new), length(&healthy), "{name}");
        let (removed, _) = repaired_with(&missing, DamagedSound::Remove);
        assert_eq!(verdict(&removed), Verdict::Intact, "{name}");
        assert!(length(&removed) < length(&healthy), "{name}");
    }
}

/// Every packet of the newer form together with one of another track, whose tag begins with `form`.
fn packed(file: &[u8], form: u8) -> Vec<u8> {
    const NAME: &[u8] = b"fLaC";
    let body = TAG_HEADER_BYTES + 1 + NAME.len();
    let mut new = file[..HEADER_BYTES].to_vec();
    for (kind, place) in tags(file) {
        let old = &file[place];
        if kind != SOUND {
            new.extend_from_slice(old);
            continue;
        }
        let packet = &old[body..old.len() - SIZE_BYTES];
        let role = old[TAG_HEADER_BYTES] & 0xf;
        let mut data = vec![0x95, form << 4 | role];
        data.extend_from_slice(NAME);
        if form == 0 {
            data.push(1);
        } else {
            data.push(4);
            data.extend_from_slice(&(packet.len() as u32).to_be_bytes()[1..]);
        }
        data.extend_from_slice(packet);
        if form != 0 {
            data.push(7);
            data.extend_from_slice(&(packet.len() as u32).to_be_bytes()[1..]);
            data.extend_from_slice(packet);
        }
        new.push(SOUND);
        new.extend_from_slice(&(data.len() as u32).to_be_bytes()[1..]);
        new.extend_from_slice(&old[4..TAG_HEADER_BYTES]);
        new.extend_from_slice(&data);
        new.extend_from_slice(&((data.len() + TAG_HEADER_BYTES) as u32).to_be_bytes());
    }
    new
}

#[test]
fn tags_with_several_tracks_are_read() {
    let find = |name: &str| {
        let sample = samples("flv_new").into_iter().find(|sample| sample.name == name);
        sample.unwrap().data
    };
    let file = find("flac.flv");
    // ffmpeg writes the second track into tags of its own.
    assert_eq!(decoded(&find("two_tracks.flv")).0, decoded(&file).0);
    for form in [0, 1] {
        let packed = packed(&file, form);
        assert_eq!(verdict(&packed), Verdict::Intact, "{form}");
        assert_eq!(decoded(&packed).0, decoded(&file).0, "{form}");
    }
}

#[test]
fn notes_of_realplayer_are_no_damage() {
    const BODY: &[u8] = b"RJMD\0\0\0\x01and so on";
    let mut data = file();
    let whole = length(&data);
    data.extend([0xfa, 0, 0, BODY.len() as u8]);
    data.extend([0; 7]);
    data.extend(BODY);
    data.extend((BODY.len() as u32 + 11).to_be_bytes());
    assert_eq!(verdict(&data), Verdict::Intact);
    assert_eq!(length(&data), whole);
    let end = data.len() - 1;
    data[end] ^= 1;
    assert_eq!(verdict(&data), Verdict::Damaged);
}

/// Where every tag begins.
fn tag_places(data: &[u8]) -> Vec<usize> {
    let mut places = vec![HEADER_BYTES];
    while let Some(&[_, high, middle, low]) = data.get(places[places.len() - 1]..).and_then(<[u8]>::first_chunk) {
        let bytes = u32::from_be_bytes([0, high, middle, low]) as usize;
        places.push(places[places.len() - 1] + TAG_HEADER_BYTES + bytes + SIZE_BYTES);
    }
    places
}

#[test]
fn places_of_channels_may_stand_beside_aac_of_the_older_form() {
    /// As ffmpeg writes it for 5.1.
    const PLACES: &[u8] = b"\x94mp4a\x01\x06\0\0\0\x3f";
    let healthy = lossy("aac.flv");
    let mut note = vec![SOUND, 0, 0, PLACES.len() as u8, 0, 0, 0, 0, 0, 0, 0];
    note.extend(PLACES);
    note.extend(((TAG_HEADER_BYTES + PLACES.len()) as u32).to_be_bytes());
    let tags = tag_places(&healthy);
    for place in [tags[1], tags[2], tags[5]] {
        let mut described = [&healthy[..place], &note, &healthy[place..]].concat();
        assert_eq!(verdict(&described), Verdict::Intact);
        assert!(decoded(&described) == decoded(&healthy));
        let last = described.len() - 60;
        described.truncate(last);
        let mut out = Cursor::new(Vec::new());
        let report = repair(&described[..], &mut out, &RepairOptions::default()).unwrap();
        assert_eq!(report.outcome, Outcome::Repaired);
        let repaired = out.into_inner();
        assert_eq!(verdict(&repaired), Verdict::Intact);
        assert!(repaired.windows(PLACES.len()).any(|bytes| bytes == PLACES));
    }
}

/// Milliseconds of a tag, whose highest byte stands behind the others.
fn set_time(tag: &mut [u8], time: u32) {
    let [high, a, b, c] = time.to_be_bytes();
    tag[4..8].copy_from_slice(&[a, b, c, high]);
}

#[test]
fn a_single_time_of_days_moves_nothing() {
    let healthy = lossy("mp3.flv");
    let sounds: Vec<_> = tags(&healthy)
        .into_iter()
        .filter(|(kind, _)| *kind == SOUND)
        .map(|(_, place)| place)
        .collect();
    let mut wrong = healthy.clone();
    let [_, _, _, _, before, days, behind, ..] = &sounds[..] else {
        panic!("too few packets");
    };
    wrong[days.start + 7] ^= 8;
    set_time(&mut wrong[behind.clone()], 0);
    assert_eq!(length(&wrong), length(&healthy));
    wrong[before.start + 12..before.end - SIZE_BYTES].fill(0);
    let (new, _) = repaired(&wrong);
    assert_eq!(length(&new), length(&healthy));
}

/// The pictures would not wait for sound that is left out, and hours of silence are of no use.
#[test]
fn a_pause_of_hours_next_to_pictures_stays_empty() {
    const HOURS: u32 = 7_200_000;
    let sound = lossy("mp3.flv");
    let places = tags(&sound);
    let mut data = sound[..HEADER_BYTES].to_vec();
    data.extend(tag(PICTURE, 0, b"\x17 a picture"));
    for (index, (_, place)) in places.iter().enumerate() {
        let start = data.len();
        data.extend_from_slice(&sound[place.clone()]);
        if index >= places.len() / 2 {
            let old = u32::from_be_bytes([0, data[start + 4], data[start + 5], data[start + 6]]);
            set_time(&mut data[start..], old + HOURS);
        }
    }
    let lost = tags(&data)[4].1.clone();
    data[lost.start + 20..lost.end - SIZE_BYTES].fill(0xFF);
    let (new, kinds) = repaired(&data);
    assert!(kinds.contains(&ChangeKind::Removed), "{kinds:?}");
    assert!(new.len() < 2 * data.len(), "{} of {}", new.len(), data.len());
    let (_, last) = tags(&new).pop().unwrap();
    assert!(new[last.start + 7] == 0 && new[last.start + 4] == (HOURS >> 16) as u8);
    assert_eq!(verdict(&new), Verdict::Intact);
}

#[test]
fn the_times_tell_how_long_frames_of_other_types_of_aac_are() {
    const LOW_DELAY: u8 = 23;
    const SAMPLES: u64 = 512;
    const RATE: u64 = 44_100;
    let mut file = lossy("aac.flv");
    let places = tag_places(&file);
    let mut count = 0;
    for place in places {
        let Some(tag) = file.get_mut(place..).filter(|tag| tag.first() == Some(&SOUND)) else {
            continue;
        };
        if tag[TAG_HEADER_BYTES + 1] == 0 {
            tag[TAG_HEADER_BYTES + 2] = LOW_DELAY << 3 | tag[TAG_HEADER_BYTES + 2] & 7;
        } else {
            set_time(tag, (count * SAMPLES * 1000 / RATE) as u32);
            count += 1;
        }
    }
    let demuxer = containers::open(&file[..], &Control::default()).unwrap();
    let samples = demuxer.tracks()[0].samples.unwrap();
    assert!(samples.abs_diff(count * SAMPLES) < count * SAMPLES / 50, "{samples}");
}

#[test]
fn frames_behind_damage_in_the_same_tag_are_judged_as_well() {
    let healthy = lossy("mp3.flv");
    let mut file = healthy[..HEADER_BYTES].to_vec();
    let sounds: Vec<_> = tags(&healthy).into_iter().filter(|(kind, _)| *kind == SOUND).collect();
    for [(_, first), (_, second)] in sounds.as_chunks().0 {
        let body = |tag: &Range<usize>| &healthy[tag.start + TAG_HEADER_BYTES..tag.end - SIZE_BYTES];
        // the second one comes without the byte that tells the format
        let both = [body(first), &body(second)[1..]].concat();
        let mut tag = healthy[first.start..][..TAG_HEADER_BYTES].to_vec();
        tag[1..4].copy_from_slice(&(both.len() as u32).to_be_bytes()[1..]);
        file.extend(tag);
        file.extend(&both);
        file.extend(((TAG_HEADER_BYTES + both.len()) as u32).to_be_bytes());
    }
    assert_eq!(verdict(&file), Verdict::Intact);
    let whole = length(&file);
    let places = tags(&file);
    // nothing behind the last one tells how long it was
    for (_, place) in &places[1..places.len() - 1] {
        let at = place.start + place.len() / 2;
        let damaged = [&file[..at + 2], &file[at..]].concat();
        let mut out = Cursor::new(Vec::new());
        let report = repair(&damaged[..], &mut out, &RepairOptions::default()).unwrap();
        assert_eq!(report.outcome, Outcome::Repaired, "{at}");
        assert_eq!(length(&out.into_inner()), whole, "{at}");
    }
}
