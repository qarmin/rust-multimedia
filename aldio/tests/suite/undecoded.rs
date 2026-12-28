//! TTA and DTS, whose sound is not decoded: length, tags, hashes and damage of the structure.

use std::{io::Cursor, time::Duration};

use aldio::{
    Control, ReaderOptions,
    check::{CheckOptions, Report, Verdict, check},
    containers,
    cut::{CutOptions, cut},
    hash, probe,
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

fn repaired(data: &[u8], options: &RepairOptions) -> (Vec<u8>, Vec<ChangeKind>) {
    let mut file = Cursor::new(Vec::new());
    let report = repair(data, &mut file, options).unwrap();
    assert_eq!(report.outcome, Outcome::Repaired);
    let kinds = report.changes.listed().iter().map(|change| change.kind).collect();
    (file.into_inner(), kinds)
}

fn length(data: &[u8]) -> u64 {
    probe(data, &Control::default()).unwrap().tracks[0].samples.unwrap()
}

#[test]
fn good_frames_of_tta_are_saved() {
    let data = data_of("mono.tta");
    let all = packets(&data);
    let options = RepairOptions::default();
    // One wrong frame is left out, the others stay byte for byte.
    let mut damaged = data.clone();
    damaged[all[1].0 + 50] ^= 1;
    let (file, kinds) = repaired(&damaged, &options);
    assert_eq!(kinds, [ChangeKind::Removed]);
    let left = packets(&file);
    assert_eq!(left.len(), 2);
    for (new, old) in left.iter().zip([all[0], all[2]]) {
        assert_eq!(file[new.0..][..new.1], data[old.0..][..old.1]);
    }
    assert!(length(&file) < length(&data));
    // Missing bytes move everything behind them.
    let mut shorter = data.clone();
    shorter.drain(all[0].0 + 100..all[0].0 + 110);
    let (file, _) = repaired(&shorter, &options);
    assert_eq!(packets(&file).len(), 2);
    let (file, _) = repaired(&data[..data.len() - 1], &options);
    assert_eq!(packets(&file).len(), 2);
}

#[test]
fn a_wrong_header_or_table_of_tta_costs_nothing() {
    let data = data_of("mono.tta");
    let first = packets(&data)[0].0;
    // The number of samples and the sizes of the first two frames.
    for (place, expected) in [
        (14, ChangeKind::ByteCorrected),
        (22, ChangeKind::TablesRewritten),
        (27, ChangeKind::TablesRewritten),
        (first - 1, ChangeKind::TablesRewritten),
    ] {
        let mut damaged = data.clone();
        damaged[place] ^= 4;
        let (file, kinds) = repaired(&damaged, &RepairOptions::default());
        assert_eq!(kinds, [expected], "byte {place}");
        assert!(file == data, "byte {place}");
    }
}

#[test]
fn a_part_of_tta_has_whole_frames() {
    let data = data_of("mono.tta");
    let all = packets(&data);
    let rate = probe(&*data, &Control::default()).unwrap().tracks[0].sample_rate;
    let frame = u64::from(rate) * 256 / 245;
    let options = CutOptions {
        start: Duration::from_secs_f64((frame + 10) as f64 / f64::from(rate)),
        end: Some(Duration::from_secs_f64((2 * frame - 10) as f64 / f64::from(rate))),
        ..CutOptions::default()
    };
    let mut file = Cursor::new(Vec::new());
    let part = cut(&*data, &mut file, &options).unwrap();
    let file = file.into_inner();
    assert_eq!((part.start, part.end, part.packets), (frame, 2 * frame, 1));
    assert!(!part.is_exact());
    assert_eq!(length(&file), frame);
    let place = packets(&file)[0];
    assert_eq!(file[place.0..][..place.1], data[all[1].0..][..all[1].1]);
    assert_eq!(checked(&file).verdict, Verdict::Unsupported);
}

#[test]
fn frames_of_dts_are_counted() {
    let data = data_of("surround.dts");
    let info = probe(&*data, &Control::default()).unwrap();
    let track = &info.tracks[0];
    assert_eq!(info.format.to_string(), "dts");
    assert_eq!(track.codec.to_string(), "dts");
    assert_eq!(
        (track.sample_rate, track.channels.to_string().as_str()),
        (48_000, "5.1")
    );
    let all = packets(&data);
    assert_eq!(track.samples, Some(512 * all.len() as u64));
    assert_eq!(all.iter().map(|(_, bytes)| bytes).sum::<usize>(), data.len());
    assert_eq!(checked(&data).verdict, Verdict::Unsupported);
}

#[test]
fn damage_between_frames_of_dts_is_found() {
    let data = data_of("surround.dts");
    let all = packets(&data);
    let (third, bytes) = all[2];
    let mut damaged = data.clone();
    damaged[third] = 0;
    assert_eq!(checked(&damaged).verdict, Verdict::Damaged);
    assert_eq!(length(&damaged), length(&data));
    let mut shorter = data.clone();
    shorter.drain(third + 100..third + 200);
    assert_eq!(checked(&shorter).verdict, Verdict::Damaged);
    assert_eq!(checked(&data[..data.len() - 1]).verdict, Verdict::Damaged);
    let mut inserted = data;
    inserted.splice(third + bytes..third + bytes, *b"something else");
    assert_eq!(checked(&inserted).verdict, Verdict::Damaged);
}

#[test]
fn whole_frames_of_dts_are_saved() {
    let data = data_of("surround.dts");
    let all = packets(&data);
    let options = RepairOptions::default();
    let (place, bytes) = all[5];
    let without = [&data[..place], &data[place + bytes..]].concat();
    let mut damaged = data.clone();
    damaged[place + 1] = 0;
    assert_eq!(
        repaired(&damaged, &options),
        (without.clone(), vec![ChangeKind::Removed])
    );
    let mut shorter = data.clone();
    shorter.drain(place + 100..place + 200);
    assert_eq!(repaired(&shorter, &options), (without, vec![ChangeKind::Removed]));
    let (last, _) = all[all.len() - 1];
    let (file, kinds) = repaired(&data[..data.len() - 1], &options);
    assert_eq!((file.as_slice(), kinds), (&data[..last], vec![ChangeKind::Removed]));
}

#[test]
fn dts_with_the_other_order_of_bytes_is_read() {
    let data = data_of("surround.dts");
    let swapped = |data: &[u8]| {
        data.chunks(2)
            .flat_map(|pair| pair.iter().rev().copied())
            .collect::<Vec<u8>>()
    };
    let file = swapped(&data);
    let info = probe(&*file, &Control::default()).unwrap();
    assert_eq!(info.format.to_string(), "dts");
    assert_eq!(info.tracks, probe(&*data, &Control::default()).unwrap().tracks);
    let all = packets(&data);
    assert_eq!(packets(&file), all);
    assert_eq!(checked(&file).verdict, Verdict::Unsupported);
    let (place, bytes) = all[5];
    let mut damaged = file;
    damaged[place] = 0;
    // The new file has the usual order.
    let without = [&data[..place], &data[place + bytes..]].concat();
    assert_eq!(
        repaired(&damaged, &RepairOptions::default()),
        (without, vec![ChangeKind::Removed])
    );
}

#[test]
fn dts_is_cut_into_whole_frames() {
    let data = data_of("surround.dts");
    let all = packets(&data);
    let options = CutOptions {
        start: Duration::from_millis(50),
        end: Some(Duration::from_millis(100)),
        ..CutOptions::default()
    };
    let mut part = Cursor::new(Vec::new());
    let report = cut(&*data, &mut part, &options).unwrap();
    // 2400 to 4800 of the samples lie in the frames 4 to 9.
    assert_eq!((report.start, report.end, report.packets), (4 * 512, 10 * 512, 6));
    let (last, bytes) = all[9];
    assert_eq!(part.into_inner(), data[all[4].0..last + bytes]);
}

/// The packets themselves.
fn frames(data: &[u8]) -> Vec<Vec<u8>> {
    let mut demuxer = containers::open(data, &Control::default()).unwrap();
    let mut frames = Vec::new();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        frames.push(packet.data.into_owned());
    }
    frames
}

#[test]
fn dts_is_read_in_every_container() {
    let expected = frames(&data_of("dts.wav"));
    assert!(expected.len() > 10);
    for name in ["dts.wav", "dts.avi", "dts.ts", "dts.vob"] {
        let data = data_of(name);
        let track = probe(&*data, &Control::default()).unwrap().tracks.remove(0);
        assert_eq!(track.codec.to_string(), "dts", "{name}");
        assert_eq!(track.sample_rate, 48_000, "{name}");
        assert_eq!(track.samples, Some(512 * expected.len() as u64), "{name}");
        assert!(frames(&data) == expected, "{name}");
    }
}

#[test]
fn dts_is_cut_out_of_mpeg_ts_and_wav() {
    let options = CutOptions {
        start: Duration::from_millis(50),
        end: Some(Duration::from_millis(100)),
        ..CutOptions::default()
    };
    for name in ["dts.ts", "dts.wav"] {
        let data = data_of(name);
        let mut part = Cursor::new(Vec::new());
        let report = cut(&*data, &mut part, &options).unwrap();
        assert_eq!(
            (report.start, report.end, report.packets),
            (4 * 512, 10 * 512, 6),
            "{name}"
        );
        let part = part.into_inner();
        assert!(frames(&part) == frames(&data)[4..10], "{name}");
        assert_eq!(checked(&part).verdict, Verdict::Unsupported, "{name}");
    }
}

#[test]
fn a_damaged_frame_of_dts_in_wav_is_left_out() {
    let data = data_of("dts.wav");
    let (place, _) = packets(&data)[5];
    let mut damaged = data.clone();
    damaged[place + 1] = 0;
    assert_eq!(checked(&damaged).verdict, Verdict::Damaged);
    let (file, kinds) = repaired(&damaged, &RepairOptions::default());
    assert_eq!(kinds, [ChangeKind::Removed]);
    let mut expected = frames(&data);
    expected.remove(5);
    assert!(frames(&file) == expected, "the sound differs");
}

#[test]
fn extensions_of_dts_hd_stay_with_their_frames() {
    const EXTENSION_BYTES: usize = 40_088;
    /// The sync word, a long header of 32 bytes and the length.
    const HEADER: [u8; 10] = [0x64, 0x58, 0x20, 0x25, 0, 0x20, 0x3e, 0x13, 0x92, 0xe0];
    let data = data_of("surround.dts");
    let extension = [&HEADER[..], &vec![0; EXTENSION_BYTES - HEADER.len()]].concat();
    let all = packets(&data);
    let file: Vec<u8> = all
        .iter()
        .flat_map(|&(place, bytes)| [&data[place..place + bytes], &extension].concat())
        .collect();
    let info = probe(&*file, &Control::default()).unwrap();
    assert_eq!(info.format.to_string(), "dts");
    assert_eq!(info.tracks[0].samples, Some(512 * all.len() as u64));
    let found: Vec<_> = packets(&file).into_iter().map(|(_, bytes)| bytes).collect();
    let expected: Vec<_> = all.iter().map(|(_, bytes)| bytes + EXTENSION_BYTES).collect();
    assert_eq!(found, expected);
    assert_eq!(checked(&file).verdict, Verdict::Unsupported);
    assert_eq!(checked(&file[..file.len() - 1]).verdict, Verdict::Damaged);
}

/// The chunks of `.dtshd` around frames.
fn in_chunks(sound: &[u8]) -> Vec<u8> {
    let chunk = |name: &[u8; 8], content: &[u8]| [&name[..], &(content.len() as u64).to_be_bytes(), content].concat();
    [
        chunk(b"DTSHDHDR", &[0; 16]),
        chunk(b"AUPR-HDR", &[0; 24]),
        chunk(b"STRMDATA", sound),
        chunk(b"TIMECODE", &[0; 32]),
        // Holds a frame that is not to be played.
        chunk(b"BLACKOUT", &sound[..sound.len().min(512)]),
    ]
    .concat()
}

#[test]
fn dts_in_chunks_is_read() {
    let sound = data_of("surround.dts");
    let file = in_chunks(&sound);
    let info = probe(&*file, &Control::default()).unwrap();
    assert_eq!(info.format.to_string(), "dtshd");
    assert_eq!(info.tracks[0].samples, Some(512 * packets(&sound).len() as u64));
    assert!(frames(&file) == frames(&sound), "the sound differs");
    assert_eq!(checked(&file).verdict, Verdict::Unsupported);
    // One frame is enough, although the chunks behind it are no frames.
    let (place, bytes) = packets(&sound)[0];
    let short = in_chunks(&sound[place..place + bytes]);
    assert_eq!(frames(&short).len(), 1);
    assert_eq!(checked(&short).verdict, Verdict::Unsupported);
    for end in [40, 80, 150, sound.len() / 2, sound.len()] {
        assert_eq!(checked(&file[..end]).verdict, Verdict::Damaged, "{end}");
    }
}
