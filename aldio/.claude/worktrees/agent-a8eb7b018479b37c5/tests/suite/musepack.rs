//! Musepack: files with the right structure, but without sound that could be played.

use aldio::{
    Control,
    check::{CheckOptions, Verdict, check},
    containers, probe,
};

use crate::samples::samples;

const FRAME_SAMPLES: u64 = 1152;
const FILES: [&str; 2] = ["version_7.mpc", "version_8.mpc"];
/// Behind the magic: two letters, the length and the checksum of the description.
const DESCRIPTION: std::ops::Range<usize> = 7..19;

fn data_of(name: &str) -> Vec<u8> {
    let found = samples("unsupported").into_iter().find(|sample| sample.name == name);
    found.unwrap_or_else(|| panic!("no sample {name}")).data
}

fn verdict(data: &[u8]) -> Verdict {
    check(data, &CheckOptions::default()).unwrap().verdict
}

/// Time and length without what is not to be played, and the length of the data.
fn packets(data: &[u8]) -> Vec<(i64, u64, usize)> {
    let mut demuxer = containers::open(data, &Control::default()).unwrap();
    let mut packets = Vec::new();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        let samples = packet.duration.unwrap() - u64::from(packet.trim.start) - u64::from(packet.trim.end);
        packets.push((packet.time.unwrap(), samples, packet.data.len()));
    }
    packets
}

#[test]
fn the_length_is_that_of_all_packets() {
    let expected = [(19 * FRAME_SAMPLES + 100, 20), (50_000 - 700, 11)];
    for (name, (samples, count)) in FILES.into_iter().zip(expected) {
        let data = data_of(name);
        let info = probe(&*data, &Control::default()).unwrap();
        assert_eq!(info.format.to_string(), "mpc");
        assert_eq!(info.tracks[0].samples, Some(samples), "{name}");
        let packets = packets(&data);
        assert_eq!(packets.len(), count, "{name}");
        assert_eq!(packets.iter().map(|packet| packet.1).sum::<u64>(), samples, "{name}");
        assert_eq!(verdict(&data), Verdict::Unsupported);
    }
}

#[test]
fn a_seek_leads_to_the_packet_of_its_time() {
    for name in FILES {
        let data = data_of(name);
        let packets = packets(&data);
        let mut demuxer = containers::open(&*data, &Control::default()).unwrap();
        for time in (0..60_000).step_by(1000).chain((0..20_000).rev().step_by(777)) {
            demuxer.seek(0, time).unwrap();
            let expected = packets.iter().rev().find(|packet| packet.0 <= time).unwrap();
            let packet = demuxer.next_packet().unwrap().unwrap();
            assert_eq!(
                (packet.time.unwrap(), packet.data.len()),
                (expected.0, expected.2),
                "{name}"
            );
        }
    }
}

#[test]
fn missing_parts_are_found() {
    for name in FILES {
        let data = data_of(name);
        // The last word of version 7 may be filled up with zeros only.
        for end in (30..data.len() - 5).step_by(13) {
            assert_eq!(verdict(&data[..end]), Verdict::Damaged, "{name} up to {end}");
        }
    }
}

#[test]
fn a_wrong_description_is_found_by_its_checksum() {
    let data = data_of("version_8.mpc");
    for position in DESCRIPTION {
        let mut damaged = data.clone();
        damaged[position] ^= 1;
        assert_ne!(verdict(&damaged), Verdict::Intact, "byte {position}");
        // Another version is unsupported.
        assert!(
            verdict(&damaged) == Verdict::Damaged || position == 11,
            "byte {position}"
        );
    }
}

#[test]
fn a_lost_packet_is_found() {
    let data = data_of("version_8.mpc");
    let mut demuxer = containers::open(&*data, &Control::default()).unwrap();
    demuxer.next_packet().unwrap();
    let starts: Vec<_> = (0..2)
        .map(|_| demuxer.next_packet().unwrap().unwrap().offset as usize)
        .collect();
    let mut shorter = data.clone();
    shorter.drain(starts[0]..starts[1]);
    assert_eq!(verdict(&shorter), Verdict::Damaged);
}
