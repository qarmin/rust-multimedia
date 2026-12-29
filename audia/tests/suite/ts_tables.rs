//! MPEG transport streams whose tables are missing or wrong, as receivers write them.

use std::io::Cursor;

use audia::{
    ErrorKind, ReaderOptions, StreamSource,
    check::{CheckOptions, Verdict, check},
    cut::{CutOptions, cut},
    decode, overview, probe,
    repair::{Outcome, RepairOptions, repair},
    tags::TagOptions,
};

use crate::samples::samples;

const PACKET_BYTES: usize = 188;
const TABLES: usize = 3;
/// Of the first stream in the table of the streams.
const ENTRY: usize = 17;

fn file(directory: &str, name: &str) -> Vec<u8> {
    let sample = samples(directory).into_iter().find(|sample| sample.name == name);
    sample.unwrap().data
}

fn sound(data: &[u8]) -> Vec<f32> {
    decode(data, &ReaderOptions::default()).unwrap().samples
}

fn verdict(data: &[u8]) -> Verdict {
    check(data, &CheckOptions::default()).unwrap().verdict
}

fn table_of_streams(data: &mut [u8]) -> &mut [u8] {
    &mut data[2 * PACKET_BYTES..3 * PACKET_BYTES]
}

#[test]
fn sound_is_found_without_tables() {
    for (directory, name, stride) in [
        ("mpegts", "aac.ts", 188),
        ("mpegts", "mp3.ts", 188),
        ("mpegts", "ac3.m2ts", 192),
        ("mpegts_latm", "many_units.ts", 188),
    ] {
        let data = file(directory, name);
        let bare = &data[TABLES * stride..];
        assert_eq!(verdict(bare), Verdict::Intact, "{name}");
        let all = sound(&data);
        assert_eq!(sound(bare), all, "{name}");
        let tracks = |data: &[u8]| probe(data, &audia::Control::default()).unwrap().tracks;
        assert_eq!(tracks(bare)[0].codec, tracks(&data)[0].codec, "{name}");
        assert!(overview(bare, &TagOptions::default()).is_ok(), "{name}");

        let mut part = Cursor::new(Vec::new());
        cut(bare, &mut part, &CutOptions::default()).unwrap();
        assert_eq!(sound(part.get_ref()), all, "{name}");

        let mut damaged = bare.to_vec();
        let middle = damaged.len() / 2 / stride * stride;
        damaged[middle + 60..middle + 120].fill(0x55);
        if verdict(&damaged) == Verdict::Damaged {
            let mut new = Cursor::new(Vec::new());
            let report = repair(&*damaged, &mut new, &RepairOptions::default()).unwrap();
            assert_eq!(report.outcome, Outcome::Repaired, "{name}");
            assert_eq!(sound(new.get_ref()).len(), all.len(), "{name}");
        }
    }
}

#[test]
fn pictures_without_tables_are_no_sound() {
    let mut data = file("mpegts", "mp3.ts")[TABLES * PACKET_BYTES..].repeat(3);
    for packet in data.chunks_mut(PACKET_BYTES) {
        // Another kind of stream in the header of every unit.
        let unit = packet.windows(4).position(|bytes| bytes == [0, 0, 1, 0xc0]);
        if let Some(place) = unit.filter(|_| packet[1] & 0x40 != 0) {
            packet[place + 3] = 0xe0;
        }
    }
    let error = decode::<f32>(&*data, &ReaderOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert_eq!(verdict(&data), Verdict::Unsupported);
}

#[test]
fn the_frames_know_the_codec_better_than_the_table() {
    const MPEG: u8 = 0x03;
    const ADTS: u8 = 0x0f;
    for (name, right, wrong) in [("aac.ts", ADTS, MPEG), ("mp3.ts", MPEG, ADTS)] {
        let data = file("mpegts", name);
        let mut changed = data.clone();
        let kind = &mut table_of_streams(&mut changed)[ENTRY];
        assert_eq!(*kind, right);
        *kind = wrong;
        assert_eq!(verdict(&changed), Verdict::Intact, "{name}");
        assert_eq!(sound(&changed), sound(&data), "{name}");
    }
}

#[test]
fn private_data_like_a_header_are_no_damaged_sound() {
    const PRIVATE: u8 = 0x06;
    const START_OF_FLAC: [u8; 4] = [0xff, 0xf8, 0xc9, 0x18];
    let mut data = file("mpegts", "mp3.ts");
    let table = table_of_streams(&mut data);
    table[ENTRY] = PRIVATE;
    let pid = [table[ENTRY + 1] & 0x1f, table[ENTRY + 2]];
    for packet in data.chunks_mut(PACKET_BYTES) {
        if [packet[1] & 0x1f, packet[2]] != pid {
            continue;
        }
        let has_adaptation = packet[3] & 0x20 != 0;
        let body = if has_adaptation { 5 + usize::from(packet[4]) } else { 4 };
        if packet[1] & 0x40 == 0 {
            packet[body..].fill(0x55);
        } else {
            let sound = body + 9 + usize::from(packet[body + 8]);
            packet[sound..].fill(0x55);
            packet[sound..sound + START_OF_FLAC.len()].copy_from_slice(&START_OF_FLAC);
        }
    }
    assert_eq!(verdict(&data), Verdict::Unsupported);
    let live = StreamSource::new(Cursor::new(data));
    let error = decode::<f32>(live, &ReaderOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
}

#[test]
fn a_stream_without_packets_gives_way_to_the_next_one() {
    const ABSENT: [u8; 5] = [0x0f, 0xe1, 0x77, 0xf0, 0];
    let data = file("mpegts", "aac.ts");
    let mut changed = data.clone();
    let table = table_of_streams(&mut changed);
    table[7] += ABSENT.len() as u8;
    table[ENTRY..].rotate_right(ABSENT.len());
    table[ENTRY..ENTRY + ABSENT.len()].copy_from_slice(&ABSENT);
    assert_eq!(verdict(&changed), Verdict::Intact);
    assert_eq!(sound(&changed), sound(&data));

    let only_absent = &changed[..TABLES * PACKET_BYTES].repeat(3);
    assert_eq!(verdict(only_absent), Verdict::Unsupported);
}

#[test]
fn the_end_of_a_packet_in_front_does_no_harm() {
    let data = file("mpegts", "aac.ts");
    for bytes in [1, 57, 187] {
        let recording = [&data[data.len() - bytes..], &data].concat();
        assert_eq!(verdict(&recording), Verdict::Intact, "{bytes}");
        assert_eq!(sound(&recording), sound(&data), "{bytes}");
    }
}
