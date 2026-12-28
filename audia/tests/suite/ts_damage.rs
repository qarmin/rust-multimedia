//! Damage of the packets of MPEG-TS.

use std::io::Cursor;

use audia::{
    Control, ReaderOptions,
    check::{CheckOptions, Verdict, check},
    containers, decode,
    repair::{DamagedSound, Outcome, RepairOptions, repair},
};

use crate::samples::samples;

const PACKET_BYTES: usize = 188;

fn file(name: &str) -> Vec<u8> {
    let found = samples("mpegts").into_iter().find(|sample| sample.name == name);
    found.unwrap().data
}

fn verdict(data: &[u8]) -> Verdict {
    check(data, &CheckOptions::default()).unwrap().verdict
}

fn packets(data: &[u8]) -> Vec<u64> {
    let mut demuxer = containers::open(data, &Control::default()).unwrap();
    let mut places = Vec::new();
    loop {
        match demuxer.next_packet() {
            Ok(Some(packet)) => places.push(packet.offset),
            Ok(None) => break,
            Err(error) => assert!(error.is_damage()),
        }
    }
    places
}

#[test]
fn places_are_those_of_the_file() {
    let data = file("aac.ts");
    for place in packets(&data) {
        assert_eq!(data[place as usize], 0xff, "byte {place}");
    }
}

#[test]
fn joined_files_are_intact() {
    let data = file("aac.ts");
    let twice = [&data[..], &data].concat();
    assert_eq!(verdict(&twice), Verdict::Intact);
    assert_eq!(packets(&twice).len(), 2 * packets(&data).len());
}

#[test]
fn missing_and_broken_packets_are_found() {
    let data = file("aac.ts");
    let middle = packets(&data)[5] as usize / PACKET_BYTES * PACKET_BYTES;
    let missing = [&data[..middle], &data[middle + PACKET_BYTES..]].concat();
    let moved = [&data[..middle + 20], &data[middle + 70..]].concat();
    for damaged in [&missing, &moved, &data[..data.len() - 50].to_vec()] {
        assert_eq!(verdict(damaged), Verdict::Damaged);
        assert!(packets(damaged).len() + 3 >= packets(&data).len());
    }
}

#[test]
fn lost_frames_of_latm_are_seen_by_their_times() {
    let found = samples("mpegts_latm");
    let sample = found.iter().find(|sample| sample.name == "many_units.ts").unwrap();
    let track = |data: &[u8]| containers::open(data, &Control::default()).unwrap().tracks()[0].samples;
    let places = packets(&sample.data);
    let middle = places[places.len() / 2] as usize / PACKET_BYTES * PACKET_BYTES;
    let missing = [&sample.data[..middle], &sample.data[middle + 4 * PACKET_BYTES..]].concat();
    assert_eq!(verdict(&missing), Verdict::Damaged);
    assert_eq!(track(&missing), track(&sample.data));
}

fn repaired_with(data: &[u8], damaged_sound: DamagedSound) -> Vec<u8> {
    let options = RepairOptions {
        damaged_sound,
        ..RepairOptions::default()
    };
    let mut out = Cursor::new(Vec::new());
    let report = repair(data, &mut out, &options).unwrap();
    assert_eq!(report.outcome, Outcome::Repaired, "{report:?}");
    out.into_inner()
}

fn sounds(data: &[u8]) -> Vec<Vec<u8>> {
    let mut demuxer = containers::open(data, &Control::default()).unwrap();
    let mut sounds = Vec::new();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        sounds.push(packet.data.into_owned());
    }
    sounds
}

/// A stream in units of one packet each, with a picture between them that has a stream of its own.
fn with_units_and_pictures(count: usize) -> Vec<u8> {
    const FRAME_TIME: f64 = 90_000.0 * 1024.0 / 48_000.0;
    const PICTURE: u8 = 0x07;
    let data = file("aac.ts");
    let frames = sounds(&data);
    let mut table = data[2 * PACKET_BYTES..3 * PACKET_BYTES].to_vec();
    // Another entry behind that of the sound, whose length grows by 5; nobody compares the checksum.
    table[7] += 5;
    table.splice(22..22, [0x1b, 0xe0 | 1, PICTURE, 0xf0, 0]);
    table.truncate(PACKET_BYTES);
    let mut new = [&data[..2 * PACKET_BYTES], &table].concat();
    let mut counter = 0;
    for (index, frame) in frames.iter().cycle().take(count).enumerate() {
        let mut picture = [0xff; PACKET_BYTES];
        picture[..5].copy_from_slice(&[0x47, 1, PICTURE, 0x10 | index as u8 & 15, index as u8]);
        new.extend(picture);
        let time = (index as f64 * FRAME_TIME) as u32 + 90_000;
        let time = [
            0x21 | (time >> 30 << 1) as u8,
            (time >> 22) as u8,
            (time >> 14) as u8 | 1,
            (time >> 7) as u8,
            (time << 1) as u8 | 1,
        ];
        let size = (frame.len() + 8) as u16;
        let header = [&[0, 0, 1, 0xc0], &size.to_be_bytes()[..], &[0x80, 0x80, 5], &time].concat();
        for (part, bytes) in [header, frame.clone()].concat().chunks(PACKET_BYTES - 6).enumerate() {
            let start = if part == 0 { 0x41 } else { 1 };
            let filler = PACKET_BYTES - 5 - bytes.len();
            new.extend([0x47, start, 0, 0x30 | counter, filler as u8, 0]);
            new.extend(vec![0xff; filler - 1]);
            new.extend(bytes);
            counter = (counter + 1) & 15;
        }
    }
    new
}

fn pictures(data: &[u8]) -> Vec<(usize, u8)> {
    let packets = data.chunks(PACKET_BYTES).enumerate();
    packets
        .filter(|(_, packet)| packet[1..3] == [1, 7])
        .map(|(index, packet)| (index, packet[4]))
        .collect()
}

#[test]
fn lost_sound_is_as_long_as_the_times_of_the_units_tell() {
    const COUNT: usize = 40;
    let data = with_units_and_pictures(COUNT);
    assert_eq!(verdict(&data), Verdict::Intact);
    let frames = sounds(&data);
    assert_eq!(frames.len(), COUNT);
    let starts = packets(&data);
    // From the middle of the 11th frame to the middle of the 18th.
    let place = |index: usize| starts[index] as usize / PACKET_BYTES * PACKET_BYTES + PACKET_BYTES;
    let missing = [&data[..place(10)], &data[place(17)..]].concat();
    assert_eq!(verdict(&missing), Verdict::Damaged);
    // Next to pictures sound is never removed.
    for wanted in [DamagedSound::Silence, DamagedSound::Remove] {
        let new = repaired_with(&missing, wanted);
        let found = sounds(&new);
        assert_eq!(found.len(), COUNT);
        assert_eq!(found[..10], frames[..10]);
        assert_eq!(found[18..], frames[18..]);
        let (old, new) = (pictures(&missing), pictures(&new));
        assert!(
            old.iter()
                .map(|picture| picture.1)
                .eq(new.iter().map(|picture| picture.1))
        );
    }
}

#[test]
fn damaged_frames_become_silent_and_the_rest_stays() {
    for name in ["aac.ts", "mp3.ts", "ac3.m2ts"] {
        let mut data = file(name);
        let frames = sounds(&data);
        let place = packets(&data)[2] as usize;
        data[place + 8..place + 24].fill(0xff);
        if verdict(&data) == Verdict::Intact {
            continue;
        }
        let new = repaired_with(&data, DamagedSound::Silence);
        let found = sounds(&new);
        assert_eq!(found.len(), frames.len(), "{name}");
        assert_eq!(found[..2], frames[..2], "{name}");
        assert_ne!(found[2], frames[2], "{name}");
        if name != "mp3.ts" {
            assert_eq!(found[3..], frames[3..], "{name}");
            let removed = sounds(&repaired_with(&data, DamagedSound::Remove));
            assert_eq!(removed, [&frames[..2], &frames[3..]].concat(), "{name}");
        }
    }
}

#[test]
fn a_repair_puts_tables_in_front_of_a_recording() {
    const FRAMES: usize = 40;
    const TABLES: usize = 3 * PACKET_BYTES;
    let data = with_units_and_pictures(FRAMES);
    let (tables, packets) = data.split_at(TABLES);
    let (early, late) = packets.split_at(packets.len() / PACKET_BYTES / 2 * PACKET_BYTES);
    let mut recording = [early, tables, late].concat();
    assert_eq!(verdict(&recording), Verdict::Intact);
    assert_eq!(sounds(&recording), sounds(&data));
    let end = recording.len() - PACKET_BYTES;
    recording[end..].fill(0);
    assert_eq!(verdict(&recording), Verdict::Damaged);
    let new = repaired_with(&recording, DamagedSound::Silence);
    // The first one tells about services, which nobody needs.
    assert_eq!(new[..TABLES - PACKET_BYTES], tables[PACKET_BYTES..]);
    assert_eq!(pictures(&new).len(), FRAMES);
    let sounds_of_new = sounds(&new);
    assert_eq!(sounds_of_new[..FRAMES - 1], sounds(&data)[..FRAMES - 1]);
}

#[test]
fn lost_packets_with_headers_become_silent() {
    for sample in samples("mpegts_opus").into_iter().chain(samples("mpegts_latm")) {
        let name = &sample.name;
        let data = &sample.data;
        let length = |data: &[u8]| containers::open(data, &Control::default()).unwrap().tracks()[0].samples;
        let packets = sounds(data);
        // Inside of a unit in both files. The time of the next one tells what is missing.
        let place = (data.len() / PACKET_BYTES / 2 + 5) * PACKET_BYTES;
        let missing = [&data[..place], &data[place + PACKET_BYTES..]].concat();
        assert_eq!(verdict(&missing), Verdict::Damaged, "{name}");
        for wanted in [DamagedSound::Silence, DamagedSound::Remove] {
            let new = repaired_with(&missing, wanted);
            assert_eq!(verdict(&new), Verdict::Intact, "{name}");
            let found = sounds(&new);
            assert_eq!(found[0], packets[0], "{name}");
            assert!(found.len() <= packets.len(), "{name}");
            let kept = found.iter().filter(|packet| packets.contains(packet)).count();
            assert!(kept * 2 > packets.len(), "{name}: {kept} of {}", packets.len());
            if wanted == DamagedSound::Silence {
                assert_eq!(length(&new), length(&missing), "{name}");
            }
        }
    }
}

#[test]
fn loss_in_front_of_repeated_tables_is_found_by_the_times() {
    const COUNT: usize = 40;
    let data = with_units_and_pictures(COUNT);
    let starts = packets(&data);
    let place = |index: usize| (starts[index] as usize / PACKET_BYTES - 1) * PACKET_BYTES;
    let tables = &data[..3 * PACKET_BYTES];
    let repeated = [&data[..place(17)], tables, &data[place(17)..]].concat();
    assert_eq!(verdict(&repeated), Verdict::Intact);
    let missing = [&data[..place(10)], tables, &data[place(17)..]].concat();
    assert_eq!(verdict(&missing), Verdict::Damaged);
    let found = sounds(&repaired_with(&missing, DamagedSound::Silence));
    assert_eq!(found.len(), COUNT);
    assert_eq!(found[17..], sounds(&data)[17..]);
}

/// The first program is one of pictures, whose table never comes.
#[test]
fn a_later_program_may_have_the_sound() {
    const SECTION_LENGTH: usize = 7;
    const PROGRAMS: usize = 13;
    const OTHER_PROGRAM: [u8; 4] = [0, 9, 0xe3, 0x33];
    let data = file("aac.ts");
    let mut changed = data.clone();
    for packet in changed.as_chunks_mut::<PACKET_BYTES>().0 {
        if packet[1].trailing_zeros() >= 5 && packet[2] == 0 {
            packet.copy_within(
                PROGRAMS..PACKET_BYTES - OTHER_PROGRAM.len(),
                PROGRAMS + OTHER_PROGRAM.len(),
            );
            packet[PROGRAMS..][..OTHER_PROGRAM.len()].copy_from_slice(&OTHER_PROGRAM);
            packet[SECTION_LENGTH] += OTHER_PROGRAM.len() as u8;
        }
    }
    assert_ne!(changed, data);
    assert_eq!(verdict(&changed), Verdict::Intact);
    assert_eq!(packets(&changed), packets(&data));
}

/// Silence of the same length goes into all packets that a frame lies in, and pictures and times stay where they are.
#[test]
fn damaged_frames_of_program_streams_become_silent() {
    const WRONG: std::ops::Range<usize> = 40..46;
    let found = samples("mpegps").into_iter().find(|sample| sample.name == "ac3.vob");
    let data = found.unwrap().data;
    let options = RepairOptions::default();
    let mut frames = Vec::new();
    let mut demuxer = containers::open(&*data, &Control::default()).unwrap();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        frames.push((packet.offset as usize, packet.data.into_owned()));
    }
    let mut count = 0;
    for (index, (place, frame)) in frames.iter().enumerate() {
        // Others go on in the next packet before the damage.
        if data.get(place + WRONG.start..place + WRONG.end) != frame.get(WRONG) {
            continue;
        }
        let mut damaged = data.clone();
        damaged[place + WRONG.start..place + WRONG.end].fill(0x5a);
        assert_eq!(verdict(&damaged), Verdict::Damaged, "frame {index}");
        let mut out = Cursor::new(Vec::new());
        let report = repair(&*damaged, &mut out, &options).unwrap();
        assert_eq!(report.outcome, Outcome::Repaired, "frame {index}: {report:?}");
        let new = out.into_inner();
        assert_eq!(new.len(), data.len(), "frame {index}");
        let places: Vec<_> = frames.iter().map(|(place, _)| *place as u64).collect();
        assert_eq!(packets(&new), places, "frame {index}");
        count += 1;
    }
    assert!(count > frames.len() / 2, "{count}");

    // New packs, because there are no pictures.
    let place = frames[frames.len() / 2].0;
    let missing = [&data[..place], &data[place + 100..]].concat();
    for damaged in [&data[data.len() / 5..], &missing] {
        let mut out = Cursor::new(Vec::new());
        let report = repair(damaged, &mut out, &options).unwrap();
        assert_eq!(report.outcome, Outcome::Repaired, "{report:?}");
        assert!(out.get_ref().starts_with(b"\0\0\x01\xba"));
        assert_eq!(verdict(out.get_ref()), Verdict::Intact);
    }
}

fn pcm_of(data: &[u8]) -> Vec<u8> {
    let mut demuxer = containers::open(data, &Control::default()).unwrap();
    let mut sound = Vec::new();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        sound.extend_from_slice(&packet.data);
    }
    sound
}

/// Only the times of later packets tell how much is missing.
#[test]
fn lost_pcm_of_program_streams_becomes_silence() {
    const PACK_BYTES: usize = 2048;
    let found = samples("mpegps_pcm").into_iter().chain(samples("mpegps_music"));
    for sample in found.filter(|sample| sample.text("codec") != "mlp") {
        let data = sample.data;
        let sound = pcm_of(&data);
        let zeros = |place: usize, len: usize| {
            let mut damaged = data.clone();
            damaged[place..place + len].fill(0);
            damaged
        };
        let missing = |place: usize, len: usize| [&data[..place], &data[place + len..]].concat();
        for (what, damaged) in [
            ("a wrong pack", zeros(6 * PACK_BYTES, 100)),
            ("part of a pack", missing(6 * PACK_BYTES + 1003, 200)),
            ("parts of three packs", missing(6 * PACK_BYTES + 1003, 5001)),
        ] {
            assert_eq!(verdict(&damaged), Verdict::Damaged, "{}: {what}", sample.name);
            let mut out = Cursor::new(Vec::new());
            let report = repair(&*damaged, &mut out, &RepairOptions::default()).unwrap();
            assert_eq!(report.outcome, Outcome::Repaired, "{}: {what}, {report:?}", sample.name);
            for new in [pcm_of(&damaged), pcm_of(out.get_ref())] {
                let off = new.len().abs_diff(sound.len());
                assert!(off <= 24, "{}: {what}, {off} bytes", sample.name);
                assert_eq!(new[..8000], sound[..8000], "{}: {what}", sample.name);
                let end = 8000.min(new.len() / 3);
                assert_eq!(
                    new[new.len() - end..],
                    sound[sound.len() - end..],
                    "{}: {what}",
                    sample.name
                );
            }
        }
        let mut out = Cursor::new(Vec::new());
        let report = repair(&data[..data.len() / 2 + 77], &mut out, &RepairOptions::default()).unwrap();
        assert_eq!(report.outcome, Outcome::Repaired, "{}: {report:?}", sample.name);
        let new = pcm_of(out.get_ref());
        assert_eq!(new[..], sound[..new.len()], "{}", sample.name);
        assert!(new.len() + PACK_BYTES > sound.len() / 2 - PACK_BYTES, "{}", sample.name);
    }
}

/// Pictures keep their packets, and so do both streams of sound.
#[test]
fn whole_packets_of_several_streams_are_kept() {
    let found = samples("labels").into_iter().find(|sample| sample.name == "two.vob");
    let data = found.unwrap().data.repeat(4);
    let place = data.len() / 2 + 300;
    let garbage = [&data[..place], &[0x5a; 700], &data[place..]].concat();
    let missing = [&data[..place], &data[place + 2500..]].concat();
    for damaged in [&garbage, &missing, &data[..place].to_vec()] {
        assert_eq!(verdict(damaged), Verdict::Damaged);
        let mut out = Cursor::new(Vec::new());
        let report = repair(&**damaged, &mut out, &RepairOptions::default()).unwrap();
        assert!(report.outcome.is_written(), "{report:?}");
        let demuxer = containers::open(&out.get_ref()[..], &Control::default()).unwrap();
        assert_eq!(demuxer.tracks().len(), 2);
    }
}

#[test]
fn lost_pcm_becomes_silence() {
    let whole = |data: &[u8]| decode::<f32>(data, &ReaderOptions::default()).unwrap().samples;
    for sample in samples("mpegts_pcm") {
        let name = &sample.name;
        let data = sample.data;
        let sound = whole(&data);
        let stride = if name.ends_with(".m2ts") { 192 } else { 188 };
        let place = data.len() / stride / 2 * stride;
        let missing = [&data[..place], &data[place + stride..]].concat();
        assert_eq!(verdict(&missing), Verdict::Damaged, "{name}");
        let new = repaired_with(&missing, DamagedSound::Silence);
        assert_eq!(verdict(&new), Verdict::Intact, "{name}");
        let found = whole(&new);
        assert_eq!(found.len(), sound.len(), "{name}");
        let wrong = found
            .iter()
            .zip(&sound)
            .filter(|(new, old)| new.to_bits() != old.to_bits());
        // One packet lies in one frame, or in the ends of two.
        assert!(wrong.clone().count() <= sound.len() / 5, "{name}");
        assert!(
            wrong.clone().count() > 0 && wrong.clone().all(|(new, _)| *new == 0.0),
            "{name}"
        );
        let shorter = whole(&repaired_with(&missing, DamagedSound::Remove));
        assert!(
            shorter.len() < sound.len() && shorter.len() * 5 >= sound.len() * 4,
            "{name}"
        );
    }
}
