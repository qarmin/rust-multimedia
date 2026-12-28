//! `WavPack` with damage: every wrong byte is found, and a repair leaves all good blocks as they are.

use std::io::Cursor;

use audia::{
    AudioReader, Control, ReaderOptions,
    check::{CheckOptions, Verdict, check},
    containers, decode,
    repair::{ChangeKind, DamagedSound, Outcome, RepairOptions, repair},
};

use crate::samples::samples;

fn data_of(name: &str) -> Vec<u8> {
    let found = samples("wavpack").into_iter().find(|sample| sample.name == name);
    found.unwrap_or_else(|| panic!("no sample {name}")).data
}

fn verdict(file: &[u8]) -> Verdict {
    check(file, &CheckOptions::default()).unwrap().verdict
}

/// Places and lengths in bytes, and samples of all packets.
fn packets(data: &[u8]) -> Vec<(usize, usize, usize)> {
    let mut demuxer = containers::open(data, &Control::default()).unwrap();
    let mut packets = Vec::new();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        let samples = packet.duration.unwrap() as usize;
        packets.push((packet.offset as usize, packet.data.len(), samples));
    }
    packets
}

fn sound(data: &[u8]) -> Vec<i32> {
    decode::<i32>(data, &ReaderOptions::default()).unwrap().samples
}

fn repaired(data: &[u8], damaged_sound: DamagedSound) -> (Vec<u8>, Vec<ChangeKind>) {
    let mut out = Cursor::new(Vec::new());
    let options = RepairOptions {
        damaged_sound,
        ..RepairOptions::default()
    };
    let report = repair(data, &mut out, &options).unwrap();
    assert!(report.outcome.is_written(), "{report:?}");
    if damaged_sound != DamagedSound::Keep {
        assert_eq!(report.outcome, Outcome::Repaired, "{report:?}");
    }
    let kinds = report.changes.listed().iter().map(|change| change.kind).collect();
    (out.into_inner(), kinds)
}

#[test]
fn every_wrong_byte_of_a_block_with_a_checksum_is_found() {
    for name in ["hybrid.wv", "hybrid_12_bits.wv"] {
        let data = data_of(name);
        for position in 0..data.len() {
            let mut damaged = data.clone();
            damaged[position] ^= 0x10;
            let found = check(&*damaged, &CheckOptions::default());
            let is_found = found.is_ok_and(|report| report.verdict != Verdict::Intact);
            assert!(is_found, "{name}: byte {position}");
        }
    }
}

#[test]
fn wrong_sound_is_found_without_a_checksum_of_the_block() {
    for name in ["stereo.wv", "surround.wv", "float.wv", "mono_u8.wv"] {
        let mut damaged = data_of(name);
        let &(offset, len, _) = packets(&damaged).last().unwrap();
        damaged[offset + len / 2] ^= 4;
        assert_eq!(verdict(&damaged), Verdict::Damaged, "{name}");
    }
}

#[test]
fn missing_parts_are_found() {
    let data = data_of("stereo.wv");
    let (offset, len, _) = packets(&data)[4];
    let without_block = [&data[..offset], &data[offset + len..]].concat();
    assert_eq!(verdict(&without_block), Verdict::Damaged);
    assert_eq!(packets(&without_block).len(), 8);

    let without_bytes = [&data[..offset + 100], &data[offset + 200..]].concat();
    assert_eq!(verdict(&without_bytes), Verdict::Damaged);
    assert_eq!(packets(&without_bytes).len(), 8);

    for name in ["stereo.wv", "surround.wv", "hybrid.wv"] {
        let data = data_of(name);
        for end in [data.len() - 1, data.len() / 2, data.len() / 5] {
            assert_eq!(verdict(&data[..end]), Verdict::Damaged, "{name} up to {end}");
        }
    }
    let end_of_block = packets(&data)[7].0;
    assert_eq!(verdict(&data[..end_of_block]), Verdict::Damaged);
}

#[test]
fn a_damaged_packet_keeps_its_good_start() {
    let mut kept = 0;
    for name in ["stereo.wv", "float.wv", "mono_u8.wv", "hybrid.wv", "hybrid_12_bits.wv"] {
        let data = data_of(name);
        let reader = AudioReader::new(&*data, &ReaderOptions::default()).unwrap();
        let channels = usize::from(reader.track().channels.count());
        let packets = packets(&data);
        for (index, &(offset, len, samples)) in packets.iter().enumerate() {
            let mut damaged = data.clone();
            damaged[offset + len / 2] ^= 0x55;
            let start = channels * packets[..index].iter().map(|packet| packet.2).sum::<usize>();
            let lost = start..start + channels * samples;

            let (new, changes) = repaired(&damaged, DamagedSound::Silence);
            assert_eq!(changes.len(), 1, "{name}: {index}");
            let expected = sound(&data);
            let mut read = expected.clone();
            read[lost.clone()].fill(0);
            assert!(sound(&damaged) == read, "{name}: {index} without a repair");
            let new = sound(&new);
            assert_eq!(new.len(), expected.len(), "{name}: {index}");
            assert!(new[..start] == expected[..start], "{name}: {index}");
            assert!(new[lost.end..] == expected[lost.end..], "{name}: {index}");
            let count_same = |sound: &[i32]| {
                let pairs = sound.iter().zip(&expected);
                pairs.filter(|(new, old)| new == old).count()
            };
            kept += count_same(&new) - count_same(&read);

            let (new, changes) = repaired(&damaged, DamagedSound::Remove);
            assert_eq!(changes.len(), 1, "{name}: {index}");
            let new = sound(&new);
            assert!(new[..start] == expected[..start], "{name}: {index} removed");
            let behind = &expected[lost.end..];
            assert!(new.ends_with(behind), "{name}: {index} removed");
        }
    }
    // Most packets of the samples are too short to see how far they are good.
    assert!(kept > 5000, "{kept} samples kept");
}

#[test]
fn missing_blocks_become_silent_and_foreign_bytes_go() {
    let data = data_of("stereo.wv");
    let packets = packets(&data);
    let (offset, len, samples) = packets[4];
    let without_block = [&data[..offset], &data[offset + len..]].concat();
    let (new, changes) = repaired(&without_block, DamagedSound::Silence);
    assert_eq!(changes, [ChangeKind::Silenced]);
    let mut expected = sound(&data);
    let start = 2 * 4 * samples;
    expected[start..start + 2 * samples].fill(0);
    assert!(sound(&new) == expected, "a missing block");

    let with_text = [&data[..offset], b"foreign", &data[offset..]].concat();
    let (new, changes) = repaired(&with_text, DamagedSound::Silence);
    assert_eq!(changes, [ChangeKind::ForeignBytesRemoved]);
    assert!(new == data);

    let cut = &data[..packets[7].0 + 50];
    let (new, _) = repaired(cut, DamagedSound::Silence);
    assert!(sound(&new) == sound(&data)[..2 * 7 * samples], "a cut file");
}

#[test]
fn a_file_that_ends_in_a_packet_keeps_the_start_of_it() {
    for name in ["stereo.wv", "mono_u8.wv", "hybrid.wv", "hybrid_12_bits.wv"] {
        let data = data_of(name);
        let packets = packets(&data);
        let expected = sound(&data);
        let channels = expected.len() / packets.iter().map(|packet| packet.2).sum::<usize>();
        let (offset, len, _) = packets[packets.len() - 2];
        let start = channels
            * packets[..packets.len() - 2]
                .iter()
                .map(|packet| packet.2)
                .sum::<usize>();
        let mut last_len = 0;
        for share in [2, 4, 7] {
            let cut = &data[..offset + len * share / 8];
            let (new, _) = repaired(cut, DamagedSound::Silence);
            assert_eq!(verdict(&new), Verdict::Intact, "{name}: {share}");
            let new = sound(&new);
            assert!(expected.starts_with(&new), "{name}: {share}");
            assert!(new.len() >= start && new.len() >= last_len, "{name}: {share}");
            last_len = new.len();
        }
        assert!(last_len > start, "{name}");
    }
}

#[test]
fn a_file_without_its_start_begins_with_the_next_packet() {
    for name in ["stereo.wv", "float.wv", "hybrid.wv"] {
        let data = data_of(name);
        let (offset, _, samples) = packets(&data)[1];
        let (new, changes) = repaired(&data[50..], DamagedSound::Silence);
        assert_eq!(changes[0], ChangeKind::ForeignBytesRemoved, "{name}");
        let channels = sound(&data).len() / packets(&data).iter().map(|packet| packet.2).sum::<usize>();
        assert!(sound(&new) == sound(&data)[channels * samples..], "{name}");
        assert_eq!(new.len(), data.len() - offset, "{name}");
    }
}

#[test]
fn damaged_sound_can_be_kept() {
    let mut data = data_of("stereo.wv");
    let (offset, len, _) = packets(&data)[2];
    data[offset + len / 2] ^= 0x55;
    let (new, changes) = repaired(&data, DamagedSound::Keep);
    assert_eq!(changes, [ChangeKind::Kept]);
    assert!(new == data);
}

#[test]
fn a_wrong_bit_is_put_right_by_the_checksum_of_its_block() {
    for name in ["hybrid.wv", "hybrid_12_bits.wv"] {
        let data = data_of(name);
        for (index, &(offset, len, _)) in packets(&data).iter().enumerate() {
            for place in [40, len / 3, len / 2, len - 20, len - 1] {
                for bit in 0..8 {
                    let mut damaged = data.clone();
                    damaged[offset + place] ^= 1 << bit;
                    let (new, changes) = repaired(&damaged, DamagedSound::Silence);
                    assert_eq!(changes, [ChangeKind::ByteCorrected], "{name}: {index}, {place}, {bit}");
                    assert!(new == data, "{name}: {index}, {place}, {bit}");
                }
            }
        }
    }
}

#[test]
fn damaged_dsd_is_unsupported_and_no_error() {
    const FLAGS_AT: usize = 24;
    const DSD: u32 = 1 << 31;
    let mut data = data_of("stereo.wv");
    let flags = u32::from_le_bytes(data[FLAGS_AT..][..4].try_into().unwrap());
    data[FLAGS_AT..][..4].copy_from_slice(&(flags | DSD).to_le_bytes());
    for file in [
        data.as_slice(),
        &data[..data.len() / 2],
        &[&data[..], b"foreign"].concat(),
    ] {
        let report = repair(file, &mut Cursor::new(Vec::new()), &RepairOptions::default()).unwrap();
        assert!(matches!(report.outcome, Outcome::Unsupported(_)), "{report:?}");
    }
}
